// Every helper below belongs to a source that supports partitioning. In a build
// with none of them (e.g. `src_csv` or `src_dummy` alone), the shared imports and
// the `query`/`col` parameters go unused and each `match` keeps only its error arm.
#![cfg_attr(
    not(any(
        feature = "src_postgres",
        feature = "src_sqlite",
        feature = "src_mysql",
        feature = "src_mssql_common",
        feature = "src_oracle",
        feature = "src_bigquery",
        feature = "src_trino",
        feature = "src_clickhouse",
    )),
    allow(unused_imports, unused_variables, unreachable_code)
)]

use std::convert::TryFrom;
#[cfg(feature = "src_clickhouse")]
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::errors::{ConnectorXOutError, OutResult};
use crate::source_options::SourceOptions;
use crate::source_router::{SourceConn, SourceType};
#[cfg(feature = "src_bigquery")]
use crate::sources::bigquery::BigQueryDialect;
#[cfg(feature = "src_clickhouse")]
use crate::sources::clickhouse::{ClickHouseSource, ClickHouseSourceError};
#[cfg(feature = "src_mssql_common")]
use crate::sources::mssql::{
    format_guid_key, guid_split_bounds, parse_guid_key, MsSQLPartitionRange,
};
#[cfg(feature = "src_mssql_tiberius")]
use crate::sources::mssql::{guid_sort_key, mssql_config, FloatN, IntN, MsSQLTypeSystem};
#[cfg(feature = "src_mysql")]
use crate::sources::mysql::{build_opts, MySQLTypeSystem};
#[cfg(feature = "src_oracle")]
use crate::sources::oracle::{sql as oracle_sql, OracleSource};
#[cfg(feature = "src_postgres")]
use crate::sources::postgres::{
    plan::{ColumnOrigin, ColumnStats, PlainTableScan},
    rewrite_tls_args, PostgresTypeSystem,
};
#[cfg(feature = "src_trino")]
use crate::sources::trino::TrinoDialect;
#[cfg(any(
    feature = "src_postgres",
    feature = "src_mysql",
    feature = "src_mssql_tiberius",
    feature = "src_bigquery",
    feature = "src_trino",
    feature = "src_clickhouse",
))]
use crate::sql::get_partition_range_query;
#[cfg(feature = "src_sqlite")]
use crate::sql::get_partition_range_query_sep;
#[cfg(any(
    feature = "src_postgres",
    feature = "src_sqlite",
    feature = "src_mysql",
    feature = "src_mssql_common",
    feature = "src_bigquery",
    feature = "src_trino",
    feature = "src_clickhouse",
    feature = "src_tdengine",
))]
use crate::sql::single_col_partition_query_bounds;
use crate::sql::CXQuery;
use anyhow::anyhow;
use fehler::{throw, throws};
#[cfg(feature = "src_bigquery")]
use gcp_bigquery_client;
#[cfg(feature = "src_postgres")]
use log::debug;
#[cfg(feature = "src_mysql")]
use r2d2_mysql::mysql::{prelude::Queryable, Conn, Row};
#[cfg(feature = "src_sqlite")]
use rusqlite::{types::Type, Connection};
#[cfg(feature = "src_postgres")]
use rust_decimal::{prelude::ToPrimitive, Decimal};
#[cfg(feature = "src_postgres")]
use rust_decimal_macros::dec;
#[cfg(feature = "src_clickhouse")]
use serde::Deserialize;
#[cfg(feature = "src_clickhouse")]
use serde_json::Value as JsonValue;
#[cfg(feature = "src_clickhouse")]
use sqlparser::dialect::ClickHouseDialect;
#[cfg(feature = "src_mssql_common")]
use sqlparser::dialect::MsSqlDialect;
#[cfg(feature = "src_mysql")]
use sqlparser::dialect::MySqlDialect;
#[cfg(feature = "src_postgres")]
use sqlparser::dialect::PostgreSqlDialect;
#[cfg(feature = "src_sqlite")]
use sqlparser::dialect::SQLiteDialect;
#[cfg(feature = "src_mssql_tiberius")]
use tiberius::Client;
#[cfg(feature = "src_mssql_tiberius")]
use tokio::net::TcpStream;
#[cfg(any(
    feature = "src_bigquery",
    feature = "src_mssql_tiberius",
    feature = "src_trino"
))]
use tokio::runtime::Runtime;
#[cfg(feature = "src_mssql_tiberius")]
use tokio_util::compat::TokioAsyncWriteCompatExt;
#[cfg(any(
    feature = "src_postgres",
    feature = "src_mysql",
    feature = "src_mssql_tiberius",
    feature = "src_oracle",
    feature = "src_bigquery",
    feature = "src_trino",
    feature = "src_clickhouse",
    feature = "src_sqlite",
))]
use url::Url;

/// Request to split a query into `num` range partitions on an integer `column` (or, on SQL
/// Server, a `uniqueidentifier` column).
pub struct PartitionQuery {
    query: String,
    column: String,
    min: Option<i64>,
    max: Option<i64>,
    guid_range: Option<(String, String)>,
    num: usize,
    pre_execution_queries: Option<Vec<String>>,
}

impl PartitionQuery {
    /// Create a partition request. When `min` or `max` is `None`, the range is queried from the database.
    pub fn new(query: &str, column: &str, min: Option<i64>, max: Option<i64>, num: usize) -> Self {
        Self {
            query: query.into(),
            column: column.into(),
            min,
            max,
            guid_range: None,
            num,
            pre_execution_queries: None,
        }
    }

    /// Partition a SQL Server `uniqueidentifier` column over `[min, max]`, given as GUID
    /// strings, instead of over an integer range.
    pub fn with_guid_range(mut self, min: &str, max: &str) -> Self {
        self.guid_range = Some((min.into(), max.into()));
        self
    }

    /// Queries to run before the partition range lookup on sources that support them.
    pub fn with_pre_execution_queries(mut self, pre_execution_queries: Option<&[String]>) -> Self {
        self.pre_execution_queries = pre_execution_queries.map(|s| s.to_vec());
        self
    }
}

/// Split the query described by `part` into partition queries.
///
/// On Postgres, `column = "ctid"` splits a single-table query by heap page ranges instead of by
/// a column's values (#1235), and value ranges are placed using the column's `pg_stats`
/// histogram when there is one, so the partitions hold about the same number of rows (#1239).
pub fn partition(part: &PartitionQuery, source_conn: &SourceConn) -> OutResult<Vec<CXQuery>> {
    partition_with_options(part, source_conn, &SourceOptions::default())
}

/// Like [`partition`], applying backend-specific `options` to the connection
/// used to discover the partition range.
// Same error type as `partition`; shrinking `ConnectorXOutError` is out of scope.
#[allow(clippy::result_large_err)]
pub fn partition_with_options(
    part: &PartitionQuery,
    source_conn: &SourceConn,
    options: &SourceOptions,
) -> OutResult<Vec<CXQuery>> {
    source_conn.check_options(options)?;
    if part.num == 0 {
        throw!(anyhow!("partition count (num) must be greater than zero"));
    }

    #[cfg(feature = "src_postgres")]
    if matches!(source_conn.ty, SourceType::Postgres) && part.column.eq_ignore_ascii_case("ctid") {
        if part.min.is_some() || part.max.is_some() {
            throw!(anyhow!(
                "partition_range can't be used with partition_on=\"ctid\": the ranges are pages, found from the table's size"
            ));
        }
        return pg_ctid_partition(
            &source_conn.conn,
            &part.query,
            part.num,
            part.pre_execution_queries.as_deref(),
        );
    }

    if let Some((min, max)) = &part.guid_range {
        if part.min.is_some() || part.max.is_some() {
            throw!(anyhow!(
                "partition_range can't be both an integer and a GUID range"
            ));
        }
        #[cfg(feature = "src_mssql_common")]
        if matches!(source_conn.ty, SourceType::MsSQL) {
            let (min, max) = (parse_guid_key(min)?, parse_guid_key(max)?);
            if max < min {
                throw!(anyhow!(
                    "partition range is invalid: max ({}) sorts before min ({}) in SQL Server's \
                     uniqueidentifier order",
                    format_guid_key(max),
                    format_guid_key(min)
                ));
            }
            return mssql_guid_partition(part, min, max, false);
        }
        throw!(anyhow!(
            "a GUID partition_range ({min:?}, {max:?}) is only supported on SQL Server \
             uniqueidentifier columns; {:?} needs an integer range",
            source_conn.ty
        ));
    }

    let (min, max, balanced) = match source_conn.ty {
        #[cfg(feature = "src_postgres")]
        SourceType::Postgres => pg_range_and_bounds(&source_conn.conn, part)?,
        #[cfg(feature = "src_mssql_common")]
        SourceType::MsSQL if part.min.is_none() && part.max.is_none() => {
            let range = timed_range_query(|| {
                mssql_col_range(
                    source_conn,
                    &part.query,
                    &part.column,
                    part.pre_execution_queries.as_deref(),
                    options,
                )
            })?;
            match range {
                MsSQLPartitionRange::Int(min, max) => (min, max, None),
                MsSQLPartitionRange::Guid(min, max) => {
                    return mssql_guid_partition(part, min, max, true)
                }
            }
        }
        _ => {
            let (min, max) = match (part.min, part.max) {
                (None, None) => timed_range_query(|| {
                    col_range(
                        source_conn,
                        &part.query,
                        &part.column,
                        part.pre_execution_queries.as_deref(),
                        options,
                    )
                })?,
                (Some(min), Some(max)) => (min, max),
                _ => throw!(anyhow!(
                    "partition_query range can not be partially specified",
                )),
            };
            (min, max, None)
        }
    };

    let bounds = match balanced {
        Some(bounds) => bounds,
        None => equal_width_bounds(min, max, part.num)?,
    };
    // When ConnectorX found the range itself (or estimated it, #1237), the first and last
    // partitions are open-ended: the result is the same for values inside the range, and values
    // outside it, from rows written since or missed by an estimate, are still read. NULLs stay
    // excluded, as before. A range the caller gave is applied as given.
    let open = part.min.is_none() && part.num > 1;
    let last = bounds.len() - 2;
    bounds
        .windows(2)
        .enumerate()
        .map(|(i, w)| {
            let lower = (!(open && i == 0)).then_some(w[0]);
            let upper = (!(open && i == last)).then_some(w[1]);
            get_part_query_bounds(source_conn, &part.query, &part.column, lower, upper)
        })
        .collect()
}

/// Split a SQL Server `uniqueidentifier` column's range `[min, max]` (sort keys, see
/// [`crate::sources::mssql::guid_sort_key`]) into `part.num` ranges of equal width in SQL
/// Server's GUID order. As for integer columns, the first and last partitions are open-ended
/// when ConnectorX found the range itself (`found`), and NULLs are not read.
#[cfg(feature = "src_mssql_common")]
fn mssql_guid_partition(
    part: &PartitionQuery,
    min: u128,
    max: u128,
    found: bool,
) -> OutResult<Vec<CXQuery>> {
    let bounds: Vec<String> = guid_split_bounds(min, max, part.num)
        .into_iter()
        .map(format_guid_key)
        .collect();
    let open = found && part.num > 1;
    let last = part.num - 1;
    (0..part.num)
        .map(|i| {
            let lower = (!(open && i == 0)).then_some(bounds[i].as_str());
            let upper = (!(open && i == last)).then_some(bounds[i + 1].as_str());
            let query = crate::sql::single_col_partition_query_guid(
                &part.query,
                &part.column,
                lower,
                upper,
                i == last,
                &MsSqlDialect {},
            )?;
            Ok(CXQuery::Wrapped(query))
        })
        .collect()
}

/// Run a partition range query, saying how long it took. It runs the whole query once more
/// before any data is read, which for a join or an aggregation can take as long as the read
/// itself (#1237).
fn timed_range_query<T>(run: impl FnOnce() -> OutResult<T>) -> OutResult<T> {
    let start = Instant::now();
    let result = run();
    let elapsed = start.elapsed();
    if elapsed >= Duration::from_secs(1) {
        log::info!(
            "the partition range query (MIN/MAX of the partition column over the whole query) \
             took {elapsed:.1?}; pass partition_range=(min, max) to skip it"
        );
    } else {
        log::debug!("the partition range query took {elapsed:.1?}");
    }
    result
}

/// Check that `[min, max]` is a valid partition range.
#[throws(ConnectorXOutError)]
fn check_range(min: i64, max: i64) {
    if max < min {
        throw!(anyhow!(
            "partition range is invalid: max ({}) must be greater than or equal to min ({})",
            max,
            min
        ));
    }
}

/// Split `[min, max]` into `num` ranges of equal width: `num + 1` bounds from `min` to
/// `max + 1`, the last range taking the remainder.
#[throws(ConnectorXOutError)]
fn equal_width_bounds(min: i64, max: i64, num: usize) -> Vec<i64> {
    let num = i64::try_from(num).map_err(|_| {
        anyhow!(
            "partition count (num) is too large to represent safely: {}",
            num
        )
    })?;

    check_range(min, max)?;

    let range_len = max
        .checked_sub(min)
        .and_then(|value| value.checked_add(1))
        .ok_or_else(|| {
            anyhow!(
                "partition range overflow: min={}, max={} is too large",
                min,
                max
            )
        })?;

    let partition_size = range_len / num;

    let final_upper = max.checked_add(1).ok_or_else(|| {
        anyhow!(
            "partition upper bound overflow: max={} cannot be incremented safely",
            max
        )
    })?;

    let mut bounds = vec![min];
    for i in 1i64..=num {
        let bound = if i == num {
            final_upper
        } else {
            i.checked_mul(partition_size)
                .and_then(|offset| min.checked_add(offset))
                .ok_or_else(|| {
                    anyhow!(
                        "partition upper bound overflow: min={}, step={}, partition_size={}",
                        min,
                        i,
                        partition_size
                    )
                })?
        };
        bounds.push(bound);
    }
    bounds
}

/// Return the minimum and maximum of column `col` in the result of `query`.
pub fn get_col_range(source_conn: &SourceConn, query: &str, col: &str) -> OutResult<(i64, i64)> {
    col_range(source_conn, query, col, None, &SourceOptions::default())
}

/// Like `get_col_range`, but runs `pre_execution_queries` first on MySQL, Postgres, Oracle, MsSQL and ODBC.
pub fn get_col_range_with_pre_queries(
    source_conn: &SourceConn,
    query: &str,
    col: &str,
    pre_execution_queries: Option<&[String]>,
) -> OutResult<(i64, i64)> {
    col_range(
        source_conn,
        query,
        col,
        pre_execution_queries,
        &SourceOptions::default(),
    )
}

/// Like [`get_col_range`], applying backend-specific `options` to the
/// connection that runs the range query.
// Same error type as `get_col_range`; shrinking `ConnectorXOutError` is out of scope.
#[allow(clippy::result_large_err)]
pub fn get_col_range_with_options(
    source_conn: &SourceConn,
    query: &str,
    col: &str,
    options: &SourceOptions,
) -> OutResult<(i64, i64)> {
    col_range(source_conn, query, col, None, options)
}

/// Range lookup shared by the public `get_col_range*` functions and
/// [`partition_with_options`]. Apply session setup on sources that support it.
#[allow(clippy::result_large_err)]
#[allow(unused_variables)]
fn col_range(
    source_conn: &SourceConn,
    query: &str,
    col: &str,
    pre_execution_queries: Option<&[String]>,
    options: &SourceOptions,
) -> OutResult<(i64, i64)> {
    source_conn.check_options(options)?;
    match source_conn.ty {
        #[cfg(feature = "src_postgres")]
        SourceType::Postgres => {
            pg_get_partition_range(&source_conn.conn, query, col, pre_execution_queries)
        }
        #[cfg(feature = "src_sqlite")]
        SourceType::SQLite => sqlite_get_partition_range(&source_conn.conn, query, col),
        #[cfg(feature = "src_odbc")]
        SourceType::Odbc => Ok(crate::sources::odbc::partition_range(
            &source_conn.conn,
            query,
            col,
            pre_execution_queries,
        )?),
        #[cfg(feature = "src_mysql")]
        SourceType::MySQL => {
            mysql_get_partition_range(&source_conn.conn, query, col, pre_execution_queries)
        }
        #[cfg(feature = "src_mssql_common")]
        SourceType::MsSQL => {
            match mssql_col_range(source_conn, query, col, pre_execution_queries, options)? {
                MsSQLPartitionRange::Int(min, max) => Ok((min, max)),
                MsSQLPartitionRange::Guid(..) => Err(anyhow!(
                    "{col} is a uniqueidentifier column: its range is not an integer range, \
                     though partition() can split it"
                )
                .into()),
            }
        }
        #[cfg(feature = "src_oracle")]
        SourceType::Oracle => {
            oracle_get_partition_range(&source_conn.conn, query, col, pre_execution_queries)
        }
        #[cfg(feature = "src_bigquery")]
        SourceType::BigQuery => bigquery_get_partition_range(&source_conn.conn, query, col),
        #[cfg(feature = "src_trino")]
        SourceType::Trino => trino_get_partition_range(&source_conn.conn, query, col),
        #[cfg(feature = "src_clickhouse")]
        SourceType::ClickHouse => clickhouse_get_partition_range(&source_conn.conn, query, col),
        #[cfg(feature = "src_tdengine")]
        SourceType::TDengine => Ok(crate::sources::tdengine::get_partition_range(
            &source_conn.conn,
            query,
            col,
        )?),
        _ => Err(ConnectorXOutError::SourceNotSupport(format!(
            "{:?}",
            source_conn.ty
        ))),
    }
}

/// The MIN/MAX of `col` in the result of `query` on SQL Server, with the active driver.
/// SQL Server `options` (such as an Entra ID access token) apply to its connection.
#[cfg(feature = "src_mssql_common")]
fn mssql_col_range(
    source_conn: &SourceConn,
    query: &str,
    col: &str,
    pre_execution_queries: Option<&[String]>,
    options: &SourceOptions,
) -> OutResult<MsSQLPartitionRange> {
    let mssql_options = options.mssql_or_default();
    #[cfg(feature = "src_mssql_tds")]
    let tds = || -> OutResult<MsSQLPartitionRange> {
        Ok(crate::sources::mssql::tds_get_partition_range(
            &source_conn.conn,
            &mssql_options,
            query,
            col,
            pre_execution_queries,
        )?)
    };
    // Tiberius can't use an access token: fail instead of falling back to URL credentials.
    #[cfg(feature = "src_mssql_tiberius")]
    let tiberius = || -> OutResult<MsSQLPartitionRange> {
        mssql_options.validate()?;
        crate::sources::mssql::tiberius_reject_unsupported_options(&mssql_options)?;
        mssql_get_partition_range(&source_conn.conn, query, col, pre_execution_queries)
    };

    #[cfg(all(feature = "src_mssql_tiberius", feature = "src_mssql_tds"))]
    return match crate::sources::mssql::active_driver() {
        crate::sources::mssql::MsSQLDriverKind::Tiberius => tiberius(),
        crate::sources::mssql::MsSQLDriverKind::MssqlTds => tds(),
    };
    #[cfg(all(feature = "src_mssql_tiberius", not(feature = "src_mssql_tds")))]
    return tiberius();
    #[cfg(all(feature = "src_mssql_tds", not(feature = "src_mssql_tiberius")))]
    return tds();
}

/// Return `query` restricted to rows where `col` is in `[lower, upper)`.
#[throws(ConnectorXOutError)]
pub fn get_part_query(
    source_conn: &SourceConn,
    query: &str,
    col: &str,
    lower: i64,
    upper: i64,
) -> CXQuery<String> {
    get_part_query_bounds(source_conn, query, col, Some(lower), Some(upper))?
}

/// Like [`get_part_query`], with either side of the range left open when its bound is `None`.
#[throws(ConnectorXOutError)]
pub fn get_part_query_bounds(
    source_conn: &SourceConn,
    query: &str,
    col: &str,
    lower: Option<i64>,
    upper: Option<i64>,
) -> CXQuery<String> {
    let query = match source_conn.ty {
        #[cfg(feature = "src_odbc")]
        SourceType::Odbc => {
            crate::sources::odbc::sql::single_col_partition_query(query, col, lower, upper)?
        }
        #[cfg(feature = "src_postgres")]
        SourceType::Postgres => {
            single_col_partition_query_bounds(query, col, lower, upper, &PostgreSqlDialect {})?
        }
        #[cfg(feature = "src_sqlite")]
        SourceType::SQLite => {
            single_col_partition_query_bounds(query, col, lower, upper, &SQLiteDialect {})?
        }
        #[cfg(feature = "src_mysql")]
        SourceType::MySQL => {
            single_col_partition_query_bounds(query, col, lower, upper, &MySqlDialect {})?
        }
        #[cfg(feature = "src_mssql_common")]
        SourceType::MsSQL => {
            single_col_partition_query_bounds(query, col, lower, upper, &MsSqlDialect {})?
        }
        #[cfg(feature = "src_oracle")]
        SourceType::Oracle => {
            oracle_sql::single_col_partition_query_bounds(query, col, lower, upper)
        }
        #[cfg(feature = "src_bigquery")]
        SourceType::BigQuery => {
            single_col_partition_query_bounds(query, col, lower, upper, &BigQueryDialect {})?
        }
        #[cfg(feature = "src_trino")]
        SourceType::Trino => {
            single_col_partition_query_bounds(query, col, lower, upper, &TrinoDialect {})?
        }
        #[cfg(feature = "src_clickhouse")]
        SourceType::ClickHouse => {
            single_col_partition_query_bounds(query, col, lower, upper, &ClickHouseDialect {})?
        }
        #[cfg(feature = "src_tdengine")]
        SourceType::TDengine => single_col_partition_query_bounds(
            query,
            col,
            lower,
            upper,
            &sqlparser::dialect::GenericDialect {},
        )?,
        _ => throw!(ConnectorXOutError::SourceNotSupport(format!(
            "{:?}",
            source_conn.ty
        ))),
    };
    CXQuery::Wrapped(query)
}

/// Connect to Postgres and run the pre-execution queries.
#[cfg(feature = "src_postgres")]
#[throws(ConnectorXOutError)]
fn pg_connect(conn: &Url, pre_execution_queries: Option<&[String]>) -> postgres::Client {
    let (config, tls) = rewrite_tls_args(conn)?;
    let mut client = match tls {
        None => config.connect(postgres::NoTls)?,
        Some(tls_conn) => config.connect(tls_conn)?,
    };
    for pre_query in pre_execution_queries.unwrap_or_default() {
        client.query(pre_query.as_str(), &[])?;
    }
    client
}

#[cfg(feature = "src_postgres")]
#[throws(ConnectorXOutError)]
fn pg_get_partition_range(
    conn: &Url,
    query: &str,
    col: &str,
    pre_execution_queries: Option<&[String]>,
) -> (i64, i64) {
    let mut client = pg_connect(conn, pre_execution_queries)?;
    pg_query_range(&mut client, query, col)?
}

/// The partition range of `part`, and, when the column's statistics describe it, bounds that
/// give each partition about the same number of rows (#1239). When the query doesn't filter
/// the column's table, the range itself is estimated from the statistics, so no MIN/MAX query
/// re-runs the whole query (#1237). One connection serves all lookups, and none is opened when
/// the range is given and there are no statistics to consult.
#[cfg(feature = "src_postgres")]
#[throws(ConnectorXOutError)]
fn pg_range_and_bounds(conn: &Url, part: &PartitionQuery) -> (i64, i64, Option<Vec<i64>>) {
    let given = match (part.min, part.max) {
        (None, None) => None,
        (Some(min), Some(max)) => {
            check_range(min, max)?;
            Some((min, max))
        }
        _ => throw!(anyhow!(
            "partition_query range can not be partially specified",
        )),
    };
    let origin = (part.num > 1)
        .then(|| ColumnOrigin::resolve(&part.query, &part.column))
        .flatten();
    if let (Some((min, max)), None) = (given, &origin) {
        return (min, max, None);
    }

    let mut client = pg_connect(conn, part.pre_execution_queries.as_deref())?;
    let stats = origin
        .as_ref()
        .and_then(|origin| pg_origin_stats(&mut client, origin));
    let estimate = origin
        .as_ref()
        .filter(|origin| origin.unfiltered)
        .and(stats.as_ref())
        .and_then(ColumnStats::estimated_range);
    let (min, max) = match (given, estimate) {
        (Some(range), _) => range,
        (None, Some(range)) => {
            debug!("partition range {range:?} estimated from pg_stats");
            range
        }
        (None, None) => {
            timed_range_query(|| pg_query_range(&mut client, &part.query, &part.column))?
        }
    };
    check_range(min, max)?;
    let bounds = stats.and_then(|stats| stats.balanced_bounds(min, max, part.num));
    (min, max, bounds)
}

/// The statistics of the column `origin` points to, when exactly one of its candidate tables
/// has the column and statistics for it.
#[cfg(feature = "src_postgres")]
fn pg_origin_stats(client: &mut postgres::Client, origin: &ColumnOrigin) -> Option<ColumnStats> {
    let mut found = vec![];
    for table in &origin.tables {
        match pg_column_stats(client, table, &origin.column) {
            Ok(Some(stats)) => found.push(stats),
            Ok(None) => {}
            Err(e) => debug!("cannot read pg_stats for {table}.{}: {e}", origin.column),
        }
    }
    (found.len() == 1).then(|| found.remove(0))
}

/// What `pg_stats` knows about `column` of `table`; `None` when it has no usable statistics
/// (never analyzed, or not numeric).
#[cfg(feature = "src_postgres")]
fn pg_column_stats(
    client: &mut postgres::Client,
    table: &str,
    column: &str,
) -> Result<Option<ColumnStats>, postgres::Error> {
    // `inherited` rows describe a table together with its children or partitions, which is
    // what a query on the parent reads.
    let row = client.query_opt(
        "SELECT s.null_frac, s.most_common_vals::text, s.most_common_freqs, \
                s.histogram_bounds::text \
         FROM pg_stats s \
         JOIN pg_namespace n ON n.nspname = s.schemaname \
         JOIN pg_class c ON c.relnamespace = n.oid AND c.relname = s.tablename \
         WHERE c.oid = to_regclass($1) AND s.attname = $2 \
         ORDER BY s.inherited DESC LIMIT 1",
        &[&table, &column],
    )?;
    Ok(row.and_then(|row| {
        let freqs: Option<Vec<f32>> = row.get(2);
        ColumnStats::from_pg_stats(
            row.get(0),
            row.get::<_, Option<String>>(1).as_deref(),
            freqs.as_deref(),
            row.get::<_, Option<String>>(3).as_deref(),
        )
    }))
}

/// Split a single-table `query` into `num` queries over ranges of the table's heap pages
/// (#1235). Needs Postgres 14 or later, where such a range is read as a TID Range Scan.
#[cfg(feature = "src_postgres")]
#[throws(ConnectorXOutError)]
fn pg_ctid_partition(
    conn: &Url,
    query: &str,
    num: usize,
    pre_execution_queries: Option<&[String]>,
) -> Vec<CXQuery> {
    let scan = PlainTableScan::parse(query).ok_or_else(|| {
        anyhow!(
            "partition_on=\"ctid\" needs a query that reads one table row by row: no joins, \
             subqueries in FROM, DISTINCT, GROUP BY, aggregates, window functions, LIMIT or \
             OFFSET. Partition on a column instead. Query: {query}"
        )
    })?;
    let mut client = pg_connect(conn, pre_execution_queries)?;
    let version: i32 = client
        .query_one("SELECT current_setting('server_version_num')::int", &[])?
        .get(0);
    if version < 140000 {
        throw!(anyhow!(
            "partition_on=\"ctid\" needs PostgreSQL 14 or later (server_version_num is {version}); \
             older servers would scan the whole table once per partition"
        ));
    }
    let row = client.query_opt(
        "SELECT c.relkind::text, \
                pg_relation_size(c.oid) / current_setting('block_size')::bigint \
         FROM pg_class c WHERE c.oid = to_regclass($1)",
        &[&scan.table],
    )?;
    let Some(row) = row else {
        throw!(anyhow!(
            "partition_on=\"ctid\": table {} not found",
            scan.table
        ));
    };
    let relkind: String = row.get(0);
    let pages: i64 = row.get(1);
    match relkind.as_str() {
        "r" | "m" => {}
        "p" => throw!(anyhow!(
            "partition_on=\"ctid\": {} is a partitioned table, which has no pages of its own. \
             Read its partitions, or partition on a column",
            scan.table
        )),
        _ => throw!(anyhow!(
            "partition_on=\"ctid\" needs a table or materialized view, and {} is not one \
             (a view or foreign table, for example). Partition on a column instead",
            scan.table
        )),
    }
    scan.page_range_queries(pages.max(0) as u64, num)
        .into_iter()
        .map(CXQuery::Naked)
        .collect()
}

/// Run the MIN/MAX range query for `col` on `client`.
#[cfg(feature = "src_postgres")]
#[throws(ConnectorXOutError)]
fn pg_query_range(client: &mut postgres::Client, query: &str, col: &str) -> (i64, i64) {
    let range_query = get_partition_range_query(query, col, &PostgreSqlDialect {})?;
    let row = client.query_one(range_query.as_str(), &[])?;

    let col_type = PostgresTypeSystem::for_column(col, row.columns()[0].type_())?;
    let (min_v, max_v) = match col_type {
        PostgresTypeSystem::Int2(_) => {
            let min_v: Option<i16> = row.get(0);
            let max_v: Option<i16> = row.get(1);
            (min_v.unwrap_or(0) as i64, max_v.unwrap_or(0) as i64)
        }
        PostgresTypeSystem::Int4(_) => {
            let min_v: Option<i32> = row.get(0);
            let max_v: Option<i32> = row.get(1);
            (min_v.unwrap_or(0) as i64, max_v.unwrap_or(0) as i64)
        }
        PostgresTypeSystem::Int8(_) => {
            let min_v: Option<i64> = row.get(0);
            let max_v: Option<i64> = row.get(1);
            (min_v.unwrap_or(0), max_v.unwrap_or(0))
        }
        PostgresTypeSystem::Float4(_) => {
            let min_v: Option<f32> = row.get(0);
            let max_v: Option<f32> = row.get(1);
            (min_v.unwrap_or(0.0) as i64, max_v.unwrap_or(0.0) as i64)
        }
        PostgresTypeSystem::Float8(_) => {
            let min_v: Option<f64> = row.get(0);
            let max_v: Option<f64> = row.get(1);
            (min_v.unwrap_or(0.0) as i64, max_v.unwrap_or(0.0) as i64)
        }
        PostgresTypeSystem::Numeric(_) => {
            let min_v: Option<Decimal> = row.get(0);
            let max_v: Option<Decimal> = row.get(1);
            (
                min_v.unwrap_or(dec!(0.0)).to_i64().unwrap_or(0),
                max_v.unwrap_or(dec!(0.0)).to_i64().unwrap_or(0),
            )
        }
        _ => throw!(anyhow!(
            "Partition can only be done on int or float columns"
        )),
    };

    (min_v, max_v)
}

#[cfg(feature = "src_sqlite")]
#[throws(ConnectorXOutError)]
fn sqlite_get_partition_range(conn: &Url, query: &str, col: &str) -> (i64, i64) {
    // remove the first "sqlite://" manually since url.path is not correct for windows and for relative path.
    // The path is percent-encoded (as the Python ConnectionUrl helper does), so decode it the same way
    // SQLiteSource::new does; otherwise e.g. `C%3A%5C...` on Windows opens the wrong file.
    // `connect_timeout` is not part of the file name.
    let (path, _) = crate::sources::sqlite::split_connect_timeout(&conn.as_str()[9..])?;
    let path = urlencoding::decode(&path).map_err(|e| anyhow!(e))?;
    let conn = Connection::open(path.as_ref())?;
    // SQLite only optimize min max queries when there is only one aggregation
    // https://www.sqlite.org/optoverview.html#minmax
    let (min_query, max_query) = get_partition_range_query_sep(query, col, &SQLiteDialect {})?;
    let mut error = None;
    let min_v = conn.query_row(min_query.as_str(), [], |row| {
        // declare type for count query will be None, only need to check the returned value type
        let col_type = row.get_ref(0)?.data_type();
        match col_type {
            Type::Integer => row.get(0),
            Type::Real => {
                let v: f64 = row.get(0)?;
                Ok(v as i64)
            }
            Type::Null => Ok(0),
            _ => {
                error = Some(anyhow!("Partition can only be done on integer columns"));
                Ok(0)
            }
        }
    })?;
    match error {
        None => {}
        Some(e) => throw!(e),
    }
    let max_v = conn.query_row(max_query.as_str(), [], |row| {
        let col_type = row.get_ref(0)?.data_type();
        match col_type {
            Type::Integer => row.get(0),
            Type::Real => {
                let v: f64 = row.get(0)?;
                Ok(v as i64)
            }
            Type::Null => Ok(0),
            _ => {
                error = Some(anyhow!("Partition can only be done on integer columns"));
                Ok(0)
            }
        }
    })?;
    match error {
        None => {}
        Some(e) => throw!(e),
    }

    (min_v, max_v)
}

#[cfg(feature = "src_mysql")]
#[throws(ConnectorXOutError)]
fn mysql_get_partition_range(
    conn: &Url,
    query: &str,
    col: &str,
    pre_execution_queries: Option<&[String]>,
) -> (i64, i64) {
    // One connection: `Pool::new` would open the driver's default minimum of 10, one after
    // another, before handing out the first. Over a network that is most of a partitioned
    // read's fixed cost (#1240).
    let mut conn = Conn::new(build_opts(conn.as_str())?)?;
    for pre_query in pre_execution_queries.unwrap_or_default() {
        conn.query_drop(pre_query)?;
    }
    let range_query = get_partition_range_query(query, col, &MySqlDialect {})?;
    let row: Row = conn
        .query_first(range_query)?
        .ok_or_else(|| anyhow!("mysql range: no row returns"))?;

    let col_type = MySQLTypeSystem::from((
        &row.columns()[0].column_type(),
        &row.columns()[0].flags(),
        row.columns()[0].character_set(),
    ));

    let (min_v, max_v) = match col_type {
        MySQLTypeSystem::Tiny(_) => {
            let min_v: Option<i8> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<i8> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0) as i64, max_v.unwrap_or(0) as i64)
        }
        MySQLTypeSystem::Short(_) => {
            let min_v: Option<i16> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<i16> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0) as i64, max_v.unwrap_or(0) as i64)
        }
        MySQLTypeSystem::Int24(_) => {
            let min_v: Option<i32> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<i32> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0) as i64, max_v.unwrap_or(0) as i64)
        }
        MySQLTypeSystem::Long(_) => {
            let min_v: Option<i64> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<i64> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0), max_v.unwrap_or(0))
        }
        MySQLTypeSystem::LongLong(_) => {
            let min_v: Option<i64> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<i64> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0), max_v.unwrap_or(0))
        }
        MySQLTypeSystem::UTiny(_) => {
            let min_v: Option<u8> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<u8> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0) as i64, max_v.unwrap_or(0) as i64)
        }
        MySQLTypeSystem::UShort(_) => {
            let min_v: Option<u16> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<u16> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0) as i64, max_v.unwrap_or(0) as i64)
        }
        MySQLTypeSystem::UInt24(_) => {
            let min_v: Option<u32> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<u32> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0) as i64, max_v.unwrap_or(0) as i64)
        }
        MySQLTypeSystem::ULong(_) => {
            let min_v: Option<u32> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<u32> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0) as i64, max_v.unwrap_or(0) as i64)
        }
        MySQLTypeSystem::ULongLong(_) => {
            let min_v: Option<u64> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<u64> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0) as i64, max_v.unwrap_or(0) as i64)
        }
        MySQLTypeSystem::Float(_) => {
            let min_v: Option<f32> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<f32> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0.0) as i64, max_v.unwrap_or(0.0) as i64)
        }
        MySQLTypeSystem::Double(_) => {
            let min_v: Option<f64> = row
                .get(0)
                .ok_or_else(|| anyhow!("mysql range: cannot get min value"))?;
            let max_v: Option<f64> = row
                .get(1)
                .ok_or_else(|| anyhow!("mysql range: cannot get max value"))?;
            (min_v.unwrap_or(0.0) as i64, max_v.unwrap_or(0.0) as i64)
        }
        _ => throw!(anyhow!("Partition can only be done on int columns")),
    };

    (min_v, max_v)
}

#[cfg(feature = "src_mssql_tiberius")]
#[throws(ConnectorXOutError)]
fn mssql_get_partition_range(
    conn: &Url,
    query: &str,
    col: &str,
    pre_execution_queries: Option<&[String]>,
) -> MsSQLPartitionRange {
    let rt = Runtime::new().expect("Failed to create runtime");
    let config = mssql_config(conn)?;
    let tcp = rt.block_on(TcpStream::connect(config.get_addr()))?;
    tcp.set_nodelay(true)?;

    let mut client = rt.block_on(Client::connect(config, tcp.compat_write()))?;
    for pre_query in pre_execution_queries.unwrap_or_default() {
        rt.block_on(async {
            client
                .simple_query(pre_query.as_str())
                .await?
                .into_results()
                .await
        })?;
    }

    let range_query = get_partition_range_query(query, col, &MsSqlDialect {})?;
    let query_result = rt.block_on(client.query(range_query.as_str(), &[]))?;
    let row = rt.block_on(query_result.into_row())?.unwrap();

    let col_type = MsSQLTypeSystem::from(&row.columns()[0].column_type());
    let (min_v, max_v) = match col_type {
        MsSQLTypeSystem::Tinyint(_) => {
            let min_v: u8 = row.get(0).unwrap_or(0);
            let max_v: u8 = row.get(1).unwrap_or(0);
            (min_v as i64, max_v as i64)
        }
        MsSQLTypeSystem::Smallint(_) => {
            let min_v: i16 = row.get(0).unwrap_or(0);
            let max_v: i16 = row.get(1).unwrap_or(0);
            (min_v as i64, max_v as i64)
        }
        MsSQLTypeSystem::Int(_) => {
            let min_v: i32 = row.get(0).unwrap_or(0);
            let max_v: i32 = row.get(1).unwrap_or(0);
            (min_v as i64, max_v as i64)
        }
        MsSQLTypeSystem::Bigint(_) => {
            let min_v: i64 = row.get(0).unwrap_or(0);
            let max_v: i64 = row.get(1).unwrap_or(0);
            (min_v, max_v)
        }
        MsSQLTypeSystem::Intn(_) => {
            let min_v: IntN = row.get(0).unwrap_or(IntN(0));
            let max_v: IntN = row.get(1).unwrap_or(IntN(0));
            (min_v.0, max_v.0)
        }
        MsSQLTypeSystem::Float24(_) => {
            let min_v: f32 = row.get(0).unwrap_or(0.0);
            let max_v: f32 = row.get(1).unwrap_or(0.0);
            (min_v as i64, max_v as i64)
        }
        MsSQLTypeSystem::Float53(_) => {
            let min_v: f64 = row.get(0).unwrap_or(0.0);
            let max_v: f64 = row.get(1).unwrap_or(0.0);
            (min_v as i64, max_v as i64)
        }
        MsSQLTypeSystem::Floatn(_) => {
            let min_v: FloatN = row.get(0).unwrap_or(FloatN(0.0));
            let max_v: FloatN = row.get(1).unwrap_or(FloatN(0.0));
            (min_v.0 as i64, max_v.0 as i64)
        }
        MsSQLTypeSystem::Uniqueidentifier(_) => {
            // MIN/MAX over no rows (or only NULLs) is NULL: an empty range at the nil GUID.
            let key = |i: usize| -> OutResult<u128> {
                let guid: Option<uuid_old::Uuid> = row.try_get(i).map_err(|e| anyhow!("{e}"))?;
                Ok(guid.map_or(0, |g| guid_sort_key(g.as_bytes())))
            };
            return MsSQLPartitionRange::Guid(key(0)?, key(1)?);
        }
        _ => throw!(anyhow!(
            "Partition can only be done on int, float or uniqueidentifier columns"
        )),
    };

    MsSQLPartitionRange::Int(min_v, max_v)
}

#[cfg(feature = "src_oracle")]
#[throws(ConnectorXOutError)]
fn oracle_get_partition_range(
    conn: &Url,
    query: &str,
    col: &str,
    pre_execution_queries: Option<&[String]>,
) -> (i64, i64) {
    use crate::sources::Source;
    let mut source = OracleSource::new(conn.as_str(), 1)?;
    source.set_pre_execution_queries(pre_execution_queries);
    let conn = source.get_conn()?;
    let range_query = oracle_sql::get_partition_range_query(query, col);
    let row = conn.query_row(range_query.as_str(), &[])?;
    let min_v: i64 = row.get(0).unwrap_or(0);
    let max_v: i64 = row.get(1).unwrap_or(0);
    (min_v, max_v)
}

#[cfg(feature = "src_bigquery")]
#[throws(ConnectorXOutError)] // TODO
fn bigquery_get_partition_range(conn: &Url, query: &str, col: &str) -> (i64, i64) {
    let rt = Runtime::new().expect("Failed to create runtime");
    let url = Url::parse(conn.as_str())?;
    let sa_key_path = url.path();
    let client = rt.block_on(gcp_bigquery_client::Client::from_service_account_key_file(
        sa_key_path,
    ))?;

    let auth_data = std::fs::read_to_string(sa_key_path)?;
    let auth_json: serde_json::Value = serde_json::from_str(&auth_data)?;
    let project_id = auth_json
        .get("project_id")
        .ok_or_else(|| anyhow!("Cannot get project_id from auth file"))?
        .as_str()
        .ok_or_else(|| anyhow!("Cannot get project_id as string from auth file"))?;
    let range_query = get_partition_range_query(query, col, &BigQueryDialect {})?;

    let query_result = rt.block_on(client.job().query(
        project_id,
        gcp_bigquery_client::model::query_request::QueryRequest::new(range_query.as_str()),
    ))?;
    let mut rs = gcp_bigquery_client::model::query_response::ResultSet::new_from_query_response(
        query_result,
    );
    rs.next_row();
    let min_v = rs.get_i64(0)?.unwrap_or(0);
    let max_v = rs.get_i64(1)?.unwrap_or(0);

    (min_v, max_v)
}

#[cfg(feature = "src_trino")]
#[throws(ConnectorXOutError)]
fn trino_get_partition_range(conn: &Url, query: &str, col: &str) -> (i64, i64) {
    use crate::sources::trino::{build_client_from_url, TrinoDialect, TrinoPartitionQueryResult};

    let rt = Runtime::new().expect("Failed to create runtime");

    let client =
        build_client_from_url(conn).map_err(|e| anyhow!("Failed to build Trino client: {}", e))?;

    let range_query = get_partition_range_query(query, col, &TrinoDialect {})?;
    let query_result = rt.block_on(client.get_all::<TrinoPartitionQueryResult>(range_query));

    let query_result = query_result
        .map(|data_set| data_set.into_vec())
        .map_err(|e| anyhow!("Failed to get query result: {}", e))?;

    // MIN/MAX over no rows gives one row of NULLs, so the columns are
    // optional. That case, and an empty data set, map to (0, 0) as with prusto.
    match query_result.first() {
        Some(row) => (row._col0.unwrap_or(0), row._col1.unwrap_or(0)),
        None => (0, 0),
    }
}

#[cfg(feature = "src_clickhouse")]
#[throws(ConnectorXOutError)]
fn clickhouse_get_partition_range(conn: &Url, query: &str, col: &str) -> (i64, i64) {
    use sqlparser::dialect::ClickHouseDialect;

    let rt = Arc::new(tokio::runtime::Runtime::new().expect("Failed to create runtime"));
    let clickhouse_source = ClickHouseSource::new(rt.clone(), conn.as_str())
        .expect("Failed to create ClickHouse client");

    let range_query = get_partition_range_query(query, col, &ClickHouseDialect {})?;

    let response = rt.block_on(async {
        let mut cursor = clickhouse_source
            .client
            .query(range_query.as_str())
            .fetch_bytes("JSONCompact")
            .map_err(|e| anyhow!("ClickHouse error: {}", e))?;
        let bytes = cursor
            .collect()
            .await
            .map_err(|e| anyhow!("ClickHouse error: {}", e))?;
        Ok::<_, ClickHouseSourceError>(bytes)
    })?;

    #[derive(Debug, Deserialize)]
    struct MinMaxResponse {
        data: Vec<Vec<JsonValue>>,
    }

    let parsed: MinMaxResponse = serde_json::from_slice(&response)
        .map_err(|e| anyhow!("Failed to parse min max response: {}", e))?;

    let (min_v, max_v) = if let Some(row) = parsed.data.first() {
        let min_v = row.first().and_then(|v| v.as_i64()).unwrap_or(0);
        let max_v = row.get(1).and_then(|v| v.as_i64()).unwrap_or(0);

        (min_v, max_v)
    } else {
        (0, 0)
    };

    (min_v, max_v)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a `SourceConn` backed by SQLite, which does not require a live
    /// database connection to generate partition queries (the SQL is
    /// generated purely from the parsed dialect).
    #[cfg(feature = "src_sqlite")]
    fn sqlite_source_conn() -> SourceConn {
        SourceConn::new(
            SourceType::SQLite,
            Url::parse("sqlite://test.db").unwrap(),
            "binary".to_string(),
        )
    }

    #[cfg(any(feature = "src_sqlite", feature = "src_mssql_common"))]
    fn queries_as_strings(queries: &[CXQuery]) -> Vec<String> {
        queries.iter().map(|q| q.to_string()).collect()
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn partitions_evenly_divisible_range() {
        let part = PartitionQuery::new("SELECT * FROM test", "id", Some(0), Some(9), 2);
        let source_conn = sqlite_source_conn();
        let queries = partition(&part, &source_conn).unwrap();

        assert_eq!(queries.len(), 2);
        let strings = queries_as_strings(&queries);
        assert!(strings[0].contains("0 <=") && strings[0].contains("< 5"));
        assert!(strings[1].contains("5 <=") && strings[1].contains("< 10"));
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn partitions_range_not_evenly_divisible() {
        // Range [0, 10] has 11 values split across 3 partitions: sizes 3, 3, 3 with
        // remainder handled by the last partition absorbing everything up to max + 1.
        let part = PartitionQuery::new("SELECT * FROM test", "id", Some(0), Some(10), 3);
        let source_conn = sqlite_source_conn();
        let queries = partition(&part, &source_conn).unwrap();

        assert_eq!(queries.len(), 3);
        let strings = queries_as_strings(&queries);
        assert!(strings[0].contains("0 <=") && strings[0].contains("< 3"));
        assert!(strings[1].contains("3 <=") && strings[1].contains("< 6"));
        // Last partition always goes up to max + 1, regardless of even division.
        assert!(strings[2].contains("6 <=") && strings[2].contains("< 11"));
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn single_partition_covers_whole_range() {
        let part = PartitionQuery::new("SELECT * FROM test", "id", Some(5), Some(15), 1);
        let source_conn = sqlite_source_conn();
        let queries = partition(&part, &source_conn).unwrap();

        assert_eq!(queries.len(), 1);
        let strings = queries_as_strings(&queries);
        assert!(strings[0].contains("5 <=") && strings[0].contains("< 16"));
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn min_equals_max_single_row_range() {
        let part = PartitionQuery::new("SELECT * FROM test", "id", Some(7), Some(7), 1);
        let source_conn = sqlite_source_conn();
        let queries = partition(&part, &source_conn).unwrap();

        assert_eq!(queries.len(), 1);
        let strings = queries_as_strings(&queries);
        assert!(strings[0].contains("7 <=") && strings[0].contains("< 8"));
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn negative_range_partitions_correctly() {
        let part = PartitionQuery::new("SELECT * FROM test", "id", Some(-10), Some(-1), 2);
        let source_conn = sqlite_source_conn();
        let queries = partition(&part, &source_conn).unwrap();

        assert_eq!(queries.len(), 2);
        let strings = queries_as_strings(&queries);
        assert!(strings[0].contains("-10 <=") && strings[0].contains("< -5"));
        assert!(strings[1].contains("-5 <=") && strings[1].contains("< 0"));
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn partially_specified_range_returns_error() {
        let part = PartitionQuery::new("SELECT * FROM test", "id", Some(0), None, 2);
        let source_conn = sqlite_source_conn();
        let result = partition(&part, &source_conn);

        assert!(result.is_err());
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn zero_partitions_returns_error_on_division_by_zero() {
        let part = PartitionQuery::new("SELECT * FROM test", "id", Some(0), Some(9), 0);
        let source_conn = sqlite_source_conn();
        let result = partition(&part, &source_conn);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("partition count (num) must be greater than zero"));
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn inverted_range_returns_error() {
        let part = PartitionQuery::new("SELECT * FROM test", "id", Some(10), Some(0), 2);
        let source_conn = sqlite_source_conn();
        let result = partition(&part, &source_conn);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("partition range is invalid"),
            "unexpected error message: {}",
            err
        );
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn more_partitions_than_range_values_preserves_partition_count() {
        let part = PartitionQuery::new("SELECT * FROM test", "id", Some(0), Some(1), 4);
        let source_conn = sqlite_source_conn();
        let queries = partition(&part, &source_conn).unwrap();

        assert_eq!(queries.len(), 4);
        let strings = queries_as_strings(&queries);
        assert!(strings[0].contains("0 <=") && strings[0].contains("< 0"));
        assert!(strings[1].contains("0 <=") && strings[1].contains("< 0"));
        assert!(strings[2].contains("0 <=") && strings[2].contains("< 0"));
        assert!(strings[3].contains("0 <=") && strings[3].contains("< 2"));
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn large_range_does_not_overflow_with_small_num() {
        // Sanity check that reasonably large but safe ranges partition correctly
        // without overflow for a small number of partitions.
        let part = PartitionQuery::new(
            "SELECT * FROM test",
            "id",
            Some(0),
            Some(1_000_000_000_000),
            4,
        );
        let source_conn = sqlite_source_conn();
        let queries = partition(&part, &source_conn).unwrap();

        assert_eq!(queries.len(), 4);
        let strings = queries_as_strings(&queries);
        assert!(strings[0].contains("0 <="));
        assert!(strings[3].contains("< 1000000000001"));
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn many_small_partitions_produce_correct_count_and_bounds() {
        let part = PartitionQuery::new("SELECT * FROM test", "id", Some(1), Some(100), 10);
        let source_conn = sqlite_source_conn();
        let queries = partition(&part, &source_conn).unwrap();

        assert_eq!(queries.len(), 10);
        let strings = queries_as_strings(&queries);
        assert!(strings[0].contains("1 <=") && strings[0].contains("< 11"));
        assert!(strings[9].contains("91 <=") && strings[9].contains("< 101"));
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn partition_range_overflow() {
        // (max - min + 1) overflows i64 when min is i64::MIN and max is i64::MAX
        let part = PartitionQuery::new(
            "SELECT * FROM test",
            "id",
            Some(i64::MIN),
            Some(i64::MAX),
            2,
        );
        let source_conn = sqlite_source_conn();
        let res = partition(&part, &source_conn);
        assert!(res.is_err());
        let err = res.unwrap_err().to_string();
        assert!(
            err.contains("partition range overflow"),
            "unexpected error message: {}",
            err
        );
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn partition_upper_overflow_at_i64_max() {
        // max is i64::MAX; range_len is 6 (does not overflow),
        // but max + 1 for the partition upper bound overflows i64.
        let part = PartitionQuery::new(
            "SELECT * FROM test",
            "id",
            Some(i64::MAX - 5),
            Some(i64::MAX),
            1,
        );
        let source_conn = sqlite_source_conn();
        let res = partition(&part, &source_conn);
        assert!(res.is_err());
        let err = res.unwrap_err().to_string();
        assert!(
            err.contains("partition upper bound overflow"),
            "unexpected error message: {}",
            err
        );
    }

    #[cfg(feature = "src_sqlite")]
    #[test]
    fn partition_upper_overflow_multi_partition() {
        // Multi-partition where first partition succeeds but last partition overflows max + 1
        let part = PartitionQuery::new(
            "SELECT * FROM test",
            "id",
            Some(i64::MAX - 5),
            Some(i64::MAX),
            2,
        );
        let source_conn = sqlite_source_conn();
        let res = partition(&part, &source_conn);
        assert!(res.is_err());
        let err = res.unwrap_err().to_string();
        assert!(
            err.contains("partition upper bound overflow"),
            "unexpected error message: {}",
            err
        );
    }

    /// A source without partition support is an error, not a panic, both when
    /// the range has to be queried and when it is given.
    #[test]
    fn unsupported_source_is_an_error() {
        let conn = SourceConn::try_from("nosuchdb://127.0.0.1:1/db").unwrap();

        let err = get_col_range(&conn, "SELECT * FROM t", "id").unwrap_err();
        assert_eq!(err.to_string(), "Source Unknown not supported.");

        let part = PartitionQuery::new("SELECT * FROM t", "id", Some(0), Some(9), 2);
        let err = partition(&part, &conn).unwrap_err();
        assert_eq!(err.to_string(), "Source Unknown not supported.");
    }

    /// A GUID partition_range on SQL Server splits in SQL Server's GUID order without
    /// connecting: the bounds are GUID literals, and the last partition includes `max`.
    #[cfg(feature = "src_mssql_common")]
    #[test]
    fn guid_range_on_mssql_generates_guid_bounds() {
        let conn = SourceConn::try_from("mssql://sa:pw@127.0.0.1:1/db").unwrap();
        // Keys 0x..00 to 0x..04 of the last group, the most significant in SQL Server.
        let part = PartitionQuery::new("SELECT * FROM t", "g", None, None, 2).with_guid_range(
            "00000000-0000-0000-0000-000000000000",
            "{00000000-0000-0000-0000-040000000000}",
        );
        let queries = queries_as_strings(&partition(&part, &conn).unwrap());
        assert_eq!(
            queries,
            vec![
                "SELECT * FROM (SELECT * FROM t) AS CXTMPTAB_PART WHERE \
                 '00000000-0000-0000-0000-000000000000' <= CXTMPTAB_PART.g AND \
                 CXTMPTAB_PART.g < '00000000-0000-0000-0000-020000000000'",
                "SELECT * FROM (SELECT * FROM t) AS CXTMPTAB_PART WHERE \
                 '00000000-0000-0000-0000-020000000000' <= CXTMPTAB_PART.g AND \
                 CXTMPTAB_PART.g <= '00000000-0000-0000-0000-040000000000'",
            ]
        );

        let inverted = PartitionQuery::new("SELECT * FROM t", "g", None, None, 2).with_guid_range(
            "00000000-0000-0000-0000-000000000001",
            "ff000000-0000-0000-0000-000000000000",
        );
        let err = partition(&inverted, &conn).unwrap_err().to_string();
        assert!(err.contains("sorts before min"), "{err}");
    }

    /// Other sources keep integer ranges only.
    #[cfg(feature = "src_sqlite")]
    #[test]
    fn guid_range_elsewhere_is_an_error() {
        let part = PartitionQuery::new("SELECT * FROM t", "g", None, None, 2).with_guid_range(
            "00000000-0000-0000-0000-000000000000",
            "00000000-0000-0000-0000-000000000001",
        );
        let err = partition(&part, &sqlite_source_conn())
            .unwrap_err()
            .to_string();
        assert!(err.contains("only supported on SQL Server"), "{err}");
    }
}
