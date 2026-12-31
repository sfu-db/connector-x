//! Source implementation for databases with an ODBC driver.

mod connection;
mod convert;
mod errors;
mod rowset;
pub(crate) mod sql;
mod value;

pub use self::connection::odbc_conn_string;
pub use self::errors::OdbcSourceError;

use self::connection::Connector;
use fehler::throws;
use url::Url;

/// Smallest and largest value of `col`, or zeros if it has none.
#[throws(OdbcSourceError)]
pub(crate) fn partition_range(
    conn: &Url,
    query: &str,
    col: &str,
    pre_execution_queries: Option<&[String]>,
) -> (i64, i64) {
    let [min, max] = Connector::from_url(conn)?.integers(
        &sql::get_partition_range_query(query, col)?,
        pre_execution_queries.unwrap_or_default(),
    )?;
    (min.unwrap_or(0), max.unwrap_or(0))
}
