#![cfg(all(feature = "src_odbc", feature = "dst_arrow"))]
//! The live tests need the database that `scripts/odbc_postgres.py` starts.

use connectorx::{
    params::{bind_params, SqlParam},
    partition::{get_col_range, partition, PartitionQuery},
    prelude::*,
    sources::{
        odbc::{odbc_conn_string, OdbcSource},
        PartitionParser, Source, SourcePartition,
    },
    sql::CXQuery,
};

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
fn partitioning_uses_exact_integer_bounds() {
    let conn = parse_source(&fixture!(), None).unwrap();
    let sql = "select g as id from generate_series(-7, 30) g";
    assert_eq!(get_col_range(&conn, sql, "id").unwrap(), (-7, 30));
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
