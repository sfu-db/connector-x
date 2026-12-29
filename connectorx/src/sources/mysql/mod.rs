//! Source implementation for MySQL database.

mod connection;
mod errors;
mod typesystem;

pub use self::connection::build_opts;
pub use self::errors::MySQLSourceError;
use crate::constants::DB_BUFFER_SIZE;
use crate::{
    data_order::DataOrder,
    errors::ConnectorXError,
    sources::{PartitionParser, Produce, Source, SourcePartition},
    sql::{count_query, limit0_query, CXQuery},
};
use anyhow::anyhow;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use fehler::{throw, throws};
use log::{debug, warn};
use r2d2::{Pool, PooledConnection};
use r2d2_mysql::{
    mysql::{
        prelude::{FromValue, Queryable},
        Binary, Column, QueryResult, Row, Text,
    },
    MySqlConnectionManager,
};
use rust_decimal::Decimal;
use serde_json::Value;
use sqlparser::dialect::MySqlDialect;
use std::marker::PhantomData;
pub use typesystem::MySQLTypeSystem;

type MysqlConn = PooledConnection<MySqlConnectionManager>;

/// Marker type: fetch with the MySQL binary (prepared statement) protocol.
pub enum BinaryProtocol {}
/// Marker type: fetch with the MySQL text protocol.
pub enum TextProtocol {}

#[throws(MySQLSourceError)]
fn get_total_rows(conn: &mut MysqlConn, query: &CXQuery<String>) -> usize {
    conn.query_first(&count_query(query, &MySqlDialect {})?)?
        .ok_or_else(|| anyhow!("mysql failed to get the count of query: {}", query))?
}

/// Takes a connection from the pool and runs the pre-execution queries on it.
#[throws(MySQLSourceError)]
fn pooled_conn(
    pool: &Pool<MySqlConnectionManager>,
    pre_execution_queries: &Option<Vec<String>>,
) -> MysqlConn {
    let mut conn = pool.get()?;
    if let Some(pre_queries) = pre_execution_queries {
        for pre_query in pre_queries {
            conn.query_drop(pre_query)?;
        }
    }
    conn
}

/// Source that reads from MySQL. `P` selects the protocol.
pub struct MySQLSource<P> {
    pool: Pool<MySqlConnectionManager>,
    origin_query: Option<String>,
    queries: Vec<CXQuery<String>>,
    names: Vec<String>,
    schema: Vec<MySQLTypeSystem>,
    pre_execution_queries: Option<Vec<String>>,
    _protocol: PhantomData<P>,
}

fn column_metadata(columns: &[Column]) -> (Vec<String>, Vec<MySQLTypeSystem>) {
    columns
        .iter()
        .map(|col| {
            (
                col.name_str().to_string(),
                MySQLTypeSystem::from((&col.column_type(), &col.flags(), col.character_set())),
            )
        })
        .unzip()
}

/// Derive the schema by running each query with `LIMIT 0`. MySQL sends the
/// column definitions even when the result set is empty, so no row is read.
fn limit0_metadata(
    conn: &mut MysqlConn,
    queries: &[CXQuery<String>],
) -> Result<(Vec<String>, Vec<MySQLTypeSystem>), MySQLSourceError> {
    for (i, query) in queries.iter().enumerate() {
        // assuming all the partition queries yield same schema
        match conn.query_iter(limit0_query(query, &MySqlDialect {})?.as_str()) {
            Ok(iter) => {
                let (names, types) = column_metadata(iter.columns().as_ref());
                if !names.is_empty() {
                    return Ok((names, types));
                }
                debug!("no result columns for '{}', try next query", query);
            }
            Err(e) if i == queries.len() - 1 => {
                // tried the last query but still get an error
                debug!("cannot get metadata for '{}': {}", query, e);
                return Err(e.into());
            }
            Err(e) => {
                debug!("cannot get metadata for '{}', try next query: {}", query, e);
            }
        }
    }
    Err(anyhow!("cannot get metadata: no query returned a result set with columns").into())
}

impl<P> MySQLSource<P> {
    /// Create a source with a pool of up to `nconn` connections.
    #[throws(MySQLSourceError)]
    pub fn new(conn: &str, nconn: usize) -> Self {
        let connect_timeout = crate::utils::connect_timeout(&url::Url::parse(conn)?)?;
        let manager = MySqlConnectionManager::new(build_opts(conn)?);
        let pool = crate::sources::pool::builder(nconn, connect_timeout).build(manager)?;

        Self {
            pool,
            origin_query: None,
            queries: vec![],
            names: vec![],
            schema: vec![],
            pre_execution_queries: None,
            _protocol: PhantomData,
        }
    }
}

impl<P> Source for MySQLSource<P>
where
    MySQLSourcePartition<P>:
        SourcePartition<TypeSystem = MySQLTypeSystem, Error = MySQLSourceError>,
    P: Send,
{
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::RowMajor];
    type Partition = MySQLSourcePartition<P>;
    type TypeSystem = MySQLTypeSystem;
    type Error = MySQLSourceError;

    #[throws(MySQLSourceError)]
    fn set_data_order(&mut self, data_order: DataOrder) {
        if !matches!(data_order, DataOrder::RowMajor) {
            throw!(ConnectorXError::UnsupportedDataOrder(data_order));
        }
    }

    fn set_queries<Q: ToString>(&mut self, queries: &[CXQuery<Q>]) {
        self.queries = queries.iter().map(|q| q.map(Q::to_string)).collect();
    }

    fn set_origin_query(&mut self, query: Option<String>) {
        self.origin_query = query;
    }

    fn set_pre_execution_queries(&mut self, pre_execution_queries: Option<&[String]>) {
        self.pre_execution_queries = pre_execution_queries.map(|s| s.to_vec());
    }

    #[throws(MySQLSourceError)]
    fn fetch_metadata(&mut self) {
        assert!(!self.queries.is_empty());

        let mut conn = pooled_conn(&self.pool, &self.pre_execution_queries)?;
        let first_query = &self.queries[0];

        let (names, types) = match conn.prep(first_query) {
            Ok(stmt) => column_metadata(&stmt.columns()),
            Err(e) => {
                warn!(
                    "mysql prepared statement error: {:?}, switch to limit 0 method",
                    e
                );
                limit0_metadata(&mut conn, &self.queries)?
            }
        };
        self.names = names;
        self.schema = types;
    }

    #[throws(MySQLSourceError)]
    fn result_rows(&mut self) -> Option<usize> {
        match &self.origin_query {
            Some(q) => {
                let cxq = CXQuery::Naked(q.clone());
                let mut conn = pooled_conn(&self.pool, &self.pre_execution_queries)?;
                let nrows = get_total_rows(&mut conn, &cxq)?;
                Some(nrows)
            }
            None => None,
        }
    }

    fn names(&self) -> Vec<String> {
        self.names.clone()
    }

    fn schema(&self) -> Vec<Self::TypeSystem> {
        self.schema.clone()
    }

    #[throws(MySQLSourceError)]
    fn partition(self) -> Vec<Self::Partition> {
        let mut ret = vec![];
        for query in self.queries {
            let conn = pooled_conn(&self.pool, &self.pre_execution_queries)?;

            ret.push(MySQLSourcePartition::new(conn, &query, &self.schema));
        }
        ret
    }
}

/// One partition of a [`MySQLSource`].
pub struct MySQLSourcePartition<P> {
    conn: MysqlConn,
    query: CXQuery<String>,
    schema: Vec<MySQLTypeSystem>,
    nrows: usize,
    ncols: usize,
    _protocol: PhantomData<P>,
}

impl<P> MySQLSourcePartition<P> {
    /// Create a partition that runs `query` on `conn`.
    pub fn new(conn: MysqlConn, query: &CXQuery<String>, schema: &[MySQLTypeSystem]) -> Self {
        Self {
            conn,
            query: query.clone(),
            schema: schema.to_vec(),
            nrows: 0,
            ncols: schema.len(),
            _protocol: PhantomData,
        }
    }
}

impl SourcePartition for MySQLSourcePartition<BinaryProtocol> {
    type TypeSystem = MySQLTypeSystem;
    type Parser<'a> = MySQLBinarySourceParser<'a>;
    type Error = MySQLSourceError;

    #[throws(MySQLSourceError)]
    fn result_rows(&mut self) {
        self.nrows = get_total_rows(&mut self.conn, &self.query)?;
    }

    #[throws(MySQLSourceError)]
    fn parser(&mut self) -> Self::Parser<'_> {
        let stmt = self.conn.prep(self.query.as_str())?;
        let iter = self.conn.exec_iter(stmt, ())?;
        MySQLBinarySourceParser::new(iter, &self.schema)
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}

impl SourcePartition for MySQLSourcePartition<TextProtocol> {
    type TypeSystem = MySQLTypeSystem;
    type Parser<'a> = MySQLTextSourceParser<'a>;
    type Error = MySQLSourceError;

    #[throws(MySQLSourceError)]
    fn result_rows(&mut self) {
        self.nrows = get_total_rows(&mut self.conn, &self.query)?;
    }

    #[throws(MySQLSourceError)]
    fn parser(&mut self) -> Self::Parser<'_> {
        let query = self.query.clone();
        let iter = self.conn.query_iter(query)?;
        MySQLTextSourceParser::new(iter, &self.schema)
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}

/// Takes the cell at `cidx` out of `row` and converts it to `T`.
///
/// `Row::take` panics inside mysql_common when the value has no representation
/// in `T` (zero dates, TIME values outside a chrono `NaiveTime`, DECIMALs wider
/// than rust_decimal, ...). Use `take_opt` instead and report the failure as an
/// error naming the column (#476, #268).
///
/// `Produced` is the type named in that error: the column's Rust type, without
/// the `Option` of nullable columns, as in the other sources.
fn take_cell<T: FromValue, Produced>(
    row: &mut Row,
    ridx: usize,
    cidx: usize,
) -> Result<T, MySQLSourceError> {
    match row.take_opt::<T, _>(cidx) {
        Some(Ok(value)) => Ok(value),
        Some(Err(e)) => Err(ConnectorXError::cannot_produce::<Produced>(Some(format!(
            "column `{}` (index {}): {}",
            row.columns_ref()[cidx].name_str(),
            cidx,
            e
        )))
        .into()),
        None => Err(anyhow!("mysql cannot parse at position: ({}, {})", ridx, cidx).into()),
    }
}

/// Row parser for the binary protocol.
pub struct MySQLBinarySourceParser<'a> {
    iter: QueryResult<'a, 'a, 'a, Binary>,
    rowbuf: Vec<Row>,
    ncols: usize,
    current_col: usize,
    current_row: usize,
    is_finished: bool,
}

impl<'a> MySQLBinarySourceParser<'a> {
    /// Wrap a binary protocol result set.
    pub fn new(iter: QueryResult<'a, 'a, 'a, Binary>, schema: &[MySQLTypeSystem]) -> Self {
        Self {
            iter,
            rowbuf: Vec::with_capacity(DB_BUFFER_SIZE),
            ncols: schema.len(),
            current_row: 0,
            current_col: 0,
            is_finished: false,
        }
    }

    #[throws(MySQLSourceError)]
    fn next_loc(&mut self) -> (usize, usize) {
        let ret = (self.current_row, self.current_col);
        self.current_row += (self.current_col + 1) / self.ncols;
        self.current_col = (self.current_col + 1) % self.ncols;
        ret
    }
}

impl<'a> PartitionParser<'a> for MySQLBinarySourceParser<'a> {
    type TypeSystem = MySQLTypeSystem;
    type Error = MySQLSourceError;

    #[throws(MySQLSourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        assert!(self.current_col == 0);
        let remaining_rows = self.rowbuf.len() - self.current_row;
        if remaining_rows > 0 {
            return (remaining_rows, self.is_finished);
        } else if self.is_finished {
            return (0, self.is_finished);
        }

        if !self.rowbuf.is_empty() {
            self.rowbuf.drain(..);
        }

        for _ in 0..DB_BUFFER_SIZE {
            if let Some(item) = self.iter.next() {
                self.rowbuf.push(item?);
            } else {
                self.is_finished = true;
                break;
            }
        }
        self.current_row = 0;
        self.current_col = 0;

        (self.rowbuf.len(), self.is_finished)
    }
}

macro_rules! impl_produce_binary {
    ($($t: ty,)+) => {
        $(
            impl<'r, 'a> Produce<'r, $t> for MySQLBinarySourceParser<'a> {
                type Error = MySQLSourceError;

                #[throws(MySQLSourceError)]
                fn produce(&'r mut self) -> $t {
                    let (ridx, cidx) = self.next_loc()?;
                    take_cell::<$t, $t>(&mut self.rowbuf[ridx], ridx, cidx)?
                }
            }

            impl<'r, 'a> Produce<'r, Option<$t>> for MySQLBinarySourceParser<'a> {
                type Error = MySQLSourceError;

                #[throws(MySQLSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    let (ridx, cidx) = self.next_loc()?;
                    take_cell::<Option<$t>, $t>(&mut self.rowbuf[ridx], ridx, cidx)?
                }
            }
        )+
    };
}

impl_produce_binary!(
    i8,
    i16,
    i32,
    i64,
    u8,
    u16,
    u32,
    u64,
    f32,
    f64,
    NaiveDate,
    NaiveTime,
    NaiveDateTime,
    Decimal,
    String,
    Vec<u8>,
    Value,
);

/// Row parser for the text protocol.
pub struct MySQLTextSourceParser<'a> {
    iter: QueryResult<'a, 'a, 'a, Text>,
    rowbuf: Vec<Row>,
    ncols: usize,
    current_col: usize,
    current_row: usize,
    is_finished: bool,
}

impl<'a> MySQLTextSourceParser<'a> {
    /// Wrap a text protocol result set.
    pub fn new(iter: QueryResult<'a, 'a, 'a, Text>, schema: &[MySQLTypeSystem]) -> Self {
        Self {
            iter,
            rowbuf: Vec::with_capacity(DB_BUFFER_SIZE),
            ncols: schema.len(),
            current_row: 0,
            current_col: 0,
            is_finished: false,
        }
    }

    #[throws(MySQLSourceError)]
    fn next_loc(&mut self) -> (usize, usize) {
        let ret = (self.current_row, self.current_col);
        self.current_row += (self.current_col + 1) / self.ncols;
        self.current_col = (self.current_col + 1) % self.ncols;
        ret
    }
}

impl<'a> PartitionParser<'a> for MySQLTextSourceParser<'a> {
    type TypeSystem = MySQLTypeSystem;
    type Error = MySQLSourceError;

    #[throws(MySQLSourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        assert!(self.current_col == 0);
        let remaining_rows = self.rowbuf.len() - self.current_row;
        if remaining_rows > 0 {
            return (remaining_rows, self.is_finished);
        } else if self.is_finished {
            return (0, self.is_finished);
        }

        if !self.rowbuf.is_empty() {
            self.rowbuf.drain(..);
        }
        for _ in 0..DB_BUFFER_SIZE {
            if let Some(item) = self.iter.next() {
                self.rowbuf.push(item?);
            } else {
                self.is_finished = true;
                break;
            }
        }
        self.current_row = 0;
        self.current_col = 0;
        (self.rowbuf.len(), self.is_finished)
    }
}

macro_rules! impl_produce_text {
    ($($t: ty,)+) => {
        $(
            impl<'r, 'a> Produce<'r, $t> for MySQLTextSourceParser<'a> {
                type Error = MySQLSourceError;

                #[throws(MySQLSourceError)]
                fn produce(&'r mut self) -> $t {
                    let (ridx, cidx) = self.next_loc()?;
                    take_cell::<$t, $t>(&mut self.rowbuf[ridx], ridx, cidx)?
                }
            }

            impl<'r, 'a> Produce<'r, Option<$t>> for MySQLTextSourceParser<'a> {
                type Error = MySQLSourceError;

                #[throws(MySQLSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    let (ridx, cidx) = self.next_loc()?;
                    take_cell::<Option<$t>, $t>(&mut self.rowbuf[ridx], ridx, cidx)?
                }
            }
        )+
    };
}

impl_produce_text!(
    i8,
    i16,
    i32,
    i64,
    u8,
    u16,
    u32,
    u64,
    f32,
    f64,
    NaiveDate,
    NaiveTime,
    NaiveDateTime,
    Decimal,
    String,
    Vec<u8>,
    Value,
);
