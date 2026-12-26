mod errors;
pub(crate) mod sql;
mod typesystem;

use std::collections::HashMap;

pub use self::errors::OracleSourceError;
use self::sql::{count_query, limit0_query};
pub use self::typesystem::OracleTypeSystem;
use crate::constants::{DB_BUFFER_SIZE, ORACLE_ARRAY_SIZE};
use crate::utils::OwningHandle;
use crate::{
    data_order::DataOrder,
    errors::ConnectorXError,
    sources::{PartitionParser, Produce, Source, SourcePartition},
    sql::CXQuery,
    utils::DummyBox,
};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Utc};
use fehler::{throw, throws};
use log::debug;
use r2d2::{Pool, PooledConnection};
use r2d2_oracle::oracle::ResultSet;
use r2d2_oracle::{
    oracle::{Connector, Row, Statement, Version},
    OracleConnectionManager,
};
use rust_decimal::Decimal;
use sqlparser::dialect::Dialect;
use url::Url;
use urlencoding::decode;

type OracleManager = OracleConnectionManager;
type OracleConn = PooledConnection<OracleManager>;

/// SQL dialect for Oracle, for parsing. The helpers in [`crate::sql`] write `AS` before a table
/// alias whatever the dialect, which Oracle rejects.
#[derive(Debug)]
pub struct OracleDialect {}

// implementation copy from AnsiDialect
impl Dialect for OracleDialect {
    fn is_identifier_start(&self, ch: char) -> bool {
        ch.is_ascii_lowercase() || ch.is_ascii_uppercase()
    }

    fn is_identifier_part(&self, ch: char) -> bool {
        ch.is_ascii_lowercase() || ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_'
    }
}

/// Source that reads from Oracle.
pub struct OracleSource {
    pool: Pool<OracleManager>,
    origin_query: Option<String>,
    queries: Vec<CXQuery<String>>,
    names: Vec<String>,
    schema: Vec<OracleTypeSystem>,
    current_schema: Option<String>,
    pre_execution_queries: Option<Vec<String>>,
}

/// Build an Oracle connector from an `oracle://` URL. Uses external authentication when no user and password are given.
#[throws(OracleSourceError)]
pub fn connect_oracle(conn: &Url) -> Connector {
    let user = decode(conn.username())?.into_owned();
    let password = decode(conn.password().unwrap_or(""))?.into_owned();
    let host = decode(conn.host_str().unwrap_or("localhost"))?.into_owned();

    let params: HashMap<String, String> = conn.query_pairs().into_owned().collect();

    let conn_str = if params.get("alias").is_some_and(|v| v == "true") {
        host.clone()
    } else {
        let port = conn.port().unwrap_or(1521);
        let path = decode(conn.path())?.into_owned();
        format!("//{}:{}{}", host, port, path)
    };

    let mut connector = oracle::Connector::new(user.as_str(), password.as_str(), conn_str.as_str());
    if user.is_empty() && password.is_empty() {
        debug!("No username or password provided, assuming system auth.");
        connector.external_auth(true);
    }
    connector
}

impl OracleSource {
    /// Create a source with a pool of up to `nconn` connections.
    #[throws(OracleSourceError)]
    pub fn new(conn: &str, nconn: usize) -> Self {
        let conn = Url::parse(conn)?;
        let connector = connect_oracle(&conn)?;
        let manager = OracleConnectionManager::from_connector(connector);
        let pool = crate::sources::pool::builder(nconn, crate::utils::connect_timeout(&conn)?)
            .build(manager)?;

        let params: HashMap<String, String> = conn.query_pairs().into_owned().collect();
        let current_schema = params.get("schema").cloned();

        Self {
            pool,
            origin_query: None,
            queries: vec![],
            names: vec![],
            schema: vec![],
            current_schema,
            pre_execution_queries: None,
        }
    }
    /// Get a pooled connection, switched to the `schema` from the connection string if one was
    /// given, after running the pre-execution queries on it.
    pub fn get_conn(&self) -> Result<OracleConn, OracleSourceError> {
        let conn = self.pool.get()?;
        if let Some(schema) = &self.current_schema {
            conn.set_current_schema(schema)?;
        }
        for pre_query in self.pre_execution_queries.iter().flatten() {
            conn.execute(&oracle_statement(pre_query), &[])?;
        }
        Ok(conn)
    }
}

/// Prepares a pre-execution query for Oracle. A PL/SQL block (`BEGIN …` or `DECLARE …`) needs
/// its terminating `;`, which the Python `read_sql` strips from every query; a plain SQL statement
/// must not end with one (ORA-00911), so only blocks get it back.
fn oracle_statement(query: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = query.trim();
    let first_word = trimmed
        .split(|c: char| c.is_whitespace() || c == ';')
        .next()
        .unwrap_or_default();
    let is_block =
        first_word.eq_ignore_ascii_case("begin") || first_word.eq_ignore_ascii_case("declare");
    if is_block && !trimmed.ends_with(';') {
        format!("{trimmed};").into()
    } else {
        query.into()
    }
}

/// Oldest Instant Client known to read native `BOOLEAN` columns correctly. On the first execution
/// of a statement on a connection, Instant Client 23.4 can return `TRUE` for a `FALSE` value that
/// directly follows another `FALSE`, without raising an error. Clients older than 23 report
/// `BOOLEAN` columns as `NUMBER`, so they never reach this check.
const MIN_BOOLEAN_CLIENT_VERSION: Version = Version::new(23, 5, 0, 0, 0);

fn client_reads_boolean_correctly(client: &Version) -> bool {
    *client >= MIN_BOOLEAN_CLIENT_VERSION
}

/// Refuses to read a native `BOOLEAN` column through an Instant Client that may return wrong
/// values for it.
#[throws(OracleSourceError)]
fn check_boolean_client(names: &[String], schema: &[OracleTypeSystem]) {
    if let Some(i) = schema
        .iter()
        .position(|ty| matches!(ty, OracleTypeSystem::Boolean(_)))
    {
        let client = Version::client()?;
        if !client_reads_boolean_correctly(&client) {
            throw!(OracleSourceError::UnreliableBooleanClient {
                column: names[i].clone(),
                client: client.to_string(),
            });
        }
    }
}

impl Source for OracleSource
where
    OracleSourcePartition:
        SourcePartition<TypeSystem = OracleTypeSystem, Error = OracleSourceError>,
{
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::RowMajor];
    type Partition = OracleSourcePartition;
    type TypeSystem = OracleTypeSystem;
    type Error = OracleSourceError;

    #[throws(OracleSourceError)]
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

    #[throws(OracleSourceError)]
    fn fetch_metadata(&mut self) {
        assert!(!self.queries.is_empty());

        let conn = self.get_conn()?;
        for (i, query) in self.queries.iter().enumerate() {
            // assuming all the partition queries yield same schema
            // without rownum = 1, derived type might be wrong
            // example: select avg(test_int), test_char from test_table group by test_char
            // -> (NumInt, Char) instead of (NumtFloat, Char)
            match conn.query(limit0_query(query).as_str(), &[]) {
                Ok(rows) => {
                    let (names, types): (Vec<String>, Vec<OracleTypeSystem>) = rows
                        .column_info()
                        .iter()
                        .map(|col| {
                            (
                                col.name().to_string(),
                                OracleTypeSystem::from(col.oracle_type()),
                            )
                        })
                        .unzip();
                    check_boolean_client(&names, &types)?;
                    self.names = names;
                    self.schema = types;
                    return;
                }
                Err(e) if i == self.queries.len() - 1 => {
                    // tried the last query but still get an error
                    debug!("cannot get metadata for '{}': {}", query, e);
                    throw!(e);
                }
                Err(_) => {}
            }
        }
        // tried all queries but all get empty result set
        let iter = conn.query(self.queries[0].as_str(), &[])?;
        let (names, types) = iter
            .column_info()
            .iter()
            .map(|col| (col.name().to_string(), OracleTypeSystem::VarChar(false)))
            .unzip();
        self.names = names;
        self.schema = types;
    }

    #[throws(OracleSourceError)]
    fn result_rows(&mut self) -> Option<usize> {
        match &self.origin_query {
            Some(q) => {
                let cxq = CXQuery::Naked(q.clone());
                let conn = self.get_conn()?;

                let nrows = conn.query_row_as::<usize>(count_query(&cxq).as_str(), &[])?;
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

    #[throws(OracleSourceError)]
    fn partition(self) -> Vec<Self::Partition> {
        let mut ret = vec![];
        for query in &self.queries {
            let conn = self.get_conn()?;
            ret.push(OracleSourcePartition::new(conn, query, &self.schema));
        }
        ret
    }
}

/// One partition of an [`OracleSource`].
pub struct OracleSourcePartition {
    conn: OracleConn,
    query: CXQuery<String>,
    schema: Vec<OracleTypeSystem>,
    nrows: usize,
    ncols: usize,
}

impl OracleSourcePartition {
    /// Create a partition that runs `query` on `conn`.
    pub fn new(conn: OracleConn, query: &CXQuery<String>, schema: &[OracleTypeSystem]) -> Self {
        Self {
            conn,
            query: query.clone(),
            schema: schema.to_vec(),
            nrows: 0,
            ncols: schema.len(),
        }
    }
}

impl SourcePartition for OracleSourcePartition {
    type TypeSystem = OracleTypeSystem;
    type Parser<'a> = OracleTextSourceParser<'a>;
    type Error = OracleSourceError;

    #[throws(OracleSourceError)]
    fn result_rows(&mut self) {
        self.nrows = self
            .conn
            .query_row_as::<usize>(count_query(&self.query).as_str(), &[])?;
    }

    #[throws(OracleSourceError)]
    fn parser(&mut self) -> Self::Parser<'_> {
        let query = self.query.clone();

        // let iter = self.conn.query(query.as_str(), &[])?;
        OracleTextSourceParser::new(&self.conn, query.as_str(), &self.schema)?
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}

unsafe impl<'a> Send for OracleTextSourceParser<'a> {}

/// Row parser for an Oracle partition.
pub struct OracleTextSourceParser<'a> {
    rows: OwningHandle<Statement, DummyBox<ResultSet<'a, Row>>>,
    rowbuf: Vec<Row>,
    ncols: usize,
    current_col: usize,
    current_row: usize,
    is_finished: bool,
}

impl<'a> OracleTextSourceParser<'a> {
    /// Run `query` on `conn` and prepare to parse its rows.
    #[throws(OracleSourceError)]
    pub fn new(conn: &'a OracleConn, query: &str, schema: &[OracleTypeSystem]) -> Self {
        let stmt = conn
            .statement(query)
            .prefetch_rows(ORACLE_ARRAY_SIZE)
            .fetch_array_size(ORACLE_ARRAY_SIZE)
            .build()?;
        let rows: OwningHandle<Statement, DummyBox<ResultSet<'a, Row>>> =
            OwningHandle::new_with_fn(Box::new(stmt), |stmt: *const Statement| unsafe {
                DummyBox((*(stmt as *mut Statement)).query(&[]).unwrap())
            });

        Self {
            rows,
            rowbuf: Vec::with_capacity(DB_BUFFER_SIZE),
            ncols: schema.len(),
            current_row: 0,
            current_col: 0,
            is_finished: false,
        }
    }

    #[throws(OracleSourceError)]
    fn next_loc(&mut self) -> (usize, usize) {
        let ret = (self.current_row, self.current_col);
        self.current_row += (self.current_col + 1) / self.ncols;
        self.current_col = (self.current_col + 1) % self.ncols;
        ret
    }
}

impl<'a> PartitionParser<'a> for OracleTextSourceParser<'a> {
    type TypeSystem = OracleTypeSystem;
    type Error = OracleSourceError;

    #[throws(OracleSourceError)]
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
            if let Some(item) = (*self.rows).next() {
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
            impl<'r, 'a> Produce<'r, $t> for OracleTextSourceParser<'a> {
                type Error = OracleSourceError;

                #[throws(OracleSourceError)]
                fn produce(&'r mut self) -> $t {
                    let (ridx, cidx) = self.next_loc()?;
                    let res = self.rowbuf[ridx].get(cidx)?;
                    res
                }
            }

            impl<'r, 'a> Produce<'r, Option<$t>> for OracleTextSourceParser<'a> {
                type Error = OracleSourceError;

                #[throws(OracleSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    let (ridx, cidx) = self.next_loc()?;
                    let res = self.rowbuf[ridx].get(cidx)?;
                    res
                }
            }
        )+
    };
}

impl_produce_text!(i64, bool, f64, String, NaiveDate, NaiveDateTime, Vec<u8>,);

// `TIMESTAMP WITH TIME ZONE`: rust-oracle's `FromSql for DateTime<Utc>` reads the wall-clock time as if it were UTC
// and drops the offset (`11:00:00 -08:00` would become `11:00:00 UTC`). Read it with its offset, then convert.
fn timestamp_tz_to_utc(value: DateTime<FixedOffset>) -> DateTime<Utc> {
    value.with_timezone(&Utc)
}

impl<'r, 'a> Produce<'r, DateTime<Utc>> for OracleTextSourceParser<'a> {
    type Error = OracleSourceError;

    #[throws(OracleSourceError)]
    fn produce(&'r mut self) -> DateTime<Utc> {
        let (ridx, cidx) = self.next_loc()?;
        let value: DateTime<FixedOffset> = self.rowbuf[ridx].get(cidx)?;
        timestamp_tz_to_utc(value)
    }
}

impl<'r, 'a> Produce<'r, Option<DateTime<Utc>>> for OracleTextSourceParser<'a> {
    type Error = OracleSourceError;

    #[throws(OracleSourceError)]
    fn produce(&'r mut self) -> Option<DateTime<Utc>> {
        let (ridx, cidx) = self.next_loc()?;
        let value: Option<DateTime<FixedOffset>> = self.rowbuf[ridx].get(cidx)?;
        value.map(timestamp_tz_to_utc)
    }
}

// Manual implementation for Decimal since Oracle doesn't support it directly via FromSql
impl<'r, 'a> Produce<'r, Decimal> for OracleTextSourceParser<'a> {
    type Error = OracleSourceError;

    #[throws(OracleSourceError)]
    fn produce(&'r mut self) -> Decimal {
        let (ridx, cidx) = self.next_loc()?;
        let s: String = self.rowbuf[ridx].get(cidx)?;
        let res = s.parse::<Decimal>()?;
        res
    }
}

impl<'r, 'a> Produce<'r, Option<Decimal>> for OracleTextSourceParser<'a> {
    type Error = OracleSourceError;

    #[throws(OracleSourceError)]
    fn produce(&'r mut self) -> Option<Decimal> {
        let (ridx, cidx) = self.next_loc()?;
        let s: Option<String> = self.rowbuf[ridx].get(cidx)?;
        match s {
            Some(val) => Some(val.parse::<Decimal>()?),
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pl_sql_blocks_get_their_terminating_semicolon_back() {
        assert_eq!(
            oracle_statement("BEGIN DBMS_SESSION.SET_IDENTIFIER('x'); END"),
            "BEGIN DBMS_SESSION.SET_IDENTIFIER('x'); END;"
        );
        assert_eq!(
            oracle_statement("  declare v number; begin null; end  "),
            "declare v number; begin null; end;"
        );
        assert_eq!(oracle_statement("BEGIN NULL; END;"), "BEGIN NULL; END;");
    }

    #[test]
    fn plain_statements_are_left_alone() {
        for q in [
            "ALTER SESSION SET NLS_DATE_FORMAT = 'YYYY-MM-DD'",
            "BEGINNING_TABLE_UPDATE", // not the BEGIN keyword
            "",
        ] {
            assert_eq!(oracle_statement(q), q);
        }
    }

    use super::*;

    #[test]
    fn timestamp_with_time_zone_keeps_the_instant() {
        let west = FixedOffset::west_opt(8 * 3600).unwrap();
        let value = chrono::TimeZone::with_ymd_and_hms(&west, 1999, 12, 1, 11, 0, 0).unwrap();
        assert_eq!(
            timestamp_tz_to_utc(value).to_rfc3339(),
            "1999-12-01T19:00:00+00:00"
        );
    }

    #[test]
    fn boolean_client_threshold() {
        // versions as reported by `Version::client()` for the Instant Client zips
        assert!(!client_reads_boolean_correctly(&Version::new(
            23, 4, 0, 24, 5
        )));
        assert!(client_reads_boolean_correctly(&Version::new(
            23, 5, 0, 24, 7
        )));
        assert!(client_reads_boolean_correctly(&Version::new(
            23, 26, 3, 0, 0
        )));
    }

    #[test]
    fn check_boolean_client_skips_queries_without_boolean() {
        // no Boolean column -> the client version is never looked up
        let names = vec!["A".to_string()];
        let schema = vec![OracleTypeSystem::NumInt(true)];
        assert!(check_boolean_client(&names, &schema).is_ok());
    }
}
