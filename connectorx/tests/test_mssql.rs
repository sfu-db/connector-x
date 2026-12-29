use arrow::{
    array::{BooleanArray, Float64Array, Int64Array, StringArray},
    record_batch::RecordBatch,
};
use connectorx::{
    destinations::arrow::ArrowDestination,
    partition::{get_col_range, partition, PartitionQuery},
    prelude::*,
    source_router::SourceConn,
    sources::mssql::MsSQLSource,
    sql::CXQuery,
    transports::MsSQLArrowTransport,
};
use std::convert::TryFrom;
use std::sync::Arc;
use tokio::runtime::Runtime;

mod test_db;

#[cfg(feature = "src_mssql_tds")]
#[test]
fn test_mssql_tds_session_identity() {
    let default_library_name =
        mssql_tds::connection::client_context::ClientContext::with_data_source(
            "tcp:localhost,1433",
        )
        .library_name;
    let rt = Arc::new(Runtime::new().unwrap());
    let mut url = url::Url::parse(&test_db::mssql_url()).unwrap();
    let params: Vec<_> = url
        .query_pairs()
        .into_owned()
        .filter(|(key, _)| key != "appname")
        .collect();
    url.set_query(None);
    url.query_pairs_mut().extend_pairs(params);

    for appname in [None, Some("ConnectorX identity override")] {
        let mut conn = url.clone();
        if let Some(appname) = appname {
            conn.query_pairs_mut().append_pair("appname", appname);
        }
        let mut source = MsSQLSource::new(rt.clone(), conn.as_str(), 1).unwrap();
        source.set_queries(&[CXQuery::naked(
            "SELECT CAST(client_interface_name AS varchar(128)) AS driver_name, \
             CAST(program_name AS varchar(128)) AS application_name \
             FROM sys.dm_exec_sessions WHERE session_id = @@SPID",
        )]);
        source.fetch_metadata().unwrap();
        let mut partitions = source.partition().unwrap();
        let mut parser = partitions[0].parser().unwrap();
        assert_eq!(parser.fetch_next().unwrap(), (1, true));
        assert_eq!(
            parser.parse::<Option<&str>>().unwrap(),
            Some(default_library_name.as_str())
        );
        assert_eq!(
            parser.parse::<Option<&str>>().unwrap(),
            Some(appname.unwrap_or("ConnectorX"))
        );
    }
}

#[cfg(feature = "src_mssql_tds")]
mod tds_pool_tests {
    use super::*;
    use connectorx::constants::DB_BUFFER_SIZE;
    use connectorx::sources::mssql::MsSQLSourcePartition;
    use std::sync::{mpsc, Barrier};
    use std::time::Duration;
    use url::Url;

    fn connection_url(label: &str) -> (String, String) {
        let appname = format!("cx_pool_{}_{}", std::process::id(), label);
        let mut url = Url::parse(&test_db::mssql_url()).unwrap();
        url.query_pairs_mut().append_pair("appname", &appname);
        (url.to_string(), appname)
    }

    fn read_ids(partition: &mut MsSQLSourcePartition) -> Vec<i32> {
        let mut parser = partition.parser().unwrap();
        let mut ids = Vec::new();
        loop {
            let (rows, finished) = parser.fetch_next().unwrap();
            for _ in 0..rows {
                ids.push(parser.parse::<i32>().unwrap());
            }
            if finished {
                return ids;
            }
        }
    }

    fn sessions(appname: &str) -> Vec<i32> {
        let mut source =
            MsSQLSource::new(Arc::new(Runtime::new().unwrap()), &test_db::mssql_url(), 1).unwrap();
        source.set_queries(&[CXQuery::naked(format!(
            "SELECT CAST(session_id AS int) FROM sys.dm_exec_sessions \
             WHERE program_name = '{appname}' ORDER BY session_id"
        ))]);
        source.fetch_metadata().unwrap();
        read_ids(&mut source.partition().unwrap()[0])
    }

    #[test]
    fn reuses_connections_after_probes_partial_reads_and_errors() {
        let (url, appname) = connection_url("reuse");
        let mut source = MsSQLSource::new(Arc::new(Runtime::new().unwrap()), &url, 1).unwrap();
        let many_rows = "SELECT TOP (100) CAST(@@SPID AS int) AS spid FROM sys.all_objects";
        let queries = [
            CXQuery::naked(many_rows),
            CXQuery::naked("SELECT CAST(@@SPID AS int) AS spid; SELECT 123 AS extra_result"),
            CXQuery::naked("SELECT missing_column FROM sys.all_objects"),
            CXQuery::naked("SELECT CAST(@@SPID AS int) AS spid"),
        ];
        source.set_queries(&queries);
        source.fetch_metadata().unwrap();
        let ids = sessions(&appname);
        assert_eq!(ids.len(), 1);

        source.set_queries(&[queries[2].clone()]);
        assert!(source.fetch_metadata().is_err());
        source.set_queries(&queries);
        source.fetch_metadata().unwrap();
        source.set_origin_query(Some(many_rows.to_string()));
        assert_eq!(source.result_rows().unwrap(), Some(100));
        assert_eq!(sessions(&appname), ids);

        // Constructing more partitions than leases must not block.
        let mut partitions = source.partition().unwrap();
        partitions[0].result_rows().unwrap();
        assert_eq!(partitions[0].nrows(), 100);
        assert_eq!(sessions(&appname), ids);
        {
            let mut parser = partitions[0].parser().unwrap();
            assert_eq!(parser.fetch_next().unwrap(), (DB_BUFFER_SIZE, false));
            assert_eq!(parser.parse::<i32>().unwrap(), ids[0]);
            // Drop with both buffered and unread wire rows remaining.
        }
        drop(partitions[1].parser().unwrap()); // Unread, multiple result sets.
        assert!(partitions[2].parser().is_err());
        assert_eq!(read_ids(&mut partitions[3]), ids);
        assert_eq!(sessions(&appname), ids);
    }

    #[test]
    fn bounds_concurrent_leases_and_unblocks_waiting_partitions() {
        for nconn in [1, 2] {
            let (url, appname) = connection_url(&format!("bound_{nconn}"));
            let mut source =
                MsSQLSource::new(Arc::new(Runtime::new().unwrap()), &url, nconn).unwrap();
            let query = CXQuery::naked("SELECT CAST(@@SPID AS int) AS spid");
            source.set_queries(&vec![query; nconn + 1]);
            source.fetch_metadata().unwrap();
            let mut partitions = source.partition().unwrap();
            let mut waiting_partition = partitions.pop().unwrap();
            let held: Vec<_> = partitions
                .iter_mut()
                .map(|partition| partition.parser().unwrap())
                .collect();
            let ids = sessions(&appname);
            assert_eq!(ids.len(), nconn);

            let (tx, rx) = mpsc::channel();
            let ready = Arc::new(Barrier::new(2));
            let worker_ready = ready.clone();
            let worker = std::thread::spawn(move || {
                worker_ready.wait();
                tx.send(read_ids(&mut waiting_partition)).unwrap();
            });
            ready.wait();
            assert!(matches!(
                rx.recv_timeout(Duration::from_millis(200)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ));
            assert_eq!(sessions(&appname), ids);
            drop(held);
            let reused = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(reused.len(), 1);
            assert!(ids.contains(&reused[0]));
            worker.join().unwrap();
        }
    }

    #[test]
    fn trailing_sql_errors_are_reported_and_next_query_succeeds() {
        let (url, _) = connection_url("trailing_error");
        let mut source = MsSQLSource::new(Arc::new(Runtime::new().unwrap()), &url, 1).unwrap();
        let error_query = CXQuery::naked(
            "SELECT CAST(@@SPID AS int) AS spid; RAISERROR ('pool_cleanup_error', 16, 1)",
        );
        source.set_queries(std::slice::from_ref(&error_query));
        assert!(source
            .fetch_metadata()
            .unwrap_err()
            .to_string()
            .contains("pool_cleanup_error"));
        source.set_queries(&[CXQuery::naked("SELECT CAST(@@SPID AS int) AS spid")]);
        source.fetch_metadata().unwrap();
        source.set_queries(&[
            error_query,
            CXQuery::naked("SELECT CAST(@@SPID AS int) AS spid"),
        ]);
        let mut partitions = source.partition().unwrap();
        {
            let mut parser = partitions[0].parser().unwrap();
            assert!(parser.fetch_next().is_err());
        }
        // Cleanup errors on an abandoned parser must also discard the lease.
        drop(partitions[0].parser().unwrap());
        assert_eq!(read_ids(&mut partitions[1]).len(), 1);
    }

    #[test]
    fn standalone_partition_reuses_and_resets_its_connection() {
        let (url, _) = connection_url("standalone");
        let rt = Arc::new(Runtime::new().unwrap());
        let mut source = MsSQLSource::new(rt.clone(), &url, 1).unwrap();
        source.set_queries(&[CXQuery::naked("SELECT CAST(@@DATEFIRST AS int)")]);
        source.fetch_metadata().unwrap();
        let schema = source.schema();
        let default = read_ids(&mut source.partition().unwrap()[0])[0];
        let changed = if default == 1 { 2 } else { 1 };
        let query = CXQuery::naked(format!(
            "SELECT CAST(@@DATEFIRST AS int); SET DATEFIRST {changed}"
        ));
        let mut partition =
            MsSQLSourcePartition::new(rt, Url::parse(&url).unwrap(), &query, &schema);
        assert_eq!(read_ids(&mut partition), [default]);
        assert_eq!(read_ids(&mut partition), [default]);
    }
}

#[test]
fn test_mssql_partition_ranges() {
    let dburl = test_db::mssql_url();
    let conn = SourceConn::try_from(dburl.as_str()).unwrap();
    for (ty, min, max) in [
        ("tinyint", "1", "255"),
        ("smallint", "-32768", "32767"),
        ("int", "-2147483648", "2147483647"),
        ("bigint", "-9007199254740993", "9007199254740993"),
        ("real", "-12.75", "23.5"),
        ("float", "-12.75", "23.5"),
    ] {
        let query = format!(
            "SELECT CAST(v AS {ty}) AS partition_key FROM (VALUES ({min}), ({max}), (NULL)) AS data(v)"
        );
        let expected = if ty == "real" || ty == "float" {
            (-12, 23)
        } else {
            (min.parse().unwrap(), max.parse().unwrap())
        };
        assert_eq!(
            get_col_range(&conn, &query, "partition_key").unwrap(),
            expected,
            "{ty}"
        );
        assert_eq!(
            get_col_range(&conn, &format!("{query} WHERE 1 = 0"), "partition_key").unwrap(),
            (0, 0),
            "{ty}: empty"
        );
        assert_eq!(
            get_col_range(
                &conn,
                &format!("SELECT CAST(NULL AS {ty}) AS partition_key"),
                "partition_key"
            )
            .unwrap(),
            (0, 0),
            "{ty}: NULL"
        );
    }
    for ty in ["varchar(10)", "decimal(10, 2)"] {
        for value in ["NULL", "1"] {
            let query = format!("SELECT CAST({value} AS {ty}) AS partition_key");
            let err = get_col_range(&conn, &query, "partition_key").unwrap_err();
            assert!(
                err.to_string().contains(
                    "Partition can only be done on int, float or uniqueidentifier columns"
                ),
                "{}",
                err
            );
        }
    }
    assert!(get_col_range(&conn, "SELECT 1 AS partition_key", "missing_column").is_err());
}

#[test]
fn test_mssql_automatic_partitioning() {
    let dburl = test_db::mssql_url();
    let conn = SourceConn::try_from(dburl.as_str()).unwrap();
    let query = "SELECT test_int FROM test_table";
    let queries = partition(
        &PartitionQuery::new(query, "test_int", None, None, 3),
        &conn,
    )
    .unwrap();
    assert_eq!(queries.len(), 3);
    let builder = MsSQLSource::new(Arc::new(Runtime::new().unwrap()), &dburl, 3).unwrap();
    let mut destination = ArrowDestination::new();
    Dispatcher::<_, _, MsSQLArrowTransport>::new(
        builder,
        &mut destination,
        &queries,
        Some(query.to_string()),
    )
    .run()
    .unwrap();
    let mut values = Vec::new();
    for batch in destination.arrow().unwrap() {
        let column = batch
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        values.extend(column.iter().map(|v| v.unwrap()));
    }
    values.sort_unstable();
    assert_eq!(values, vec![0, 1, 2, 3, 4, 1314]);
}

#[test]
fn test_mssql() {
    let _ = env_logger::builder().is_test(true).try_init();

    let dburl = test_db::mssql_url();

    let queries = [
        CXQuery::naked("select * from test_table where test_int < 2"),
        CXQuery::naked("select * from test_table where test_int >= 2"),
    ];
    let rt = Arc::new(Runtime::new().unwrap());

    let builder = MsSQLSource::new(rt, &dburl, 2).unwrap();
    let mut destination = ArrowDestination::new();
    let dispatcher =
        Dispatcher::<_, _, MsSQLArrowTransport>::new(builder, &mut destination, &queries, None);
    dispatcher.run().unwrap();

    let result = destination.arrow().unwrap();
    verify_arrow_results(result);
}

#[test]
fn test_mssql_agg() {
    let _ = env_logger::builder().is_test(true).try_init();

    let dburl = test_db::mssql_url();

    let queries = [CXQuery::naked(
        "SELECT test_bool, SUM(test_float) AS SUM FROM test_table GROUP BY test_bool",
    )];
    let rt = Arc::new(Runtime::new().unwrap());

    let builder = MsSQLSource::new(rt, &dburl, 1).unwrap();
    let mut destination = ArrowDestination::new();
    let dispatcher = Dispatcher::<_, _, MsSQLArrowTransport>::new(
        builder,
        &mut destination,
        &queries,
        Some(String::from(
            "SELECT test_bool, SUM(test_float) AS SUM FROM test_table GROUP BY test_bool",
        )),
    );
    dispatcher.run().unwrap();

    let mut result = destination.arrow().unwrap();
    assert!(result.len() == 1);
    let rb = result.pop().unwrap();
    assert!(rb.columns().len() == 2);

    assert!(rb
        .column(0)
        .as_any()
        .downcast_ref::<BooleanArray>()
        .unwrap()
        .eq(&BooleanArray::from(vec![None, Some(false), Some(true)])));

    assert!(rb
        .column(1)
        .as_any()
        .downcast_ref::<Float64Array>()
        .unwrap()
        .eq(&Float64Array::from(vec![
            Some(10.9),
            Some(5.2),
            Some(-10.0),
        ])));
}

pub fn verify_arrow_results(result: Vec<RecordBatch>) {
    assert!(result.len() == 2);

    for rb in result {
        assert!(rb.columns().len() == 5);
        match rb.num_rows() {
            2 => {
                assert!(rb
                    .column(0)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .unwrap()
                    .eq(&Int64Array::from(vec![1, 0])));

                assert!(rb
                    .column(1)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .unwrap()
                    .eq(&Int64Array::from(vec![Some(3), Some(5)])));

                assert!(rb
                    .column(2)
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .unwrap()
                    .eq(&StringArray::from(vec![Some("str1"), Some("a"),])));

                assert!(rb
                    .column(3)
                    .as_any()
                    .downcast_ref::<Float64Array>()
                    .unwrap()
                    .eq(&Float64Array::from(vec![None, Some(3.1_f64)])));

                assert!(rb
                    .column(4)
                    .as_any()
                    .downcast_ref::<BooleanArray>()
                    .unwrap()
                    .eq(&BooleanArray::from(vec![Some(true), None])));
            }
            4 => {
                assert!(rb
                    .column(0)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .unwrap()
                    .eq(&Int64Array::from(vec![2, 3, 4, 1314])));

                assert!(rb
                    .column(1)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .unwrap()
                    .eq(&Int64Array::from(vec![None, Some(7), Some(9), Some(2)])));

                assert!(rb
                    .column(2)
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .unwrap()
                    .eq(&StringArray::from(vec![
                        Some("str2"),
                        Some("b"),
                        Some("c"),
                        None,
                    ])));

                assert!(rb
                    .column(3)
                    .as_any()
                    .downcast_ref::<Float64Array>()
                    .unwrap()
                    .eq(&Float64Array::from(vec![
                        Some(2.2_f64),
                        Some(3_f64),
                        Some(7.8_f64),
                        Some(-10_f64),
                    ])));

                assert!(rb
                    .column(4)
                    .as_any()
                    .downcast_ref::<BooleanArray>()
                    .unwrap()
                    .eq(&BooleanArray::from(vec![
                        Some(false),
                        Some(false),
                        None,
                        Some(true),
                    ])));
            }
            _ => unreachable!(),
        }
    }
}

/// Non-Unicode columns holding bytes that are not valid in their code page (#620): Big5
/// (code page 950) columns of `test_big5`, filled byte for byte by `scripts/mssql.sql`.
mod invalid_code_page_bytes {
    use super::*;
    use url::Url;

    fn conn(encoding_errors: Option<&str>) -> String {
        let mut url = Url::parse(&test_db::mssql_url()).unwrap();
        if let Some(value) = encoding_errors {
            url.query_pairs_mut().append_pair("encoding_errors", value);
        }
        url.to_string()
    }

    /// Reads `test_varchar`, `test_char` and `test_text` of the rows matching `filter`.
    fn read(conn: &str, filter: &str) -> Result<Vec<Vec<Option<String>>>, String> {
        let rt = Arc::new(Runtime::new().unwrap());
        let mut source = MsSQLSource::new(rt, conn, 1).map_err(|e| e.to_string())?;
        source.set_queries(&[CXQuery::naked(format!(
            "SELECT test_varchar, test_char, test_text FROM test_big5 \
             WHERE {filter} ORDER BY test_int"
        ))]);
        source.fetch_metadata().map_err(|e| e.to_string())?;
        let mut partitions = source.partition().map_err(|e| e.to_string())?;
        let mut parser = partitions[0].parser().map_err(|e| e.to_string())?;
        let mut rows = Vec::new();
        loop {
            let (n, finished) = parser.fetch_next().map_err(|e| e.to_string())?;
            for _ in 0..n {
                let mut row = Vec::new();
                for _ in 0..3 {
                    let value = parser
                        .parse::<Option<&str>>()
                        .map_err(|e| e.to_string())?
                        .map(str::to_owned);
                    row.push(value);
                }
                rows.push(row);
            }
            if finished {
                return Ok(rows);
            }
        }
    }

    fn strs(row: &[Option<&str>]) -> Vec<Option<String>> {
        row.iter().map(|v| v.map(str::to_owned)).collect()
    }

    #[test]
    fn valid_big5_text_is_unchanged() {
        for errors in [None, Some("strict"), Some("replace")] {
            if errors == Some("replace") && cfg!(not(feature = "src_mssql_tds")) {
                continue;
            }
            let rows = read(&conn(errors), "test_int = 1").unwrap();
            assert_eq!(
                rows,
                vec![strs(&[Some("中文"), Some("中文  "), Some("中文")])],
                "{errors:?}"
            );
        }
    }

    #[test]
    fn strict_fails_with_an_explanation() {
        for errors in [None, Some("strict"), Some("STRICT")] {
            let err = read(&conn(errors), "test_int = 2").unwrap_err();
            for part in [
                "test_varchar",
                "code page 950",
                "encoding_errors=replace",
                "AS NVARCHAR",
            ] {
                assert!(
                    err.contains(part),
                    "{errors:?}: {part:?} missing from: {err}"
                );
            }
        }
    }

    #[cfg(feature = "src_mssql_tds")]
    #[test]
    fn replace_substitutes_u_fffd() {
        let rows = read(&conn(Some("replace")), "test_int > 1").unwrap();
        assert_eq!(
            rows,
            vec![
                strs(&[
                    Some("\u{FFFD}0"),
                    Some("蝜\u{FFFD}\u{FFFD}"),
                    Some("\u{FFFD}0")
                ]),
                strs(&[Some("\u{FFFD}"), None, Some("\u{FFFD}")]),
            ]
        );
    }

    #[cfg(feature = "src_mssql_tds")]
    #[test]
    fn ignore_drops_invalid_bytes() {
        let rows = read(&conn(Some("ignore")), "test_int > 1").unwrap();
        assert_eq!(
            rows,
            vec![
                strs(&[Some("0"), Some("蝜"), Some("0")]),
                strs(&[Some(""), None, Some("")]),
            ]
        );
    }

    #[cfg(not(feature = "src_mssql_tds"))]
    #[test]
    fn tiberius_rejects_replace_and_ignore() {
        for errors in ["replace", "ignore"] {
            let err = read(&conn(Some(errors)), "test_int = 1").unwrap_err();
            assert!(err.contains(&format!("encoding_errors={errors}")), "{err}");
            assert!(err.contains("mssql-tds"), "{err}");
        }
    }

    #[test]
    fn unknown_value_is_rejected() {
        let err = read(&conn(Some("lossy")), "test_int = 1").unwrap_err();
        assert!(err.contains("encoding_errors"), "{err}");
        assert!(
            err.contains("strict") && err.contains("replace") && err.contains("ignore"),
            "{err}"
        );
    }
}

/// Unicode columns holding values that are not valid UTF-16: unpaired surrogates in
/// `test_invalid_utf16`, filled code unit for code unit by `scripts/mssql.sql`.
mod invalid_utf16 {
    use super::*;
    use url::Url;

    fn conn(encoding_errors: Option<&str>) -> String {
        let mut url = Url::parse(&test_db::mssql_url()).unwrap();
        if let Some(value) = encoding_errors {
            url.query_pairs_mut().append_pair("encoding_errors", value);
        }
        url.to_string()
    }

    /// Reads `test_nvarchar`, `test_nchar` and `test_ntext` of the rows matching `filter`.
    fn read(conn: &str, filter: &str) -> Result<Vec<Vec<Option<String>>>, String> {
        let rt = Arc::new(Runtime::new().unwrap());
        let mut source = MsSQLSource::new(rt, conn, 1).map_err(|e| e.to_string())?;
        source.set_queries(&[CXQuery::naked(format!(
            "SELECT test_nvarchar, test_nchar, test_ntext FROM test_invalid_utf16 \
             WHERE {filter} ORDER BY test_int"
        ))]);
        source.fetch_metadata().map_err(|e| e.to_string())?;
        let mut partitions = source.partition().map_err(|e| e.to_string())?;
        let mut parser = partitions[0].parser().map_err(|e| e.to_string())?;
        let mut rows = Vec::new();
        loop {
            let (n, finished) = parser.fetch_next().map_err(|e| e.to_string())?;
            for _ in 0..n {
                let mut row = Vec::new();
                for _ in 0..3 {
                    let value = parser
                        .parse::<Option<&str>>()
                        .map_err(|e| e.to_string())?
                        .map(str::to_owned);
                    row.push(value);
                }
                rows.push(row);
            }
            if finished {
                return Ok(rows);
            }
        }
    }

    fn strs(row: &[Option<&str>]) -> Vec<Option<String>> {
        row.iter().map(|v| v.map(str::to_owned)).collect()
    }

    #[test]
    fn valid_text_is_unchanged() {
        for errors in [None, Some("strict"), Some("replace"), Some("ignore")] {
            if matches!(errors, Some("replace" | "ignore")) && cfg!(not(feature = "src_mssql_tds"))
            {
                continue;
            }
            let rows = read(&conn(errors), "test_int = 1").unwrap();
            assert_eq!(
                rows,
                vec![strs(&[Some("é😀"), Some("é😀"), Some("é😀")])],
                "{errors:?}"
            );
        }
    }

    #[test]
    fn strict_fails() {
        for errors in [None, Some("strict")] {
            assert!(read(&conn(errors), "test_int = 2").is_err(), "{errors:?}");
        }
    }

    #[cfg(feature = "src_mssql_tds")]
    #[test]
    fn strict_names_the_column_and_the_options() {
        let err = read(&conn(None), "test_int = 2").unwrap_err();
        for part in [
            "test_nvarchar",
            "not valid UTF-16",
            "encoding_errors=replace",
            "encoding_errors=ignore",
            "AS VARBINARY",
        ] {
            assert!(err.contains(part), "{part:?} missing from: {err}");
        }
    }

    #[cfg(feature = "src_mssql_tds")]
    #[test]
    fn replace_substitutes_u_fffd() {
        let rows = read(&conn(Some("replace")), "test_int > 1").unwrap();
        assert_eq!(
            rows,
            vec![
                strs(&[Some("a\u{FFFD}b"), Some("a\u{FFFD}b"), Some("a\u{FFFD}b")]),
                strs(&[Some("x\u{FFFD}"), Some("x\u{FFFD} "), Some("x\u{FFFD}")]),
            ]
        );
    }

    #[cfg(feature = "src_mssql_tds")]
    #[test]
    fn ignore_drops_unpaired_surrogates() {
        let rows = read(&conn(Some("ignore")), "test_int > 1").unwrap();
        assert_eq!(
            rows,
            vec![
                strs(&[Some("ab"), Some("ab"), Some("ab")]),
                strs(&[Some("x"), Some("x "), Some("x")]),
            ]
        );
    }
}

/// The `id`s read by `queries` (each an `INT` first column), sorted.
fn read_sorted_ids(dburl: &str, queries: &[CXQuery<String>], origin: &str) -> Vec<i64> {
    let builder =
        MsSQLSource::new(Arc::new(Runtime::new().unwrap()), dburl, queries.len()).unwrap();
    let mut destination = ArrowDestination::new();
    Dispatcher::<_, _, MsSQLArrowTransport>::new(
        builder,
        &mut destination,
        queries,
        Some(origin.to_string()),
    )
    .run()
    .unwrap();
    let mut ids: Vec<i64> = destination
        .arrow()
        .unwrap()
        .iter()
        .flat_map(|batch| {
            let column = batch
                .column(0)
                .as_any()
                .downcast_ref::<Int64Array>()
                .unwrap();
            column.iter().map(|v| v.unwrap()).collect::<Vec<_>>()
        })
        .collect();
    ids.sort_unstable();
    ids
}

/// The number of rows each of `queries` returns.
fn partition_sizes(dburl: &str, queries: &[CXQuery<String>]) -> Vec<usize> {
    let mut source =
        MsSQLSource::new(Arc::new(Runtime::new().unwrap()), dburl, queries.len()).unwrap();
    source.set_queries(queries);
    source.fetch_metadata().unwrap();
    source
        .partition()
        .unwrap()
        .iter_mut()
        .map(|p| {
            p.result_rows().unwrap();
            p.nrows()
        })
        .collect()
}

/// Column 0 (`INT`) and 1 (string) of `query`, in the order the server returns them.
fn read_id_strings(dburl: &str, query: &str) -> Vec<(i64, String)> {
    let queries = [CXQuery::naked(query)];
    let builder = MsSQLSource::new(Arc::new(Runtime::new().unwrap()), dburl, 1).unwrap();
    let mut destination = ArrowDestination::new();
    Dispatcher::<_, _, MsSQLArrowTransport>::new(builder, &mut destination, &queries, None)
        .run()
        .unwrap();
    destination
        .arrow()
        .unwrap()
        .iter()
        .flat_map(|batch| {
            let ids = batch
                .column(0)
                .as_any()
                .downcast_ref::<Int64Array>()
                .unwrap();
            let strs = batch
                .column(1)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap();
            (0..batch.num_rows())
                .map(|i| (ids.value(i), strs.value(i).to_string()))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn test_mssql_guid_sort_key_matches_server_order() {
    use connectorx::sources::mssql::parse_guid_key;
    let dburl = test_db::mssql_url();
    for table in ["test_guid_random", "test_guid_seq"] {
        let rows = read_id_strings(
            &dburl,
            &format!("SELECT id, CAST(g AS CHAR(36)) FROM {table} WHERE g IS NOT NULL ORDER BY g"),
        );
        let server: Vec<i64> = rows.iter().map(|(id, _)| *id).collect();
        let mut ours = rows.clone();
        ours.sort_by_key(|(_, g)| parse_guid_key(g).unwrap());
        let ours: Vec<i64> = ours.iter().map(|(id, _)| *id).collect();
        assert_eq!(ours, server, "{table}");
    }
}

#[test]
fn test_mssql_guid_partition() {
    let dburl = test_db::mssql_url();
    let conn = SourceConn::try_from(dburl.as_str()).unwrap();
    // id 0 is the row whose GUID is NULL: partitioned reads leave it out, as they do for a NULL
    // in an integer partition column.
    for (table, rows) in [("test_guid_random", 1000), ("test_guid_seq", 300)] {
        let query = format!("SELECT id, g FROM {table}");
        let all = read_sorted_ids(&dburl, &[CXQuery::naked(query.as_str())], &query);
        assert_eq!(
            all,
            (0..=rows).collect::<Vec<i64>>(),
            "{table}: unpartitioned"
        );
        let expected: Vec<i64> = (1..=rows).collect();
        for num in [1, 3, 4] {
            let queries =
                partition(&PartitionQuery::new(&query, "g", None, None, num), &conn).unwrap();
            assert_eq!(queries.len(), num);
            assert_eq!(
                read_sorted_ids(&dburl, &queries, &query),
                expected,
                "{table}/{num}"
            );
            let sizes = partition_sizes(&dburl, &queries);
            assert_eq!(sizes.iter().sum::<usize>(), rows as usize, "{table}/{num}");
            eprintln!("{table} partition_num={num}: {sizes:?}");
            // Random GUIDs (NEWID) and sequential ones with a fixed step both
            // spread evenly over their key range.
            let even = rows as usize / num;
            for size in sizes {
                assert!(
                    size.abs_diff(even) <= even / 3,
                    "{table}/{num}: partition of {size} rows, expected about {even}"
                );
            }
        }
    }
}

#[test]
fn test_mssql_guid_partition_range() {
    let dburl = test_db::mssql_url();
    let conn = SourceConn::try_from(dburl.as_str()).unwrap();
    let query = "SELECT id, g FROM test_guid_random";
    let sorted = read_id_strings(
        &dburl,
        "SELECT id, CAST(g AS CHAR(36)) FROM test_guid_random WHERE g IS NOT NULL ORDER BY g",
    );
    // The whole range, and the 100th to the 900th GUID in SQL Server's order (inclusive).
    for (lo, hi) in [(0, 999), (99, 899)] {
        let (min, max) = (&sorted[lo].1, &sorted[hi].1);
        let mut expected: Vec<i64> = sorted[lo..=hi].iter().map(|(id, _)| *id).collect();
        expected.sort_unstable();
        for num in [1, 3, 4] {
            let part = PartitionQuery::new(query, "g", None, None, num).with_guid_range(min, max);
            let queries = partition(&part, &conn).unwrap();
            assert_eq!(
                read_sorted_ids(&dburl, &queries, query),
                expected,
                "{lo}..={hi}/{num}"
            );
        }
    }

    let (min, max) = (&sorted[0].1, &sorted[999].1);
    let inverted = PartitionQuery::new(query, "g", None, None, 2).with_guid_range(max, min);
    let err = partition(&inverted, &conn).unwrap_err().to_string();
    assert!(err.contains("sorts before min"), "{err}");
    let bad = PartitionQuery::new(query, "g", None, None, 2).with_guid_range("nope", max);
    let err = partition(&bad, &conn).unwrap_err().to_string();
    assert!(err.contains("invalid GUID"), "{err}");
    let both = PartitionQuery::new(query, "g", Some(1), Some(2), 2).with_guid_range(min, max);
    assert!(partition(&both, &conn).is_err());
}

#[test]
fn test_mssql_guid_partition_edge_cases() {
    let dburl = test_db::mssql_url();
    let conn = SourceConn::try_from(dburl.as_str()).unwrap();
    // get_col_range returns integers, so it can't give a GUID range.
    let err = get_col_range(&conn, "SELECT g FROM test_guid_random", "g").unwrap_err();
    assert!(err.to_string().contains("uniqueidentifier"), "{err}");

    // One distinct value, no rows and only NULLs still give `num` disjoint partitions.
    for (query, expected) in [
        ("SELECT id, g FROM test_guid_random WHERE id = 7", vec![7]),
        ("SELECT id, g FROM test_guid_random WHERE 1 = 0", vec![]),
        ("SELECT id, g FROM test_guid_random WHERE g IS NULL", vec![]),
    ] {
        for num in [1, 3] {
            let queries =
                partition(&PartitionQuery::new(query, "g", None, None, num), &conn).unwrap();
            assert_eq!(queries.len(), num);
            assert_eq!(
                read_sorted_ids(&dburl, &queries, query),
                expected,
                "{query}/{num}"
            );
        }
    }
}

fn unsupported_type_error(query: &str) -> String {
    let mut source =
        MsSQLSource::new(Arc::new(Runtime::new().unwrap()), &test_db::mssql_url(), 1).unwrap();
    source.set_queries(&[CXQuery::naked(query)]);
    source.fetch_metadata().unwrap_err().to_string()
}

#[test]
fn test_mssql_xml_is_an_error_that_names_the_column() {
    let err = unsupported_type_error("SELECT 1 AS id, CAST(N'<a>1</a>' AS xml) AS doc");
    assert!(
        err.contains("column `doc` has SQL Server type `xml`")
            && err.contains("CAST([doc] AS nvarchar(max))"),
        "{err}"
    );
}

// Tiberius panics on these while parsing the result's column metadata, before
// ConnectorX sees the column.
#[cfg(feature = "src_mssql_tds")]
#[test]
fn test_mssql_clr_and_variant_types_are_errors_that_name_the_column() {
    for (query, expected) in [
        (
            "SELECT geography::Point(51.5, -0.1, 4326) AS place",
            "column `place` has a CLR type (geography",
        ),
        (
            "SELECT hierarchyid::GetRoot() AS node",
            "column `node` has a CLR type (geography",
        ),
        (
            "SELECT CAST(1 AS sql_variant) AS v",
            "column `v` has SQL Server type `sql_variant`",
        ),
    ] {
        let err = unsupported_type_error(query);
        assert!(err.contains(expected), "{query}: {err}");
    }
}
