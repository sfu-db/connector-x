#[cfg(any(
    feature = "src_postgres",
    feature = "src_mysql",
    feature = "src_sqlite",
    feature = "src_mssql_common",
    feature = "src_oracle",
    feature = "src_bigquery",
    feature = "src_clickhouse",
    feature = "src_tdengine",
    feature = "src_odbc",
))]
use crate::arrow_batch_iter::ArrowBatchIter;
#[cfg(feature = "src_mysql")]
use crate::sources::mysql::{BinaryProtocol as MySQLBinaryProtocol, TextProtocol};
#[cfg(feature = "src_postgres")]
use crate::sources::postgres::{
    rewrite_tls_args, BinaryProtocol as PgBinaryProtocol, CSVProtocol, CursorProtocol,
    SimpleProtocol,
};
use crate::{arrow_batch_iter::RecordBatchIterator, prelude::*, sql::CXQuery};
use fehler::{throw, throws};
use log::debug;
#[cfg(feature = "src_postgres")]
use postgres::NoTls;
#[cfg(feature = "src_postgres")]
use postgres_openssl::MakeTlsConnector;
#[allow(unused_imports)]
use std::sync::Arc;

/// Run `queries` against `source_conn` and collect the result in an [`ArrowDestination`].
#[throws(ConnectorXOutError)]
pub fn get_arrow(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    pre_execution_queries: Option<&[String]>,
) -> ArrowDestination {
    get_arrow_with_options(
        source_conn,
        origin_query,
        queries,
        pre_execution_queries,
        &SourceOptions::default(),
    )?
}

/// Like [`get_arrow`], applying backend-specific `options` (for example
/// [`SourceOptions::MsSql`]) to every connection the read opens.
// Same error type as `get_arrow`; shrinking `ConnectorXOutError` is out of scope.
#[allow(clippy::result_large_err)]
#[allow(unreachable_code, unreachable_patterns, unused_variables, unused_mut)]
#[throws(ConnectorXOutError)]
pub fn get_arrow_with_options(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    pre_execution_queries: Option<&[String]>,
    options: &SourceOptions,
) -> ArrowDestination {
    source_conn.check_options(options)?;
    let mut destination = ArrowDestination::new();
    let protocol = source_conn.proto.as_str();
    debug!("Protocol: {}", protocol);

    match source_conn.ty {
        #[cfg(feature = "src_odbc")]
        SourceType::Odbc => {
            let source = OdbcSource::from_url(&source_conn.conn)?;
            let mut dispatcher = Dispatcher::<_, _, OdbcArrowTransport>::new(
                source,
                &mut destination,
                queries,
                origin_query,
            );
            dispatcher.set_pre_execution_queries(pre_execution_queries);
            dispatcher.run()?;
        }
        #[cfg(feature = "src_postgres")]
        SourceType::Postgres => {
            let (config, tls) = rewrite_tls_args(&source_conn.conn)?;
            match (protocol, tls) {
                ("csv", Some(tls_conn)) => {
                    let source = PostgresSource::<CSVProtocol, MakeTlsConnector>::new(
                        config,
                        tls_conn,
                        queries.len(),
                    )?;
                    let mut dispatcher = Dispatcher::<
                        _,
                        _,
                        PostgresArrowTransport<CSVProtocol, MakeTlsConnector>,
                    >::new(
                        source, &mut destination, queries, origin_query
                    );
                    dispatcher.set_pre_execution_queries(pre_execution_queries);
                    dispatcher.run()?;
                }
                ("csv", None) => {
                    let source =
                        PostgresSource::<CSVProtocol, NoTls>::new(config, NoTls, queries.len())?;
                    let mut dispatcher = Dispatcher::<
                        _,
                        _,
                        PostgresArrowTransport<CSVProtocol, NoTls>,
                    >::new(
                        source, &mut destination, queries, origin_query
                    );
                    dispatcher.set_pre_execution_queries(pre_execution_queries);
                    dispatcher.run()?;
                }
                ("binary", Some(tls_conn)) => {
                    let source = PostgresSource::<PgBinaryProtocol, MakeTlsConnector>::new(
                        config,
                        tls_conn,
                        queries.len(),
                    )?;
                    let mut dispatcher = Dispatcher::<
                        _,
                        _,
                        PostgresArrowTransport<PgBinaryProtocol, MakeTlsConnector>,
                    >::new(
                        source, &mut destination, queries, origin_query
                    );
                    dispatcher.set_pre_execution_queries(pre_execution_queries);
                    dispatcher.run()?;
                }
                ("binary", None) => {
                    let source = PostgresSource::<PgBinaryProtocol, NoTls>::new(
                        config,
                        NoTls,
                        queries.len(),
                    )?;
                    let mut dispatcher = Dispatcher::<
                        _,
                        _,
                        PostgresArrowTransport<PgBinaryProtocol, NoTls>,
                    >::new(
                        source, &mut destination, queries, origin_query
                    );
                    dispatcher.set_pre_execution_queries(pre_execution_queries);
                    dispatcher.run()?;
                }
                ("cursor", Some(tls_conn)) => {
                    let source = PostgresSource::<CursorProtocol, MakeTlsConnector>::new(
                        config,
                        tls_conn,
                        queries.len(),
                    )?;
                    let mut dispatcher = Dispatcher::<
                        _,
                        _,
                        PostgresArrowTransport<CursorProtocol, MakeTlsConnector>,
                    >::new(
                        source, &mut destination, queries, origin_query
                    );
                    dispatcher.set_pre_execution_queries(pre_execution_queries);
                    dispatcher.run()?;
                }
                ("cursor", None) => {
                    let source =
                        PostgresSource::<CursorProtocol, NoTls>::new(config, NoTls, queries.len())?;
                    let mut dispatcher = Dispatcher::<
                        _,
                        _,
                        PostgresArrowTransport<CursorProtocol, NoTls>,
                    >::new(
                        source, &mut destination, queries, origin_query
                    );
                    dispatcher.set_pre_execution_queries(pre_execution_queries);
                    dispatcher.run()?;
                }
                ("simple", Some(tls_conn)) => {
                    let sb = PostgresSource::<SimpleProtocol, MakeTlsConnector>::new(
                        config,
                        tls_conn,
                        queries.len(),
                    )?;
                    let mut dispatcher = Dispatcher::<
                        _,
                        _,
                        PostgresArrowTransport<SimpleProtocol, MakeTlsConnector>,
                    >::new(
                        sb, &mut destination, queries, origin_query
                    );
                    debug!("Running dispatcher");
                    dispatcher.set_pre_execution_queries(pre_execution_queries);
                    dispatcher.run()?;
                }
                ("simple", None) => {
                    let sb =
                        PostgresSource::<SimpleProtocol, NoTls>::new(config, NoTls, queries.len())?;
                    let mut dispatcher = Dispatcher::<
                        _,
                        _,
                        PostgresArrowTransport<SimpleProtocol, NoTls>,
                    >::new(
                        sb, &mut destination, queries, origin_query
                    );
                    debug!("Running dispatcher");
                    dispatcher.set_pre_execution_queries(pre_execution_queries);
                    dispatcher.run()?;
                }
                _ => throw!(ConnectorXOutError::protocol_not_supported(
                    protocol,
                    SourceType::Postgres,
                    &["binary", "csv", "cursor", "simple"]
                )),
            }
        }
        #[cfg(feature = "src_mysql")]
        SourceType::MySQL => match protocol {
            "binary" => {
                let source =
                    MySQLSource::<MySQLBinaryProtocol>::new(&source_conn.conn[..], queries.len())?;
                let mut dispatcher =
                    Dispatcher::<_, _, MySQLArrowTransport<MySQLBinaryProtocol>>::new(
                        source,
                        &mut destination,
                        queries,
                        origin_query,
                    );
                dispatcher.set_pre_execution_queries(pre_execution_queries);
                dispatcher.run()?;
            }
            "text" => {
                let source =
                    MySQLSource::<TextProtocol>::new(&source_conn.conn[..], queries.len())?;
                let mut dispatcher = Dispatcher::<_, _, MySQLArrowTransport<TextProtocol>>::new(
                    source,
                    &mut destination,
                    queries,
                    origin_query,
                );
                dispatcher.set_pre_execution_queries(pre_execution_queries);
                dispatcher.run()?;
            }
            _ => throw!(ConnectorXOutError::protocol_not_supported(
                protocol,
                SourceType::MySQL,
                &["binary", "text"]
            )),
        },
        #[cfg(feature = "src_sqlite")]
        SourceType::SQLite => {
            // remove the first "sqlite://" manually since url.path is not correct for windows
            let path = &source_conn.conn.as_str()[9..];
            let source = SQLiteSource::new(path, queries.len())?;
            let dispatcher = Dispatcher::<_, _, SQLiteArrowTransport>::new(
                source,
                &mut destination,
                queries,
                origin_query,
            );
            dispatcher.run()?;
        }
        #[cfg(feature = "src_mssql_common")]
        SourceType::MsSQL => {
            let rt = Arc::new(tokio::runtime::Runtime::new().expect("Failed to create runtime"));
            let source = MsSQLSource::new_with_options(
                rt,
                &source_conn.conn[..],
                queries.len(),
                &options.mssql_or_default(),
            )?;
            let mut dispatcher = Dispatcher::<_, _, MsSQLArrowTransport>::new(
                source,
                &mut destination,
                queries,
                origin_query,
            );
            dispatcher.set_pre_execution_queries(pre_execution_queries);
            dispatcher.run()?;
        }
        #[cfg(feature = "src_oracle")]
        SourceType::Oracle => {
            let source = OracleSource::new(&source_conn.conn[..], queries.len())?;
            let mut dispatcher = Dispatcher::<_, _, OracleArrowTransport>::new(
                source,
                &mut destination,
                queries,
                origin_query,
            );
            dispatcher.set_pre_execution_queries(pre_execution_queries);
            dispatcher.run()?;
        }
        #[cfg(feature = "src_bigquery")]
        SourceType::BigQuery => {
            let rt = Arc::new(tokio::runtime::Runtime::new().expect("Failed to create runtime"));
            let source = BigQuerySource::new(rt, &source_conn.conn[..])?;
            let dispatcher = Dispatcher::<_, _, BigQueryArrowTransport>::new(
                source,
                &mut destination,
                queries,
                origin_query,
            );
            dispatcher.run()?;
        }
        #[cfg(feature = "src_trino")]
        SourceType::Trino => {
            let rt = Arc::new(tokio::runtime::Runtime::new().expect("Failed to create runtime"));
            let source = TrinoSource::new(rt, &source_conn.conn[..])?;
            let dispatcher = Dispatcher::<_, _, TrinoArrowTransport>::new(
                source,
                &mut destination,
                queries,
                origin_query,
            );
            dispatcher.run()?;
        }
        #[cfg(feature = "src_clickhouse")]
        SourceType::ClickHouse => {
            let rt = Arc::new(tokio::runtime::Runtime::new().expect("Failed to create runtime"));
            let source = ClickHouseSource::new(rt, &source_conn.conn[..])?;
            let dispatcher = Dispatcher::<_, _, ClickHouseArrowTransport>::new(
                source,
                &mut destination,
                queries,
                origin_query,
            );
            dispatcher.run()?;
        }
        #[cfg(feature = "src_tdengine")]
        SourceType::TDengine => {
            let source = TDengineSource::new(&source_conn.conn[..])?;
            let dispatcher = Dispatcher::<_, _, TDengineArrowTransport>::new(
                source,
                &mut destination,
                queries,
                origin_query,
            );
            dispatcher.run()?;
        }
        _ => throw!(ConnectorXOutError::SourceNotSupport(format!(
            "{:?}",
            source_conn.ty
        ))),
    }

    destination
}

/// Run `queries` against `source_conn` and return an iterator yielding record batches of at most `batch_size` rows.
#[throws(ConnectorXOutError)]
pub fn new_record_batch_iter(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
    pre_execution_queries: Option<&[String]>,
) -> Box<dyn RecordBatchIterator> {
    new_record_batch_iter_with_options(
        source_conn,
        origin_query,
        queries,
        batch_size,
        pre_execution_queries,
        &SourceOptions::default(),
    )?
}

/// Like [`new_record_batch_iter`], applying backend-specific `options` to
/// every connection the stream opens.
// With no source feature enabled, only the `_` arm is compiled: the arguments go unused and the
// match always throws.
#[cfg_attr(
    not(any(
        feature = "src_postgres",
        feature = "src_mysql",
        feature = "src_sqlite",
        feature = "src_mssql_common",
        feature = "src_oracle",
        feature = "src_bigquery",
        feature = "src_clickhouse",
        feature = "src_tdengine",
        feature = "src_odbc",
    )),
    allow(unused_variables, unreachable_code)
)]
#[throws(ConnectorXOutError)]
pub fn new_record_batch_iter_with_options(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
    // Only the Postgres, MySQL, Oracle, MsSQL and ODBC record batch iterators run pre-execution queries.
    #[cfg_attr(
        not(any(
            feature = "src_postgres",
            feature = "src_mysql",
            feature = "src_oracle",
            feature = "src_mssql_common",
            feature = "src_odbc"
        )),
        allow(unused_variables)
    )]
    pre_execution_queries: Option<&[String]>,
    options: &SourceOptions,
) -> Box<dyn RecordBatchIterator> {
    source_conn.check_options(options)?;
    debug!("Protocol: {}", source_conn.proto);

    match source_conn.ty {
        #[cfg(feature = "src_odbc")]
        SourceType::Odbc => odbc_record_batch_iter(
            source_conn,
            origin_query,
            queries,
            batch_size,
            pre_execution_queries,
        )?,
        #[cfg(feature = "src_postgres")]
        SourceType::Postgres => postgres_record_batch_iter(
            source_conn,
            origin_query,
            queries,
            batch_size,
            pre_execution_queries,
        )?,
        #[cfg(feature = "src_mysql")]
        SourceType::MySQL => mysql_record_batch_iter(
            source_conn,
            origin_query,
            queries,
            batch_size,
            pre_execution_queries,
        )?,
        #[cfg(feature = "src_sqlite")]
        SourceType::SQLite => {
            sqlite_record_batch_iter(source_conn, origin_query, queries, batch_size)?
        }
        #[cfg(feature = "src_mssql_common")]
        SourceType::MsSQL => mssql_record_batch_iter(
            source_conn,
            origin_query,
            queries,
            batch_size,
            options,
            pre_execution_queries,
        )?,
        #[cfg(feature = "src_oracle")]
        SourceType::Oracle => oracle_record_batch_iter(
            source_conn,
            origin_query,
            queries,
            batch_size,
            pre_execution_queries,
        )?,
        #[cfg(feature = "src_bigquery")]
        SourceType::BigQuery => {
            bigquery_record_batch_iter(source_conn, origin_query, queries, batch_size)?
        }
        #[cfg(feature = "src_clickhouse")]
        SourceType::ClickHouse => {
            clickhouse_record_batch_iter(source_conn, origin_query, queries, batch_size)?
        }
        #[cfg(feature = "src_tdengine")]
        SourceType::TDengine => {
            tdengine_record_batch_iter(source_conn, origin_query, queries, batch_size)?
        }
        _ => throw!(ConnectorXOutError::SourceNotSupport(format!(
            "{:?}",
            source_conn.ty
        ))),
    }
}

/// [`new_record_batch_iter`] for Postgres, dispatched on protocol and TLS.
#[cfg(feature = "src_postgres")]
#[throws(ConnectorXOutError)]
fn postgres_record_batch_iter(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
    pre_execution_queries: Option<&[String]>,
) -> Box<dyn RecordBatchIterator> {
    let destination = ArrowStreamDestination::new_with_batch_size(batch_size);
    let protocol = source_conn.proto.as_str();
    let (config, tls) = rewrite_tls_args(&source_conn.conn)?;
    match (protocol, tls) {
        ("csv", Some(tls_conn)) => {
            let mut source = PostgresSource::<CSVProtocol, MakeTlsConnector>::new(
                config,
                tls_conn,
                queries.len(),
            )?;

            source.set_pre_execution_queries(pre_execution_queries);

            let batch_iter = ArrowBatchIter::<
                _,
                PostgresArrowStreamTransport<CSVProtocol, MakeTlsConnector>,
            >::new(source, destination, origin_query, queries)?;
            let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
            iter
        }
        ("csv", None) => {
            let mut source =
                PostgresSource::<CSVProtocol, NoTls>::new(config, NoTls, queries.len())?;

            source.set_pre_execution_queries(pre_execution_queries);

            let batch_iter =
                ArrowBatchIter::<_, PostgresArrowStreamTransport<CSVProtocol, NoTls>>::new(
                    source,
                    destination,
                    origin_query,
                    queries,
                )?;
            let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
            iter
        }
        ("binary", Some(tls_conn)) => {
            let mut source = PostgresSource::<PgBinaryProtocol, MakeTlsConnector>::new(
                config,
                tls_conn,
                queries.len(),
            )?;

            source.set_pre_execution_queries(pre_execution_queries);

            let batch_iter = ArrowBatchIter::<
                _,
                PostgresArrowStreamTransport<PgBinaryProtocol, MakeTlsConnector>,
            >::new(source, destination, origin_query, queries)?;
            let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
            iter
        }
        ("binary", None) => {
            let mut source =
                PostgresSource::<PgBinaryProtocol, NoTls>::new(config, NoTls, queries.len())?;

            source.set_pre_execution_queries(pre_execution_queries);

            let batch_iter = ArrowBatchIter::<
                _,
                PostgresArrowStreamTransport<PgBinaryProtocol, NoTls>,
            >::new(source, destination, origin_query, queries)?;
            let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
            iter
        }
        ("cursor", Some(tls_conn)) => {
            let mut source = PostgresSource::<CursorProtocol, MakeTlsConnector>::new(
                config,
                tls_conn,
                queries.len(),
            )?;

            source.set_pre_execution_queries(pre_execution_queries);

            let batch_iter = ArrowBatchIter::<
                _,
                PostgresArrowStreamTransport<CursorProtocol, MakeTlsConnector>,
            >::new(source, destination, origin_query, queries)?;
            let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
            iter
        }
        ("cursor", None) => {
            let mut source =
                PostgresSource::<CursorProtocol, NoTls>::new(config, NoTls, queries.len())?;

            source.set_pre_execution_queries(pre_execution_queries);

            let batch_iter = ArrowBatchIter::<
                _,
                PostgresArrowStreamTransport<CursorProtocol, NoTls>,
            >::new(source, destination, origin_query, queries)?;
            let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
            iter
        }
        _ => throw!(ConnectorXOutError::protocol_not_supported(
            protocol,
            SourceType::Postgres,
            &["binary", "csv", "cursor"]
        )),
    }
}

/// [`new_record_batch_iter`] for MySQL, dispatched on protocol.
#[cfg(feature = "src_mysql")]
#[throws(ConnectorXOutError)]
fn mysql_record_batch_iter(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
    pre_execution_queries: Option<&[String]>,
) -> Box<dyn RecordBatchIterator> {
    let destination = ArrowStreamDestination::new_with_batch_size(batch_size);
    let protocol = source_conn.proto.as_str();
    match protocol {
        "binary" => {
            let mut source =
                MySQLSource::<MySQLBinaryProtocol>::new(&source_conn.conn[..], queries.len())?;

            source.set_pre_execution_queries(pre_execution_queries);

            let batch_iter =
                ArrowBatchIter::<_, MySQLArrowStreamTransport<MySQLBinaryProtocol>>::new(
                    source,
                    destination,
                    origin_query,
                    queries,
                )?;
            let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
            iter
        }
        "text" => {
            let mut source =
                MySQLSource::<TextProtocol>::new(&source_conn.conn[..], queries.len())?;

            source.set_pre_execution_queries(pre_execution_queries);

            let batch_iter = ArrowBatchIter::<_, MySQLArrowStreamTransport<TextProtocol>>::new(
                source,
                destination,
                origin_query,
                queries,
            )?;
            let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
            iter
        }
        _ => throw!(ConnectorXOutError::protocol_not_supported(
            protocol,
            SourceType::MySQL,
            &["binary", "text"]
        )),
    }
}

/// [`new_record_batch_iter`] for SQLite.
#[cfg(feature = "src_sqlite")]
#[throws(ConnectorXOutError)]
fn sqlite_record_batch_iter(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
) -> Box<dyn RecordBatchIterator> {
    let destination = ArrowStreamDestination::new_with_batch_size(batch_size);
    // remove the first "sqlite://" manually since url.path is not correct for windows
    let path = &source_conn.conn.as_str()[9..];
    let source = SQLiteSource::new(path, queries.len())?;
    let batch_iter = ArrowBatchIter::<_, SQLiteArrowStreamTransport>::new(
        source,
        destination,
        origin_query,
        queries,
    )?;
    let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
    iter
}

/// [`new_record_batch_iter`] for SQL Server.
#[cfg(feature = "src_mssql_common")]
#[throws(ConnectorXOutError)]
fn mssql_record_batch_iter(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
    options: &SourceOptions,
    pre_execution_queries: Option<&[String]>,
) -> Box<dyn RecordBatchIterator> {
    let destination = ArrowStreamDestination::new_with_batch_size(batch_size);
    let rt = Arc::new(tokio::runtime::Runtime::new().expect("Failed to create runtime"));
    let mut source = MsSQLSource::new_with_options(
        rt,
        &source_conn.conn[..],
        queries.len(),
        &options.mssql_or_default(),
    )?;
    source.set_pre_execution_queries(pre_execution_queries);
    let batch_iter = ArrowBatchIter::<_, MsSQLArrowStreamTransport>::new(
        source,
        destination,
        origin_query,
        queries,
    )?;
    let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
    iter
}

/// Close the connection gate before dropping the batch receiver. A producer can be
/// blocked sending its final batch even after it has read its cursor to completion.
#[cfg(feature = "src_odbc")]
struct OdbcStream {
    inner: ArrowBatchIter<OdbcSource, OdbcArrowStreamTransport>,
    limit: Arc<crate::sources::odbc::OdbcLimit>,
}

#[cfg(feature = "src_odbc")]
impl Drop for OdbcStream {
    fn drop(&mut self) {
        self.limit.cancel("ODBC stream closed");
    }
}

#[cfg(feature = "src_odbc")]
impl RecordBatchIterator for OdbcStream {
    fn get_schema(&self) -> (arrow::record_batch::RecordBatch, &[String]) {
        self.inner.get_schema()
    }

    fn prepare(&mut self) {
        self.inner.prepare();
    }

    fn next_batch(&mut self) -> Option<crate::errors::OutResult<arrow::record_batch::RecordBatch>> {
        self.inner.next()
    }
}

/// [`new_record_batch_iter`] for ODBC.
#[cfg(feature = "src_odbc")]
#[throws(ConnectorXOutError)]
fn odbc_record_batch_iter(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
    pre_execution_queries: Option<&[String]>,
) -> Box<dyn RecordBatchIterator> {
    let mut source = OdbcSource::from_url(&source_conn.conn)?;
    source.set_pre_execution_queries(pre_execution_queries);
    let mut destination = ArrowStreamDestination::new_with_batch_size(batch_size);
    let limit = source.stream_limit();
    if let Some(limit) = &limit {
        destination = destination.with_max_buffered_batches(limit.max.min(queries.len()));
    }
    let batch_iter = ArrowBatchIter::<_, OdbcArrowStreamTransport>::new(
        source,
        destination,
        origin_query,
        queries,
    )?;
    let iter: Box<dyn RecordBatchIterator> = match limit {
        Some(limit) => Box::new(OdbcStream {
            inner: batch_iter,
            limit,
        }),
        None => Box::new(batch_iter),
    };
    iter
}

/// [`new_record_batch_iter`] for Oracle.
#[cfg(feature = "src_oracle")]
#[throws(ConnectorXOutError)]
fn oracle_record_batch_iter(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
    pre_execution_queries: Option<&[String]>,
) -> Box<dyn RecordBatchIterator> {
    let destination = ArrowStreamDestination::new_with_batch_size(batch_size);
    let mut source = OracleSource::new(&source_conn.conn[..], queries.len())?;
    source.set_pre_execution_queries(pre_execution_queries);
    let batch_iter = ArrowBatchIter::<_, OracleArrowStreamTransport>::new(
        source,
        destination,
        origin_query,
        queries,
    )?;
    let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
    iter
}

/// [`new_record_batch_iter`] for BigQuery.
#[cfg(feature = "src_bigquery")]
#[throws(ConnectorXOutError)]
fn bigquery_record_batch_iter(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
) -> Box<dyn RecordBatchIterator> {
    let destination = ArrowStreamDestination::new_with_batch_size(batch_size);
    let rt = Arc::new(tokio::runtime::Runtime::new().expect("Failed to create runtime"));
    let source = BigQuerySource::new(rt, &source_conn.conn[..])?;
    let batch_iter = ArrowBatchIter::<_, BigQueryArrowStreamTransport>::new(
        source,
        destination,
        origin_query,
        queries,
    )?;
    let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
    iter
}

/// [`new_record_batch_iter`] for ClickHouse.
#[cfg(feature = "src_clickhouse")]
#[throws(ConnectorXOutError)]
fn clickhouse_record_batch_iter(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
) -> Box<dyn RecordBatchIterator> {
    let destination = ArrowStreamDestination::new_with_batch_size(batch_size);
    let rt = Arc::new(tokio::runtime::Runtime::new().expect("Failed to create runtime"));
    let source = ClickHouseSource::new(rt, &source_conn.conn[..])?;
    let batch_iter = ArrowBatchIter::<_, ClickHouseArrowStreamTransport>::new(
        source,
        destination,
        origin_query,
        queries,
    )?;
    let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
    iter
}

/// [`new_record_batch_iter`] for TDengine.
#[cfg(feature = "src_tdengine")]
#[throws(ConnectorXOutError)]
fn tdengine_record_batch_iter(
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    batch_size: usize,
) -> Box<dyn RecordBatchIterator> {
    let destination = ArrowStreamDestination::new_with_batch_size(batch_size);
    let source = TDengineSource::new(&source_conn.conn[..])?;
    let batch_iter = ArrowBatchIter::<_, TDengineArrowStreamTransport>::new(
        source,
        destination,
        origin_query,
        queries,
    )?;
    let iter: Box<dyn RecordBatchIterator> = Box::new(batch_iter);
    iter
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_router::SourceConn;

    /// Fails with the error for an unsupported `protocol`, before any
    /// connection is attempted (nothing listens on port 1).
    fn assert_protocol_rejected(url: &str, protocol: &str, db: &str, supported: &str) {
        let mut conn = SourceConn::try_from(url).unwrap();
        conn.set_protocol(protocol);
        let queries = [CXQuery::naked("SELECT 1")];
        let expected = format!(
            "Protocol \"{protocol}\" is not supported for {db}; supported protocols: {supported}."
        );

        let err = get_arrow(&conn, None, &queries, None).err().unwrap();
        assert!(matches!(
            err,
            ConnectorXOutError::ProtocolNotSupported { .. }
        ));
        assert_eq!(err.to_string(), expected);

        let err = new_record_batch_iter(&conn, None, &queries, 1024, None)
            .err()
            .unwrap();
        assert!(matches!(
            err,
            ConnectorXOutError::ProtocolNotSupported { .. }
        ));
        // The record batch iterator has no `simple` protocol for Postgres.
        assert!(err
            .to_string()
            .starts_with(&format!("Protocol \"{protocol}\"")));
    }

    #[cfg(feature = "src_odbc")]
    #[test]
    fn unsupported_odbc_protocol_is_an_error() {
        assert_protocol_rejected("odbc:///?dsn=fixture", "csv", "Odbc", "binary");
    }

    #[cfg(feature = "src_postgres")]
    #[test]
    fn unsupported_postgres_protocol_is_an_error() {
        assert_protocol_rejected(
            "postgresql://u:p@127.0.0.1:1/db",
            "text",
            "Postgres",
            "binary, csv, cursor, simple",
        );
    }

    #[cfg(feature = "src_mysql")]
    #[test]
    fn unsupported_mysql_protocol_is_an_error() {
        assert_protocol_rejected(
            "mysql://u:p@127.0.0.1:1/db",
            "cursor",
            "MySQL",
            "binary, text",
        );
    }

    #[test]
    fn unsupported_source_is_an_error() {
        let conn = SourceConn::try_from("nosuchdb://127.0.0.1:1/db").unwrap();
        let queries = [CXQuery::naked("SELECT 1")];
        let err = get_arrow(&conn, None, &queries, None).err().unwrap();
        assert_eq!(err.to_string(), "Source Unknown not supported.");
        let err = new_record_batch_iter(&conn, None, &queries, 1024, None)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Source Unknown not supported.");
    }
}
