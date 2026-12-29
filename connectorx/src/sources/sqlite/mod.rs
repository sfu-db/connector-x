//! Source implementation for SQLite embedded database.

mod errors;
mod typesystem;

pub use self::errors::SQLiteSourceError;
use crate::constants::CONNECT_TIMEOUT;
use crate::utils::parse_connect_timeout;
use crate::utils::OwningHandle;
use crate::{
    data_order::DataOrder,
    errors::ConnectorXError,
    sources::{PartitionParser, Produce, Source, SourcePartition},
    sql::{count_query, limit1_query, CXQuery},
    utils::DummyBox,
};
use anyhow::anyhow;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use fallible_streaming_iterator::FallibleStreamingIterator;
use fehler::{throw, throws};
use log::debug;
use r2d2::{Pool, PooledConnection};
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{types::Type, Connection, Row, Rows, Statement};
use sqlparser::dialect::SQLiteDialect;
use std::borrow::Cow;
use std::convert::TryFrom;
use std::time::Duration;
pub use typesystem::SQLiteTypeSystem;
use urlencoding::decode;

/// Source that reads from a SQLite database file.
pub struct SQLiteSource {
    pool: Pool<SqliteConnectionManager>,
    origin_query: Option<String>,
    queries: Vec<CXQuery<String>>,
    names: Vec<String>,
    schema: Vec<SQLiteTypeSystem>,
}

impl SQLiteSource {
    /// Create a source with a pool of up to `nconn` connections.
    #[throws(SQLiteSourceError)]
    pub fn new(conn: &str, nconn: usize) -> Self {
        let (conn, connect_timeout) = split_connect_timeout(conn)?;
        let decoded_conn = decode(&conn)?.into_owned();
        debug!("decoded conn: {}", decoded_conn);
        let manager = SqliteConnectionManager::file(decoded_conn);
        let pool = crate::sources::pool::builder(nconn, connect_timeout).build(manager)?;

        Self {
            pool,
            origin_query: None,
            queries: vec![],
            names: vec![],
            schema: vec![],
        }
    }
}

/// Split ConnectorX's `connect_timeout` parameter off a SQLite connection string (the part after
/// `sqlite://`) and parse it.
///
/// The string is a file path, not a URL, so only this one parameter is taken out of the text
/// after the first `?`; everything else stays as it was and is still part of the path.
pub(crate) fn split_connect_timeout(
    conn: &str,
) -> anyhow::Result<(Cow<'_, str>, Option<Duration>)> {
    let Some((path, query)) = conn.split_once('?') else {
        return Ok((conn.into(), None));
    };
    let mut timeout = None;
    let mut found = false;
    let mut kept = Vec::new();
    for segment in query.split('&') {
        match url::form_urlencoded::parse(segment.as_bytes()).next() {
            Some((key, value)) if key == CONNECT_TIMEOUT => {
                timeout = parse_connect_timeout(&value)?;
                found = true;
            }
            _ => kept.push(segment),
        }
    }
    if !found {
        return Ok((conn.into(), None));
    }
    let conn = match kept.is_empty() {
        true => path.to_string(),
        false => format!("{path}?{}", kept.join("&")),
    };
    Ok((conn.into(), timeout))
}

/// Whether a column is declared as `DECIMAL` or `NUMERIC`, with or without a precision.
fn is_decimal(decl_type: &str) -> bool {
    let decl_type = decl_type.to_lowercase();
    decl_type.starts_with("decimal") || decl_type.starts_with("numeric")
}

/// Resolve the types of `DECIMAL` and `NUMERIC` columns, given by index in `columns`.
///
/// SQLite stores a whole number in such a column as an INTEGER and any other number as a REAL,
/// so the first value is not enough: a price of 5.00 may be followed by one of 5.50. Rows are
/// read until every column has shown a REAL value.
#[throws(SQLiteSourceError)]
fn infer_decimal_types(
    conn: &Connection,
    queries: &[CXQuery<String>],
    mut columns: Vec<usize>,
    types: &mut [Option<SQLiteTypeSystem>],
) {
    for query in queries {
        if columns.is_empty() {
            return;
        }
        let mut stmt = conn.prepare(query.as_str())?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            columns.retain(|&j| match row.get_ref_unwrap(j).data_type() {
                Type::Null => true,
                Type::Integer => {
                    types[j] = Some(SQLiteTypeSystem::Int8(true));
                    true
                }
                Type::Real => {
                    types[j] = Some(SQLiteTypeSystem::Real(true));
                    false
                }
                // Not a number: the first value decides, as for any other column.
                Type::Text => {
                    types[j].get_or_insert(SQLiteTypeSystem::Text(true));
                    false
                }
                Type::Blob => {
                    types[j].get_or_insert(SQLiteTypeSystem::Blob(true));
                    false
                }
            });
            if columns.is_empty() {
                break;
            }
        }
    }
}

impl Source for SQLiteSource
where
    SQLiteSourcePartition: SourcePartition<TypeSystem = SQLiteTypeSystem>,
{
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::RowMajor];
    type Partition = SQLiteSourcePartition;
    type TypeSystem = SQLiteTypeSystem;
    type Error = SQLiteSourceError;

    #[throws(SQLiteSourceError)]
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

    #[throws(SQLiteSourceError)]
    fn fetch_metadata(&mut self) {
        assert!(!self.queries.is_empty());
        let conn = self.pool.get()?;

        // Use prepare + stmt.columns() to get schema without executing the query.
        // This gives us column names and decl_type from the DDL, which is sufficient
        // for most cases and avoids running the query at all (issue #768).
        let stmt = conn.prepare(self.queries[0].as_str())?;
        let columns = stmt.columns();

        let mut names: Vec<String> = Vec::with_capacity(columns.len());
        let mut types: Vec<Option<SQLiteTypeSystem>> = Vec::with_capacity(columns.len());
        let mut decimals: Vec<usize> = Vec::new();

        for (j, col) in columns.iter().enumerate() {
            names.push(col.name().to_string());
            let decl_type = col.decl_type();
            match SQLiteTypeSystem::try_from((decl_type, rusqlite::types::Type::Null)) {
                Ok(t) => types.push(Some(t)),
                Err(_) => {
                    types.push(None);
                    if decl_type.is_some_and(is_decimal) {
                        decimals.push(j);
                    }
                }
            }
        }
        drop(columns);
        drop(stmt);

        infer_decimal_types(&conn, &self.queries, decimals, &mut types)?;

        // If all types are resolved, we're done
        if !types.contains(&None) {
            self.names = names;
            self.schema = types.into_iter().map(|t| t.unwrap()).collect();
            return;
        }

        // Some columns lack decl_type (computed expressions, aggregates, etc.).
        // Fall back to executing with LIMIT 1 to infer types from actual values.
        let mut num_empty = 0;
        for (i, query) in self.queries.iter().enumerate() {
            let l1query = limit1_query(query, &SQLiteDialect {})?;

            let is_success = conn.query_row(l1query.as_str(), [], |row| {
                for (j, col) in row.as_ref().columns().iter().enumerate() {
                    if types[j].is_none() {
                        let vr = row.get_ref(j)?;
                        if let Ok(t) = SQLiteTypeSystem::try_from((col.decl_type(), vr.data_type()))
                        {
                            types[j] = Some(t);
                        }
                    }
                }
                Ok(())
            });

            match is_success {
                Ok(()) => {
                    if !types.contains(&None) {
                        self.names = names;
                        self.schema = types.into_iter().map(|t| t.unwrap()).collect();
                        return;
                    } else if i == self.queries.len() - 1 {
                        debug!(
                            "cannot get metadata for '{}' due to null value: {:?}",
                            query, types
                        );
                        throw!(SQLiteSourceError::InferTypeFromNull);
                    }
                }
                Err(e) => {
                    if let rusqlite::Error::QueryReturnedNoRows = e {
                        num_empty += 1;
                    }
                    if i == self.queries.len() - 1 && num_empty < self.queries.len() {
                        debug!("cannot get metadata for '{}': {}", query, e);
                        throw!(e)
                    }
                }
            }
        }

        // All partitions returned empty results - use decl_type where available,
        // fall back to Text for columns without type info
        self.names = names;
        self.schema = types
            .into_iter()
            .map(|t| t.unwrap_or(SQLiteTypeSystem::Text(false)))
            .collect();
    }

    #[throws(SQLiteSourceError)]
    fn result_rows(&mut self) -> Option<usize> {
        match &self.origin_query {
            Some(q) => {
                let cxq = CXQuery::Naked(q.clone());
                let conn = self.pool.get()?;
                let nrows =
                    conn.query_row(count_query(&cxq, &SQLiteDialect {})?.as_str(), [], |row| {
                        Ok(row.get::<_, i64>(0)? as usize)
                    })?;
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

    #[throws(SQLiteSourceError)]
    fn partition(self) -> Vec<Self::Partition> {
        let mut ret = vec![];
        for query in self.queries {
            let conn = self.pool.get()?;

            ret.push(SQLiteSourcePartition::new(conn, &query, &self.schema));
        }
        ret
    }
}

/// One partition of a [`SQLiteSource`].
pub struct SQLiteSourcePartition {
    conn: PooledConnection<SqliteConnectionManager>,
    query: CXQuery<String>,
    schema: Vec<SQLiteTypeSystem>,
    nrows: usize,
    ncols: usize,
}

impl SQLiteSourcePartition {
    /// Create a partition that runs `query` on `conn`.
    pub fn new(
        conn: PooledConnection<SqliteConnectionManager>,
        query: &CXQuery<String>,
        schema: &[SQLiteTypeSystem],
    ) -> Self {
        Self {
            conn,
            query: query.clone(),
            schema: schema.to_vec(),
            nrows: 0,
            ncols: schema.len(),
        }
    }
}

impl SourcePartition for SQLiteSourcePartition {
    type TypeSystem = SQLiteTypeSystem;
    type Parser<'a> = SQLiteSourcePartitionParser<'a>;
    type Error = SQLiteSourceError;

    #[throws(SQLiteSourceError)]
    fn result_rows(&mut self) {
        self.nrows = self.conn.query_row(
            count_query(&self.query, &SQLiteDialect {})?.as_str(),
            [],
            |row| Ok(row.get::<_, i64>(0)? as usize),
        )?;
    }

    #[throws(SQLiteSourceError)]
    fn parser(&mut self) -> Self::Parser<'_> {
        SQLiteSourcePartitionParser::new(&self.conn, self.query.as_str(), &self.schema)?
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}

unsafe impl<'a> Send for SQLiteSourcePartitionParser<'a> {}

/// Row parser for a SQLite partition.
pub struct SQLiteSourcePartitionParser<'a> {
    rows: OwningHandle<Statement<'a>, DummyBox<Rows<'a>>>,
    ncols: usize,
    current_col: usize,
    current_consumed: bool,
    is_finished: bool,
}

impl<'a> SQLiteSourcePartitionParser<'a> {
    /// Prepare and run `query` on `conn`.
    #[throws(SQLiteSourceError)]
    pub fn new(
        conn: &'a PooledConnection<SqliteConnectionManager>,
        query: &str,
        schema: &[SQLiteTypeSystem],
    ) -> Self {
        let stmt: Statement<'a> = conn.prepare(query)?;

        // Safety: DummyBox borrows the on-heap stmt, which is owned by the OwningHandle.
        // No matter how we move the owning handle (thus the Box<Statment>), the Statement
        // keeps its address static on the heap, thus the borrow of MyRows keeps valid.
        let rows: OwningHandle<Statement<'a>, DummyBox<Rows<'a>>> =
            OwningHandle::new_with_fn(Box::new(stmt), |stmt: *const Statement<'a>| unsafe {
                DummyBox((*(stmt as *mut Statement<'_>)).query([]).unwrap())
            });
        Self {
            rows,
            ncols: schema.len(),
            current_col: 0,
            current_consumed: true,
            is_finished: false,
        }
    }

    #[throws(SQLiteSourceError)]
    fn next_loc(&mut self) -> (&Row<'_>, usize) {
        self.current_consumed = true;
        let row: &Row = (*self.rows)
            .get()
            .ok_or_else(|| anyhow!("Sqlite empty current row"))?;
        let col = self.current_col;
        self.current_col = (self.current_col + 1) % self.ncols;
        (row, col)
    }
}

impl<'a> PartitionParser<'a> for SQLiteSourcePartitionParser<'a> {
    type TypeSystem = SQLiteTypeSystem;
    type Error = SQLiteSourceError;

    #[throws(SQLiteSourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        assert!(self.current_col == 0);

        if !self.current_consumed {
            return (1, false);
        } else if self.is_finished {
            return (0, true);
        }

        match (*self.rows).next()? {
            Some(_) => {
                self.current_consumed = false;
                (1, false)
            }
            None => {
                self.is_finished = true;
                (0, true)
            }
        }
    }
}

macro_rules! impl_produce {
    ($($t: ty,)+) => {
        $(
            impl<'r, 'a> Produce<'r, $t> for SQLiteSourcePartitionParser<'a> {
                type Error = SQLiteSourceError;

                #[throws(SQLiteSourceError)]
                fn produce(&'r mut self) -> $t {
                    let (row, col) = self.next_loc()?;
                    let val = row.get(col)?;
                    val
                }
            }

            impl<'r, 'a> Produce<'r, Option<$t>> for SQLiteSourcePartitionParser<'a> {
                type Error = SQLiteSourceError;

                #[throws(SQLiteSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    let (row, col) = self.next_loc()?;
                    let val = row.get(col)?;
                    val
                }
            }
        )+
    };
}

impl_produce!(
    bool,
    i64,
    i32,
    i16,
    f64,
    NaiveDate,
    NaiveTime,
    NaiveDateTime,
    Vec<u8>,
);

/// A text column's value as text (#439). SQLite types values, not columns, so a column
/// declared `TEXT` can hold a BLOB, e.g. JSON written as bytes. The column type is fixed before
/// reading, so such a value is read as text when its bytes are valid UTF-8, and is otherwise an
/// error that names the column. INTEGER and REAL values are written out as text.
#[throws(SQLiteSourceError)]
fn text_value(row: &Row<'_>, col: usize) -> Option<Box<str>> {
    match row.get_ref(col)? {
        rusqlite::types::ValueRef::Blob(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => Some(text.into()),
            Err(_) => {
                let name = row.as_ref().column_name(col).unwrap_or("?");
                throw!(anyhow!(
                    "column {name} (index {col}) is read as text, but a value is a BLOB that is \
                     not valid UTF-8; select it with CAST({name} AS BLOB) to read it as binary"
                ))
            }
        },
        // A column read as text can hold numbers too, e.g. a JSON column (NUMERIC
        // affinity) where `5` or `1.5` is stored as INTEGER or REAL (#488).
        rusqlite::types::ValueRef::Integer(i) => Some(i.to_string().into()),
        rusqlite::types::ValueRef::Real(f) => Some(f.to_string().into()),
        _ => row.get(col)?,
    }
}

impl<'r> Produce<'r, Box<str>> for SQLiteSourcePartitionParser<'_> {
    type Error = SQLiteSourceError;

    #[throws(SQLiteSourceError)]
    fn produce(&'r mut self) -> Box<str> {
        let (row, col) = self.next_loc()?;
        match row.get_ref(col)? {
            // Keep rusqlite's error for a NULL in a non-null column.
            rusqlite::types::ValueRef::Null => row.get(col)?,
            _ => text_value(row, col)?.expect("a non-NULL value"),
        }
    }
}

impl<'r> Produce<'r, Option<Box<str>>> for SQLiteSourcePartitionParser<'_> {
    type Error = SQLiteSourceError;

    #[throws(SQLiteSourceError)]
    fn produce(&'r mut self) -> Option<Box<str>> {
        let (row, col) = self.next_loc()?;
        text_value(row, col)?
    }
}

#[cfg(all(test, feature = "dst_arrow"))]
mod tests;
