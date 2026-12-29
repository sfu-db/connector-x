//! `connect_timeout` bounds how long a source waits for its connections (#710, #656).
//!
//! Each test points a source at a local socket that accepts connections but never answers, so
//! every connect hangs until the timeout. No database server is needed.
#![cfg(feature = "dst_arrow")]

use connectorx::{get_arrow::get_arrow, source_router::SourceConn, sql::CXQuery};
use std::convert::TryFrom;
use std::net::TcpListener;
use std::time::{Duration, Instant};

/// Read `SELECT 1` from `url` (with `{port}` replaced by a silent server's port) and return the
/// error, checking it came well before the pools' default 30 s timeout.
#[allow(dead_code)]
fn error_from_silent_server(url: &str) -> String {
    // The kernel completes the TCP handshake for the listen backlog; nothing ever replies.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = url.replace("{port}", &listener.local_addr().unwrap().port().to_string());
    let conn = SourceConn::try_from(url.as_str()).unwrap();
    let start = Instant::now();
    let result = get_arrow(&conn, None, &[CXQuery::naked("SELECT 1")], None);
    let elapsed = start.elapsed();
    let Err(err) = result else {
        panic!("a server that never answers can't be read from");
    };
    assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}: {err}");
    err.to_string()
}

#[test]
#[cfg(feature = "src_postgres")]
fn postgres() {
    let err = error_from_silent_server(
        "postgresql://u:p@127.0.0.1:{port}/db?sslmode=disable&connect_timeout=1",
    );
    assert!(err.contains("timed out"), "{err}");
}

#[test]
#[cfg(feature = "src_postgres")]
fn postgres_rejects_an_invalid_timeout() {
    let conn = SourceConn::try_from("postgresql://u:p@127.0.0.1:1/db?connect_timeout=-1").unwrap();
    let Err(err) = get_arrow(&conn, None, &[CXQuery::naked("SELECT 1")], None) else {
        panic!("connect_timeout=-1 should be rejected");
    };
    assert!(err.to_string().contains("connect_timeout"), "{err}");
}

#[test]
#[cfg(feature = "src_mysql")]
fn mysql() {
    let err = error_from_silent_server("mysql://u:p@127.0.0.1:{port}/db?connect_timeout=1");
    assert!(err.contains("timed out"), "{err}");
}

#[test]
#[cfg(any(feature = "src_mssql_tiberius", feature = "src_mssql_tds"))]
fn mssql() {
    let err = error_from_silent_server("mssql://u:p@127.0.0.1:{port}/db?connect_timeout=1");
    assert!(err.contains("connect_timeout"), "{err}");
}
