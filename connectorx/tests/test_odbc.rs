#![cfg(all(feature = "src_odbc", feature = "dst_arrow"))]
//! The live tests need the database that `scripts/odbc_postgres.py` starts.

use arrow::{
    array::{Array, AsArray, RecordBatch},
    datatypes::Decimal128Type,
    util::display::array_value_to_string,
};
use connectorx::{
    get_arrow::{get_arrow, new_record_batch_iter},
    params::{bind_params, SqlParam},
    partition::{get_col_range, partition, PartitionQuery},
    prelude::*,
    sources::{
        odbc::{odbc_conn_string, OdbcSource},
        PartitionParser, Source, SourcePartition,
    },
    sql::CXQuery,
};
use std::time::{Duration, Instant};

/// URL of the seeded PostgreSQL database.
fn fixture() -> Option<String> {
    if std::env::var("CONNECTORX_ODBC_TESTCONTAINER").as_deref() == Ok("1") {
        return Some(std::env::var("ODBC_URL").expect("ODBC_URL"));
    }
    eprintln!("CONNECTORX_SKIP: needs the PostgreSQL ODBC fixture");
    None
}

macro_rules! fixture {
    () => {
        match fixture() {
            Some(url) => url,
            None => return,
        }
    };
}

fn queries<Q: AsRef<str>>(sql: &[Q]) -> Vec<CXQuery<String>> {
    sql.iter().map(|q| CXQuery::naked(q.as_ref())).collect()
}

fn table<Q: AsRef<str>>(url: &str, sql: &[Q], pre: &[String]) -> Result<Vec<RecordBatch>, String> {
    let conn = parse_source(url, None).unwrap();
    let destination =
        get_arrow(&conn, None, &queries(sql), Some(pre)).map_err(|e| e.to_string())?;
    destination.arrow().map_err(|e| e.to_string())
}

fn stream<Q: AsRef<str>>(url: &str, sql: &[Q], pre: &[String]) -> Result<Vec<RecordBatch>, String> {
    let conn = parse_source(url, None).unwrap();
    let mut reader = new_record_batch_iter(&conn, None, &queries(sql), 2, Some(pre))
        .map_err(|e| e.to_string())?;
    reader.prepare();
    std::iter::from_fn(|| reader.next_batch())
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())
}

/// Column types, and all rows in order of their text.
type Rows = (Vec<String>, Vec<Vec<String>>);

/// Read the queries as a table and as a stream, which must agree.
fn read<Q: AsRef<str>>(url: &str, sql: &[Q]) -> Result<Rows, String> {
    read_after(url, sql, &[])
}

fn read_after<Q: AsRef<str>>(url: &str, sql: &[Q], pre: &[String]) -> Result<Rows, String> {
    let [table, stream] = [table(url, sql, pre), stream(url, sql, pre)].map(|batches| {
        batches.map(|batches| {
            let types = batches[0]
                .schema()
                .fields()
                .iter()
                .map(|f| f.data_type().to_string())
                .collect();
            let mut rows: Vec<Vec<String>> = batches
                .iter()
                .flat_map(|b| {
                    (0..b.num_rows()).map(|row| {
                        b.columns()
                            .iter()
                            .map(|c| match c.is_null(row) {
                                true => "NULL".into(),
                                false => array_value_to_string(c, row).unwrap(),
                            })
                            .collect()
                    })
                })
                .collect();
            rows.sort();
            (types, rows)
        })
    });
    assert_eq!(table, stream);
    table
}

fn values(url: &str, sql: &[&str]) -> Result<Vec<String>, String> {
    Ok(read(url, sql)?
        .1
        .into_iter()
        .map(|r| r[0].clone())
        .collect())
}

#[test]
fn urls_become_escaped_connection_strings() {
    for (url, expected) in [
        (
            "odbc://user%3Bname:pa%3Dss%7Dword@example.com:1234/db%3Bname?driver=My%7DDriver&ApplicationIntent=ReadOnly%3BStrict&server_key=Hostname",
            "Driver={My}}Driver};Hostname=example.com;Port=1234;Database={db;name};UID={user;name};PWD={pa=ss}}word};ApplicationIntent={ReadOnly;Strict};",
        ),
        (
            "odbc://user:pass@example.com/db?dsn=Warehouse",
            "DSN=Warehouse;Server=example.com;Database=db;UID=user;PWD=pass;",
        ),
        (
            "odbc://[::1]:5432/db?driver=X",
            "Driver=X;Server=::1;Port=5432;Database=db;",
        ),
        (
            "odbc:///?odbc_connect=Driver%3D%7BSQLite3%7D%3BDatabase%3D%2Ftmp%2Ftest.db%3B",
            "Driver={SQLite3};Database=/tmp/test.db;",
        ),
        ("DSN=a+b?#%2F;", "DSN=a+b?#%2F;"),
        ("odbc://./test?driver=X", "Driver=X;Server=.;Database=test;"),
        ("odbc:///..%2Frelative.db?driver=X", "Driver=X;Database=../relative.db;"),
        ("odbc:///?driver=X&Database=..%2Frelative.db", "Driver=X;Database=../relative.db;"),
        ("odbc:///?driver=X&Database=..", "Driver=X;Database=..;"),
        (
            "odbc:////tmp/test.db?driver=SQLite3",
            "Driver=SQLite3;Database=/tmp/test.db;",
        ),
        (
            "odbc:///?driver=%7BODBC+Driver+18+for+SQL+Server%7D",
            "Driver={ODBC Driver 18 for SQL Server};",
        ),
        (
            "odbc://tcp%3Ahost%2C1433/db?driver=X",
            "Driver=X;Server=tcp:host,1433;Database=db;",
        ),
    ] {
        assert_eq!(odbc_conn_string(url).unwrap(), expected);
        let parsed = parse_source(url, None).unwrap();
        assert_eq!(odbc_conn_string(parsed.conn.as_str()).unwrap(), expected);
    }
}

#[test]
fn ambiguous_or_unsafe_connections_are_rejected() {
    for url in [
        "odbc://example.com/db",
        "odbc:///?dsn=test&driver=other",
        "odbc:///?dsn=",
        "odbc://example.com/db?driver=X&Driver=Y",
        "odbc://example.com/db?driver=X&dr%69ver=Y",
        "odbc://host/?driver=test&Server=other",
        "odbc://host/?driver=X&server_key=Hostname&hostNAME=other",
        "odbc://host:1234/?driver=X&pORT=9876",
        "odbc://host/db?driver=X&database=other",
        "odbc://host/?driver=X&Extra=one&ex%74ra=two",
        "odbc://host/?driver=X&fetch_size=1&Fetch_size=2",
        "odbc://host/db%00?driver=X",
        "odbc://user@host/db?driver=test&uID=other",
        "odbc://host/db?driver=X&server_key=Host%3Dname",
        "odbc://host/db?driver=X&server_key=PWD&pwd=x",
        "odbc://host/db?driver=X&server_key=DSN",
        "odbc://host/db?dsn=X&server_key=dRiVeR",
        "odbc://host/db?dsn=X&server_key=PWD",
        "odbc://host/db?dsn=X&server_key=UID",
        "odbc:///?driver=%7B%7D",
        "odbc:///?driver=%7B%20%7D",
        "odbc://host/db?driver=X&Bad%3BKey=value",
        "odbc:///?driver=%00",
        "odbc:///?dsn=one&key=bad%00value",
        "odbc:///?dsn=%FF",
        "odbc:///?dsn=one&filedsn=two",
        "odbc:///?dsn=one&odbc_connect=DSN%3Dtwo",
        "odbc:///?odbc_connect=Server%3Dexample.com",
        "postgresql://host/?dsn=one",
        "DSN=fixture;\0",
    ] {
        assert!(odbc_conn_string(url).is_err(), "{url}");
    }
}

#[test]
fn driver_connect_checks_the_escaped_length_in_driver_units() {
    let limit = i16::MAX as usize;
    let prefix = "DSN=fixture;Extra=";
    let exact = format!("{prefix}{}", "a".repeat(limit - prefix.len()));
    assert_eq!(odbc_conn_string(&exact).unwrap(), exact);
    let escaped = format!("odbc:///?dsn=fixture&Extra={}", "%7D".repeat(16_384));
    for input in [format!("{exact}a"), escaped] {
        let err = odbc_conn_string(&input).unwrap_err().to_string();
        assert!(err.contains("SQLDriverConnect") && !err.contains("fixture"));
        assert!(OdbcSource::new(&input).is_err());
    }
    // One UTF-16 unit or three UTF-8 bytes per character.
    let unicode = format!("{prefix}{}", "東".repeat(limit - prefix.len()));
    assert_eq!(
        odbc_conn_string(&unicode).is_ok(),
        std::mem::size_of::<odbc_api::handles::SqlChar>() == 2
    );
}

#[test]
fn odbc_inputs_cannot_be_silently_shortened() {
    for url in [
        "odbc:///?dsn=fixture\0",
        "odbc:///?dsn=fi\nxture",
        "odbc:///?dsn=fixture\t",
        "odbc:///?dsn=fixture ",
        "odbc:///../relative.db?driver=X",
        "odbc:///%2e%2E/relative.db?driver=X",
        "odbc:///a/.%2E/b?driver=X",
        "odbc://h/..?driver=X",
        "odbc:///.?driver=X",
        "odbc:relative.db?driver=X",
    ] {
        assert!(parse_source(url, None).is_err(), "{url:?}");
        assert!(odbc_conn_string(url).is_err(), "{url:?}");
        assert!(OdbcSource::new(url).is_err(), "{url:?}");
    }
    assert_eq!(
        odbc_conn_string("odbc:///?dsn=fi%0Axture").unwrap(),
        "DSN={fi\nxture};"
    );
    let url = "odbc:///?driver=ConnectorX-Nonexistent-Fixture-Driver";
    // Reject the whole set of statements before even opening the connection.
    for (queries, pre) in [
        (vec!["select 1\0 + 2"], vec![]),
        (vec!["select 1", "select 2\0 + 1"], vec!["select 1".into()]),
        (
            vec!["select 1"],
            vec!["select 2".into(), "select 3\0 + 4".into()],
        ),
    ] {
        for read in [table::<&str>, stream::<&str>] {
            assert!(read(url, &queries, &pre).unwrap_err().contains("NUL"));
        }
    }
}

#[test]
fn options_are_validated_and_not_sent_to_the_driver() {
    let url = "odbc://h/db?driver=X&fetch_size=10&max_connections=3&login_timeout_secs=5\
               &query_timeout_secs=30&type_fallback_to_varchar=true&replace_invalid_text=false\
               &cxprotocol=binary";
    assert_eq!(
        odbc_conn_string(url).unwrap(),
        "Driver=X;Server=h;Database=db;"
    );
    assert!(OdbcSource::new(url).is_ok());
    for bad in [
        "fetch_size=0",
        "fetch_size=65537",
        "max_connections=0",
        "query_timeout_secs=-1",
        "login_timeout_secs=soon",
        "replace_invalid_text=maybe",
    ] {
        assert!(
            OdbcSource::new(&format!("odbc:///?dsn=X&{bad}")).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn raw_connection_strings_are_routed_unchanged() {
    let raw = "Driver={SQLite3};Database=a+b?#%2F;";
    let source = parse_source(raw, None).unwrap();
    assert!(matches!(source.ty, SourceType::Odbc));
    assert_eq!(odbc_conn_string(source.conn.as_str()).unwrap(), raw);
}

#[test]
fn parameters_need_a_known_sql_dialect() {
    assert!(bind_params("SELECT ?", &[SqlParam::Int(42)], &SourceType::Odbc).is_err());
}

#[test]
fn missing_driver_fails_before_first_batch() {
    let url = "odbc:///?driver=ConnectorX-Nonexistent-Fixture-Driver";
    assert!(table(url, &["SELECT 1"], &[]).is_err());
    let conn = parse_source(url, None).unwrap();
    for sql in [&["SELECT 1"][..], &[]] {
        assert!(new_record_batch_iter(&conn, None, &queries(sql), 1, None).is_err());
    }
}

#[test]
fn rows_types_and_nulls() {
    let url = fixture!();
    let (types, rows) = read(
        &url,
        &[
            "select id, amount, created_at, event_time, payload, wide_text, nullable_text \
           from cx_odbc_edge",
        ],
    )
    .unwrap();
    assert_eq!(
        types,
        [
            "Int64",
            "Decimal128(18, 4)",
            "Timestamp(µs)",
            "Time64(µs)",
            "LargeBinary",
            "Utf8",
            "Utf8"
        ]
    );
    assert_eq!(
        rows,
        [
            [
                "1",
                "123.4567",
                "2024-01-01T12:34:56.123456",
                "13:14:15.123456",
                "000102ff",
                "Grüße 東京",
                "NULL"
            ],
            [
                "2",
                "-9.0001",
                "2024-01-02T00:00:00.000001",
                "00:00:01.000001",
                "68656c6c6f",
                "plain",
                "present"
            ],
        ]
    );
}

#[test]
fn numbers_keep_every_bit() {
    let (types, rows) = read(
        &fixture!(),
        &[
            "select 123456789.123456789::float8, 0.1::float4, (-0.1234)::numeric(4,4), \
           (-0.12345678901234567890123456789012345678)::numeric(38,38), \
           99999999999999999999999999999999999999::numeric(38,0), \
           (-9223372036854775808)::int8, (-32768)::int2",
        ],
    )
    .unwrap();
    assert_eq!(
        types,
        [
            "Float64",
            "Float32",
            "Decimal128(4, 4)",
            "Decimal128(38, 38)",
            "Decimal128(38, 0)",
            "Int64",
            "Int64"
        ]
    );
    assert_eq!(
        rows[0],
        [
            "123456789.12345679",
            "0.1",
            "-0.1234",
            "-0.12345678901234567890123456789012345678",
            "99999999999999999999999999999999999999",
            "-9223372036854775808",
            "-32768"
        ]
    );
}

#[test]
fn values_that_do_not_fit_are_errors_that_name_the_column() {
    let url = fixture!();
    for sql in [
        "select 'NaN'::numeric(5,2) as x",
        "select time '24:00:00' as x",
        "select 1::numeric(39,0) as x",
        "select gen_random_uuid() as x",
    ] {
        let error = read(&url, &[sql]).unwrap_err();
        assert!(error.contains("column \"x\""), "{sql}: {error}");
    }
    let text = format!("{url}&type_fallback_to_varchar=true");
    let uuid = "00000000-0000-4000-8000-000000000001";
    let sql = format!("select '{uuid}'::uuid as x union all select null::uuid");
    assert_eq!(values(&text, &[&sql]).unwrap(), [uuid, "NULL"]);
}

#[test]
fn an_outer_join_can_return_nulls_for_a_not_null_column() {
    let sql = "select b.id from cx_odbc_test a left join cx_odbc_test b on b.id = a.id + 1";
    assert_eq!(values(&fixture!(), &[sql]).unwrap(), ["2", "NULL"]);
}

#[test]
fn values_longer_than_any_driver_buffer_are_complete() {
    // The shift puts surrogate pairs on both sides of every internal buffer boundary.
    let sql = "select decode(repeat('ab', n * 1048576), 'hex'), \
               repeat('x', n) || repeat('\u{1F600}', 100000), \
               case when n = 1 then repeat('y', 9000)::text end \
               from (values (1), (2)) t(n) order by n";
    for batches in [
        table(&fixture!(), &[sql], &[]),
        stream(&fixture!(), &[sql], &[]),
    ] {
        let batch = &batches.unwrap()[0];
        assert_eq!(batch.num_rows(), 2);
        for n in 1..=2 {
            let payload = batch.column(0).as_binary::<i64>().value(n - 1);
            assert!(payload == vec![0xab; n * 1048576]);
            let emoji = batch.column(1).as_string::<i32>().value(n - 1);
            assert!(emoji == "x".repeat(n) + &"\u{1F600}".repeat(100_000));
        }
        let text = batch.column(2).as_string::<i32>();
        assert!(text.value(0) == "y".repeat(9000) && batch.column(2).is_null(1));
    }
}

#[test]
fn binary_values_at_and_across_chunk_boundaries_are_exact() {
    // psqlODBC can report truncation if the last binary chunk is an exact fit.
    let sql = "select decode(repeat('ab', n), 'hex') from \
               (values (NULL), (0), (255), (256), (257), (65792), (65793)) t(n) order by n nulls first";
    let url = format!("{}&fetch_size=1", fixture!());
    let batches = table(&url, &[sql], &[]).unwrap();
    assert_eq!(batches.len(), 1);
    let data = batches[0].column(0).as_binary::<i64>();
    assert_eq!(data.len(), 7);
    assert!(data.is_null(0));
    for (i, n) in [0, 255, 256, 257, 65792, 65793].into_iter().enumerate() {
        assert!(!data.is_null(i + 1));
        assert!(data.value(i + 1) == vec![0xab; n]);
    }
}

#[test]
fn single_row_fetches_do_not_rely_on_the_declared_length() {
    // psqlODBC declares 255 characters for a varchar without a length.
    let url = fixture!();
    let pre = [
        "create temp table cx_unsized (x varchar)".to_string(),
        "insert into cx_unsized values (repeat('x', 3000))".to_string(),
    ];
    let sql = ["select x from cx_unsized"];
    let error = read_after(&url, &sql, &pre).unwrap_err();
    assert!(
        error.contains("\"x\"") && error.contains("fetch_size=1"),
        "{error}"
    );
    let (_, rows) = read_after(&format!("{url}&fetch_size=1"), &sql, &pre).unwrap();
    assert_eq!(rows, [["x".repeat(3000)]]);
}

#[test]
fn bulk_and_single_value_reads_agree() {
    let url = fixture!();
    // A text column, which has no length, makes the second query read value by value.
    let sql = "select g, g / 3.0::float8, (g / 7.0)::float4, nullif(g % 5, 0), \
               (g / 100.0)::numeric(12,4), date '1900-01-01' + g, time '00:00' + g * interval '1 ms', \
               timestamp '1969-12-31' + g * interval '1.000001 h', ('é' || g)::varchar(9)";
    let from = "from generate_series(1, 2500) g";
    let (types, bulk) = read(
        &format!("{url}&fetch_size=1000"),
        &[format!("{sql} {from}")],
    )
    .unwrap();
    let (mut single_types, mut single) = read(&url, &[format!("{sql}, 'x'::text {from}")]).unwrap();
    single_types.pop();
    single.iter_mut().for_each(|row| {
        row.pop();
    });
    assert_eq!(bulk.len(), 2500);
    assert_eq!((types, bulk), (single_types, single));
}

#[test]
fn empty_results_keep_their_column_types() {
    let batches = table(
        &fixture!(),
        &["select amount from cx_odbc_edge where 1 = 0"],
        &[],
    )
    .unwrap();
    assert_eq!(batches.len(), 1);
    let amount = batches[0].column(0).as_primitive::<Decimal128Type>();
    assert_eq!((amount.precision(), amount.scale()), (18, 4));
    assert!(amount.values().is_empty());
}

#[test]
fn partitioning_returns_every_row_once() {
    let url = fixture!();
    let conn = parse_source(&url, None).unwrap();
    for (sql, expected) in [
        (
            "select g as id from generate_series(-7, 30) g",
            (-7..=30).collect(),
        ),
        ("select id from cx_odbc_test where id > 100", vec![]),
        (
            "with q(id) as (values (-1), (-1), (0), (1), (null)) \
             select /* hint */ id from q; -- trailing comment",
            vec![-1, -1, 0, 1],
        ),
    ] {
        for num in 1..=4 {
            let part = PartitionQuery::new(sql, "id", None, None, num);
            let parts = partition(&part, &conn).unwrap();
            let parts: Vec<_> = parts.iter().map(|q| q.as_str()).collect();
            let mut ids: Vec<i64> = values(&url, &parts)
                .unwrap()
                .iter()
                .map(|id| id.parse().unwrap())
                .collect();
            ids.sort_unstable();
            assert_eq!(ids, expected, "{sql} in {num}");
        }
    }
    let part = PartitionQuery::new("select 0.5 as id", "id", None, None, 2);
    assert!(partition(&part, &conn).is_err());
}

#[test]
fn partitioning_rejects_an_unsupported_protocol_before_connecting() {
    let url = "odbc:///?driver=ConnectorX-Nonexistent-Fixture-Driver";
    let mut conn = parse_source(url, None).unwrap();
    conn.set_protocol("csv");
    let sql = "SELECT 1 AS id";
    let rejected = |e| matches!(e, ConnectorXOutError::ProtocolNotSupported { .. });
    assert!(rejected(get_col_range(&conn, sql, "id").unwrap_err()));
    for (min, max) in [(None, None), (Some(0), Some(1))] {
        let q = PartitionQuery::new(sql, "id", min, max, 2);
        assert!(rejected(partition(&q, &conn).unwrap_err()));
    }
    assert!(OdbcSource::new(&format!("{url}&cxprotocol=csv")).is_err());
}

#[test]
fn odbc_protocol_is_unique_and_can_be_overridden() {
    let url = "odbc:///?dsn=fixture&cxprotocol=binary";
    for key in ["cxprotocol", "CXProtocol", "cxpr%6Ftocol"] {
        let duplicate = format!("{url}&{key}=csv");
        assert!(parse_source(&duplicate, None).is_err());
        assert!(OdbcSource::new(&duplicate).is_err());
        let single = format!("odbc:///?dsn=fixture&{key}=csv");
        let parsed = parse_source(&single, None).unwrap();
        assert_eq!(parsed.proto, "csv");
        assert_eq!(parsed.conn.query(), Some("dsn=fixture"));
        assert_eq!(
            parse_source(&single, Some("binary")).unwrap().proto,
            "binary"
        );
    }
}

#[test]
fn explicit_partition_edges_need_no_database() {
    let conn = parse_source("odbc:///?dsn=fixture", None).unwrap();
    let parts = |min, max| {
        let part = PartitionQuery::new("select id from t", "id", Some(min), Some(max), 2);
        partition(&part, &conn)
    };
    let sql = parts(i64::MIN, i64::MIN + 3).unwrap();
    assert!(sql[0].as_str().ends_with(
        "WHERE -9223372036854775808 <= CXTMPTAB_PART.id AND CXTMPTAB_PART.id < -9223372036854775806"
    ));
    assert!(sql[1].as_str().ends_with(
        "WHERE -9223372036854775806 <= CXTMPTAB_PART.id AND CXTMPTAB_PART.id < -9223372036854775804"
    ));
    assert!(parts(1, 0).is_err());
    assert!(parts(i64::MIN, 0).is_err());
    assert!(parts(i64::MAX - 1, i64::MAX).is_err());
}

#[test]
fn partitions_with_other_types_are_errors() {
    let url = fixture!();
    for (first, second) in [
        ("1::int", "1.75::float8"),
        ("1::int", "2.5::numeric(4,1)"),
        ("1::int", "'7'::varchar(4)"),
        ("1.25::numeric(6,2)", "1.5::numeric(6,3)"),
        ("'2024-01-01'::date", "'2024-01-01 12:30:00'::timestamp"),
        ("'a'::varchar(4)", "42::int"),
        ("1", "1, 2"),
    ] {
        let error = read(
            &url,
            &[format!("select {first}"), format!("select {second}")],
        );
        let error = error.expect_err(second);
        assert!(error.contains("must return the same columns"), "{error}");
    }
}

#[test]
fn partitions_may_differ_in_width_and_nullability() {
    let url = fixture!();
    for (first, second, expected) in [
        ("1::int", "3000000000::bigint", ["1", "3000000000"]),
        ("1::smallint", "70000::int", ["1", "70000"]),
        (
            "'a'::varchar(1)",
            "'abcdefgh'::varchar(8)",
            ["a", "abcdefgh"],
        ),
        (
            "id from cx_odbc_test where id = 1",
            "null::int",
            ["1", "NULL"],
        ),
        (
            "null::int",
            "id from cx_odbc_test where id = 1",
            ["1", "NULL"],
        ),
    ] {
        let sql = [format!("select {first}"), format!("select {second}")];
        let sql: Vec<_> = sql.iter().map(String::as_str).collect();
        assert_eq!(values(&url, &sql).unwrap(), expected);
    }
}

#[test]
fn each_query_runs_once() {
    let url = fixture!();
    let next = "select nextval('cx_odbc_execution')";
    let before: i64 = values(&url, &["select last_value from cx_odbc_execution"]).unwrap()[0]
        .parse()
        .unwrap();
    for batches in [
        table(&url, &[next, next], &[]),
        stream(&url, &[next, next], &[]),
    ] {
        assert_eq!(
            batches.unwrap().iter().map(|b| b.num_rows()).sum::<usize>(),
            2
        );
    }
    let after = values(&url, &["select last_value from cx_odbc_execution"]).unwrap();
    assert_eq!(after, [(before + 4).to_string()]);
}

#[test]
fn pre_execution_queries_run_on_every_connection() {
    let url = fixture!();
    let pre = [
        "create temp table cx_marker (id int)".to_string(),
        "insert into cx_marker values (7)".to_string(),
    ];
    let sql = "select id from cx_marker";
    let (_, rows) = read_after(&url, &[sql, sql], &pre).unwrap();
    assert_eq!(rows, [["7"], ["7"]]);
    let error = read_after(&url, &[sql], &["select nope".to_string()]).unwrap_err();
    assert!(error.contains("pre_execution_query[0]"), "{error}");
}

#[test]
fn partitions_count_their_rows() {
    // The first partition already holds the only connection.
    let mut source = OdbcSource::new(&format!("{}&max_connections=1", fixture!())).unwrap();
    source.set_queries(&queries(&["select id from cx_odbc_test"]));
    source.fetch_metadata().unwrap();
    let mut partitions = source.partition().unwrap();
    partitions[0].result_rows().unwrap();
    assert_eq!(partitions[0].nrows(), 2);
}

#[test]
fn changing_the_request_invalidates_the_first_cursor() {
    for change_setup in [false, true] {
        let mut source = OdbcSource::new(&fixture!()).unwrap();
        source.set_queries(&queries(&["select 1 as id"]));
        source.fetch_metadata().unwrap();
        if change_setup {
            source.set_pre_execution_queries(Some(&["select 1\0".into()]));
        } else {
            source.set_queries(&queries(&["select 2\0 as id"]));
        }
        assert!(source.partition().is_err());
    }
}

#[test]
fn metadata_can_be_fetched_again() {
    // The first cursor must not keep the only connection.
    let mut source = OdbcSource::new(&format!("{}&max_connections=1", fixture!())).unwrap();
    source.set_queries(&queries(&["select id from cx_odbc_test"]));
    source.fetch_metadata().unwrap();
    source.fetch_metadata().unwrap();
    assert_eq!(source.names(), ["id"]);
}

#[test]
fn a_failed_partition_ends_the_stream_early() {
    let conn = parse_source(&fixture!(), None).unwrap();
    let sql = [
        "select g from generate_series(1, 2000000) g",
        "select id from missing_fixture",
    ];
    let mut reader = new_record_batch_iter(&conn, None, &queries(&sql), 100, None).unwrap();
    reader.prepare();
    let mut batches = 0;
    let error = loop {
        match reader
            .next_batch()
            .expect("the failure must not look like the end")
        {
            Ok(_) => batches += 1,
            Err(e) => break e.to_string(),
        }
    };
    assert!(error.contains("SQLSTATE 42P01"), "{error}");
    // A single worker only starts the second partition when the first is done.
    let workers = connectorx::thread_pool::install(rayon::current_num_threads);
    assert!(
        workers == 1 || batches < 20_000,
        "read all {batches} batches before the error"
    );
    assert!(reader.next_batch().is_none());
}

#[test]
fn a_lost_connection_is_an_error() {
    // The driver can then not close its handles either, which must not hide the error.
    let url = format!("{}&UseDeclareFetch=1&Fetch=100&fetch_size=100", fixture!());
    let sql = "select g, case when g = 3000 then pg_terminate_backend(pg_backend_pid()) end \
               from generate_series(1, 5000) g";
    // The code depends on whether the driver sees the message or the closed connection first.
    for result in [table(&url, &[sql], &[]), stream(&url, &[sql], &[])] {
        let error = result.unwrap_err();
        assert!(error.contains("SQLSTATE"), "{error}");
    }
}

#[test]
fn queries_time_out() {
    let url = format!("{}&query_timeout_secs=1", fixture!());
    let start = Instant::now();
    assert!(table(&url, &["select 1 from pg_sleep(8)"], &[]).is_err());
    assert!((0.7..5.0).contains(&start.elapsed().as_secs_f64()));
    assert_eq!(values(&url, &["select 1"]).unwrap(), ["1"]);
}

#[test]
fn a_slow_or_closed_reader_does_not_run_the_whole_query_list() {
    let url = format!("{}&max_connections=1", fixture!());
    let next = "select nextval('cx_odbc_ahead') as n";
    let setup = ["create sequence if not exists cx_odbc_ahead".to_string()];
    table(&url, &[next], &setup).unwrap();
    // Read the sequence on this thread, even when the stream occupies the entire pool.
    let issued = || {
        let mut source = OdbcSource::new(&url).unwrap();
        source.set_origin_query(Some(
            "select generate_series(1, last_value) from cx_odbc_ahead".into(),
        ));
        source.result_rows().unwrap().unwrap()
    };
    let before = issued();
    let conn = parse_source(&url, None).unwrap();
    let mut reader = new_record_batch_iter(&conn, None, &queries(&[next; 12]), 10, None).unwrap();
    reader.prepare();
    // One finished batch may wait and one producer may be blocked sending the next.
    let start = Instant::now();
    while issued() < before + 2 {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(issued(), before + 2, "read ahead of the connection limit");
    drop(reader);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(issued(), before + 2, "executed another query after close");
}

#[test]
fn connections_are_limited_and_closed() {
    let url = fixture!();
    let name = "cx_odbc_limit";
    // Counts on this thread: an open stream can occupy the whole thread pool.
    let sessions = || {
        let sql = format!("select pid from pg_stat_activity where application_name = '{name}'");
        let mut source = OdbcSource::new(&url).unwrap();
        source.set_origin_query(Some(sql));
        source.result_rows().unwrap().unwrap()
    };
    let named = |options: &str| {
        let pre = vec![format!("set application_name = '{name}'")];
        (parse_source(&format!("{url}{options}"), None).unwrap(), pre)
    };
    let long = "select g from generate_series(1, 200000) g";

    let (conn, pre) = named("&max_connections=1");
    let mut limited =
        new_record_batch_iter(&conn, None, &queries(&[long; 3]), 10, Some(&pre)).unwrap();
    limited.prepare();
    limited.next_batch().unwrap().unwrap();
    assert_eq!(sessions(), 1);
    drop(limited);

    let (conn, pre) = named("");
    let unread = new_record_batch_iter(&conn, None, &queries(&[long]), 10, Some(&pre)).unwrap();
    drop(unread);
    let failing = queries(&["select 1", "select 1 / 0"]);
    assert!(get_arrow(&conn, None, &failing, Some(&pre)).is_err());

    let start = Instant::now();
    while sessions() > 0 {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "a session was left open"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn errors_do_not_repeat_secrets_or_values() {
    let url = fixture!();
    let secret = "sentinel_5f1c";
    for (url, sql) in [
        (
            url.replace("postgres:", &format!("{secret}:{secret}")),
            "select 1".to_string(),
        ),
        (url.clone(), format!("select '{secret}'::int")),
        (url.clone(), format!("select {secret}")),
        (url.clone(), format!("select '{secret}'::numeric(5,2)")),
    ] {
        let error = read(&url, &[&sql]).unwrap_err();
        assert!(
            error.contains("SQLSTATE") && !error.contains(secret),
            "{error}"
        );
    }
}

#[test]
fn a_failed_fetch_does_not_start_waiting_partitions() {
    let url = format!("{}&max_connections=1&fetch_size=128", fixture!());
    // A separate sequence keeps this test independent of each_query_runs_once.
    // nextval is observable even if the driver rolls the query back.
    let marker = "select nextval('cx_odbc_waiter')::numeric(18,0) as x";
    let setup = ["create sequence if not exists cx_odbc_waiter".to_string()];
    table(&url, &[marker], &setup).unwrap();
    let last = || values(&url, &["select last_value from cx_odbc_waiter"]).unwrap();
    let before = last();

    // The metadata cursor holds the only permit. Several good fetches and a
    // bounded stream give the other worker time to wait before conversion fails.
    let first = "select (case when g = 1025 then 'NaN'::numeric else g end)::numeric(18,0) as x \
                 from generate_series(1, 1025) g";
    let sql = [first, marker];
    let conn = parse_source(&url, None).unwrap();
    let mut reader = new_record_batch_iter(&conn, None, &queries(&sql), 1, None).unwrap();
    reader.prepare();
    for _ in 0..1024 {
        assert_eq!(reader.next_batch().unwrap().unwrap().num_rows(), 1);
    }
    let error = reader.next_batch().unwrap().unwrap_err().to_string();
    assert!(error.contains("column \"x\""), "{error}");
    // The call after the error joins all producers, so the check cannot race them.
    assert!(reader.next_batch().is_none());
    assert_eq!(last(), before, "stream executed the waiting query");

    let error = table(&url, &sql, &[]).unwrap_err();
    assert!(error.contains("column \"x\""), "{error}");
    assert_eq!(last(), before, "table executed the waiting query");
}

#[test]
fn abandoning_a_partial_read_prevents_later_queries() {
    let url = format!("{}&max_connections=1&fetch_size=1", fixture!());
    let mut source = OdbcSource::new(&url).unwrap();
    source.set_queries(&queries(&[
        "select 1 as x union all select 2",
        "select 3 as x",
    ]));
    source.fetch_metadata().unwrap();
    let mut partitions = source.partition().unwrap();
    let mut first = partitions[0].parser().unwrap();
    assert_eq!(first.fetch_next().unwrap(), (1, false));
    drop(first);
    assert!(partitions[1].parser().is_err());
}

#[test]
fn fetching_again_keeps_rows_that_were_not_read() {
    let url = format!("{}&max_connections=1", fixture!());
    // The second query has a column without a usable length, which is read value by value.
    for column in ["g::bigint", "repeat('a', g::int)::text"] {
        for fetch_size in [1, 2, 3, 10] {
            let mut source = OdbcSource::new(&format!("{url}&fetch_size={fetch_size}")).unwrap();
            let sql = format!("select g::bigint as x, {column} as y from generate_series(1, 5) g");
            source.set_queries(&queries(&[sql.as_str(), sql.as_str()]));
            source.fetch_metadata().unwrap();
            let mut partitions = source.partition().unwrap();
            let mut parser = partitions[0].parser().unwrap();
            let mut rows = vec![];
            // Read one row after each fetch.
            loop {
                let (n, last) = parser.fetch_next().unwrap();
                if n > 0 {
                    let x: Option<i64> = parser.produce().unwrap();
                    match column {
                        "g::bigint" => {
                            let y: Option<i64> = parser.produce().unwrap();
                            assert_eq!(x, y);
                        }
                        _ => {
                            let y: Option<&str> = parser.produce().unwrap();
                            assert_eq!(x, y.map(|y| y.len() as i64));
                        }
                    }
                    rows.extend(x);
                } else if last {
                    break;
                }
            }
            assert_eq!(rows, [1, 2, 3, 4, 5], "{column}, fetch_size={fetch_size}");
            assert_eq!(parser.fetch_next().unwrap(), (0, true));
            // The partition is complete, so the next one may start.
            drop(parser);
            partitions[1].parser().unwrap();
        }
    }
}

#[test]
fn a_failed_open_preserves_the_driver_error_for_waiters() {
    let url = format!("{}&max_connections=1", fixture!());
    let mut source = OdbcSource::new(&url).unwrap();
    source.set_queries(&queries(&[
        "select 1 as x where false",
        "select x from missing_fixture",
        "select 3 as x",
    ]));
    source.fetch_metadata().unwrap();
    let mut partitions = source.partition().unwrap();
    assert_eq!(
        partitions[0].parser().unwrap().fetch_next().unwrap(),
        (0, true)
    );
    let original = partitions[1].parser().err().unwrap().to_string();
    assert!(original.contains("SQLSTATE 42P01"), "{original}");
    assert_eq!(partitions[2].parser().err().unwrap().to_string(), original);
}

/// Read with `odbc_fake_driver.c` after any queries that `;` separates from the last one, in a process of its own to see everything that it prints.
#[cfg(unix)]
fn fake_driver(sql: &str) -> String {
    use std::process::Command;
    static BUILD: std::sync::Once = std::sync::Once::new();
    let driver = concat!(env!("CARGO_TARGET_TMPDIR"), "/libodbc_fake_driver.so");
    BUILD.call_once(|| {
        let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/odbc_fake_driver.c");
        let built = Command::new("cc")
            .args(["-shared", "-fPIC", "-o", driver, source])
            .status();
        assert!(built.unwrap().success());
    });
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "fake_driver_process", "--nocapture"])
        .env("CONNECTORX_FAKE_ODBC", driver)
        .env("CONNECTORX_FAKE_SQL", sql)
        .output()
        .unwrap();
    String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned()
}

#[test]
#[cfg(unix)]
fn fake_driver_process() {
    let (Ok(driver), Ok(sql)) = (
        std::env::var("CONNECTORX_FAKE_ODBC"),
        std::env::var("CONNECTORX_FAKE_SQL"),
    ) else {
        return;
    };
    let url = format!("odbc:///?driver={}", driver.replace('/', "%2F"));
    let mut pre: Vec<String> = sql.split(';').map(str::to_owned).collect();
    let sql = pre.pop().unwrap();
    match read_after(&url, &[sql], &pre).map(|(_, rows)| rows.concat()) {
        Ok(v) if v == [format!("x{}", "é".repeat(300))] => println!("READ exact"),
        other => println!("READ {other:?}"),
    }
}

#[test]
#[cfg(unix)]
fn chunks_may_end_before_a_split_character() {
    for sql in ["known", "no_total", "whole_chars"] {
        let output = fake_driver(sql);
        assert!(output.contains("READ exact"), "{sql}: {output}");
    }
    // Zeros up to the end of the buffer can be padding or data.
    let output = fake_driver("padded");
    assert!(output.contains("READ Err(\"cannot tell"), "{output}");
    // More is missing than a character that did not fit.
    let output = fake_driver("short_chunk");
    assert!(
        output.contains("READ Err(\"inconsistent length"),
        "{output}"
    );
}

#[test]
#[cfg(unix)]
fn a_failed_disconnect_prints_no_driver_message() {
    for (sql, result) in [
        ("disconnect", "READ exact"),
        ("disconnect late_error", "READ Err("),
        ("disconnect exec_error", "READ Err("),
        (
            "disconnect exec_error;value",
            "READ Err(\"pre_execution_query[0]",
        ),
    ] {
        let output = fake_driver(sql);
        assert!(output.contains(result), "{output}");
        for unexpected in ["sentinel", "panicked"] {
            assert!(!output.contains(unexpected), "{output}");
        }
    }
}

#[test]
#[cfg(unix)]
fn results_after_the_first_are_not_ignored() {
    for (sql, result) in [
        (
            "another_result",
            "READ Err(\"ODBC query returned more than one result set",
        ),
        (
            "late_error",
            "READ Err(\"ODBC driver error (SQLSTATE HY000, native code 7)",
        ),
        // A driver can report success although a later statement failed.
        (
            "row_count_error",
            "READ Err(\"ODBC driver error (SQLSTATE HY000, native code 7)",
        ),
        (
            "row_count_mixed",
            "READ Err(\"ODBC driver error (SQLSTATE HY000, native code 7)",
        ),
        (
            "fetch_error",
            "READ Err(\"ODBC driver error (SQLSTATE HY000, native code 7)",
        ),
        // None of these hides any rows.
        ("row_count", "READ exact"),
        ("row_count_warning", "READ exact"),
        ("fetch_warning", "READ exact"),
        ("no_function", "READ exact"),
        // Setup statements can return anything, but must not fail.
        (
            "late_error;value",
            "READ Err(\"pre_execution_query[0]: ODBC driver error (SQLSTATE HY000, native code 7)",
        ),
        (
            "row_count_error;value",
            "READ Err(\"pre_execution_query[0]: ODBC driver error (SQLSTATE HY000, native code 7)",
        ),
        ("row_count_warning;value", "READ exact"),
        ("another_result;value", "READ exact"),
        ("no_function;value", "READ exact"),
    ] {
        let output = fake_driver(sql);
        assert!(output.contains(result), "{sql}: {output}");
    }
}

#[test]
fn a_query_with_several_result_sets_is_an_error() {
    let url = fixture!();
    for options in ["", "&fetch_size=1"] {
        let url = format!("{url}{options}");
        let error = values(&url, &["select 1 as x; select 2 as x"]).unwrap_err();
        assert!(error.contains("more than one result set"), "{error}");
        let setting = "select 1 as x; set application_name = 'cx'";
        assert_eq!(values(&url, &[setting]).unwrap(), ["1"]);
    }
}
