// End-to-end tests for the SQLite source. SQLite is embedded, so unlike the
// other sources these need no server or container: each test writes a small
// database file to the temp directory and reads it back through the public
// entry points (`get_arrow`, `new_record_batch_iter`, `partition`).

use super::*;
use crate::get_arrow::{get_arrow, new_record_batch_iter};
use crate::partition::{partition, PartitionQuery};
use crate::source_router::SourceConn;
use arrow::array::{Array, AsArray};
use arrow::datatypes::{DataType, Date32Type, Float64Type, Int64Type, TimeUnit};
use arrow::record_batch::RecordBatch;
use rusqlite::Connection;
use std::path::PathBuf;

/// A database file that is removed when the test ends.
struct TempDb(PathBuf);

impl TempDb {
    fn new(name: &str, sql: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "connectorx_sqlite_{}_{}.db",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        TempDb(path)
    }

    fn conn(&self) -> SourceConn {
        // Percent-encode the path, as the Python ConnectionUrl helper does: a raw
        // Windows path (`C:\Users\...`) does not survive URL parsing.
        let path = urlencoding::encode(&self.path()).into_owned();
        SourceConn::try_from(format!("sqlite://{}", path).as_str()).unwrap()
    }

    fn path(&self) -> String {
        self.0.display().to_string()
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

const TYPED: &str = "
CREATE TABLE t (
    id INTEGER, i4 INT4, i2 INT2, flag BOOLEAN, name TEXT, score REAL,
    d DATE, tm TIME, ts DATETIME, raw BLOB
);
INSERT INTO t VALUES
    (1, 10, 100, 1, 'a', 0.5, '2020-01-02', '03:04:05', '2020-01-02 03:04:05', x'0102'),
    (2, 20, 200, 0, 'b', 1.5, '1970-01-01', '00:00:01', '1970-01-01 00:00:00', x''),
    (3, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
    (4, 40, 400, 1, 'd', -2.0, '2021-12-31', '23:59:59', '2021-12-31 23:59:59', x'ff');
";

fn all(batches: &[RecordBatch]) -> RecordBatch {
    arrow::compute::concat_batches(&batches[0].schema(), batches).unwrap()
}

fn read(db: &TempDb, queries: &[&str]) -> RecordBatch {
    let queries: Vec<CXQuery<String>> = queries.iter().map(|q| CXQuery::naked(*q)).collect();
    let batches = get_arrow(&db.conn(), None, &queries, None)
        .unwrap()
        .arrow()
        .unwrap();
    all(&batches)
}

#[test]
fn reads_every_declared_type() {
    let db = TempDb::new("typed", TYPED);
    let rb = read(&db, &["SELECT * FROM t ORDER BY id"]);
    assert_eq!(rb.num_rows(), 4);

    let types: Vec<_> = rb
        .schema()
        .fields()
        .iter()
        .map(|f| f.data_type().clone())
        .collect();
    assert_eq!(
        types,
        vec![
            DataType::Int64,
            DataType::Int64, // INT4 -> Int4 -> widened to Int64
            DataType::Int64, // INT2 -> Int2 -> widened to Int64
            DataType::Boolean,
            DataType::Utf8,
            DataType::Float64,
            DataType::Date32,
            DataType::Time64(TimeUnit::Microsecond),
            DataType::Timestamp(TimeUnit::Microsecond, None),
            DataType::LargeBinary,
        ]
    );
    // Declared types are always nullable.
    assert!(rb.schema().fields().iter().all(|f| f.is_nullable()));

    assert_eq!(rb.column(1).as_primitive::<Int64Type>().value(1), 20);
    assert_eq!(rb.column(2).as_primitive::<Int64Type>().value(3), 400);
    assert!(rb.column(3).as_boolean().value(0));
    assert!(!rb.column(3).as_boolean().value(1));
    assert_eq!(rb.column(4).as_string::<i32>().value(3), "d");
    assert_eq!(rb.column(5).as_primitive::<Float64Type>().value(3), -2.0);
    assert_eq!(rb.column(6).as_primitive::<Date32Type>().value(1), 0);
    assert_eq!(
        rb.column(7)
            .as_any()
            .downcast_ref::<arrow::array::Time64MicrosecondArray>()
            .unwrap()
            .value(1),
        1_000_000
    );
    assert_eq!(
        rb.column(8)
            .as_any()
            .downcast_ref::<arrow::array::TimestampMicrosecondArray>()
            .unwrap()
            .value(1),
        0
    );
    assert_eq!(rb.column(9).as_binary::<i64>().value(0), &[1, 2]);
    // Row 3 is NULL in every column but id.
    for c in 1..rb.num_columns() {
        assert!(rb.column(c).is_null(2), "column {c}");
    }
}

#[test]
fn infers_undeclared_types_from_the_first_row() {
    let db = TempDb::new("infer", TYPED);
    // Expressions have no declared type: fetch_metadata falls back to LIMIT 1.
    let rb = read(
        &db,
        &["SELECT id * 2 AS dbl, name || '!' AS bang, score + 1 AS s1 FROM t WHERE id < 3"],
    );
    let types: Vec<_> = rb
        .schema()
        .fields()
        .iter()
        .map(|f| f.data_type().clone())
        .collect();
    assert_eq!(
        types,
        vec![DataType::Int64, DataType::Utf8, DataType::Float64]
    );
    assert_eq!(rb.column(0).as_primitive::<Int64Type>().values(), &[2, 4]);
    assert_eq!(rb.column(1).as_string::<i32>().value(1), "b!");
}

#[test]
fn undeclared_column_that_is_null_in_every_partition_is_an_error() {
    let db = TempDb::new("allnull", TYPED);
    let queries = [CXQuery::naked("SELECT NULL AS n FROM t")];
    let Err(err) = get_arrow(&db.conn(), None, &queries, None) else {
        panic!("expected an error");
    };
    assert!(err.to_string().contains("infer type from null"), "{err}");
}

#[test]
fn undeclared_column_of_an_empty_result_defaults_to_text() {
    let db = TempDb::new("empty", TYPED);
    let rb = read(&db, &["SELECT id + 1 AS x FROM t WHERE id > 100"]);
    assert_eq!(rb.num_rows(), 0);
    assert_eq!(rb.schema().field(0).data_type(), &DataType::Utf8);
}

#[test]
fn partitions_on_an_integer_column() {
    let db = TempDb::new("partition", TYPED);
    let conn = db.conn();
    // min/max come from the table (sqlite_get_partition_range).
    let part = PartitionQuery::new("SELECT id, name FROM t", "id", None, None, 2);
    let queries = partition(&part, &conn).unwrap();
    assert_eq!(queries.len(), 2);
    assert!(queries[0].as_str().contains("id"));

    let batches = get_arrow(&conn, Some("SELECT id, name FROM t".into()), &queries, None)
        .unwrap()
        .arrow()
        .unwrap();
    let mut ids: Vec<i64> = batches
        .iter()
        .flat_map(|b| b.column(0).as_primitive::<Int64Type>().values().to_vec())
        .collect();
    ids.sort();
    assert_eq!(ids, vec![1, 2, 3, 4]);
}

/// The partition range covers the rows that ORDER BY and LIMIT select, not any two rows (#486).
#[test]
fn partitions_a_query_with_order_by_and_limit() {
    let db = TempDb::new("partition_limit", TYPED);
    let conn = db.conn();
    let sql = "SELECT id FROM t ORDER BY id DESC LIMIT 2";
    assert_eq!(
        crate::partition::get_col_range(&conn, sql, "id").unwrap(),
        (3, 4)
    );

    for num in [1, 2] {
        let part = PartitionQuery::new(sql, "id", None, None, num);
        let queries = partition(&part, &conn).unwrap();
        let batches = get_arrow(&conn, Some(sql.into()), &queries, None)
            .unwrap()
            .arrow()
            .unwrap();
        let mut ids = all(&batches)
            .column(0)
            .as_primitive::<Int64Type>()
            .values()
            .to_vec();
        ids.sort();
        assert_eq!(ids, [3, 4], "{num} partitions");
    }
}

#[test]
fn partition_range_rounds_real_columns_and_rejects_text() {
    let db = TempDb::new("range", TYPED);
    let conn = db.conn();
    let range = crate::partition::get_col_range(&conn, "SELECT * FROM t", "score").unwrap();
    assert_eq!(range, (-2, 1));
    let empty =
        crate::partition::get_col_range(&conn, "SELECT * FROM t WHERE id > 100", "id").unwrap();
    assert_eq!(empty, (0, 0));
    let err = crate::partition::get_col_range(&conn, "SELECT * FROM t", "name").unwrap_err();
    assert!(err.to_string().contains("integer columns"), "{err}");
}

#[test]
fn streams_batches() {
    let db = TempDb::new("stream", TYPED);
    let queries = [
        CXQuery::naked("SELECT id, name FROM t WHERE id <= 2"),
        CXQuery::naked("SELECT id, name FROM t WHERE id > 2"),
    ];
    let mut it = new_record_batch_iter(&db.conn(), None, &queries, 1, None).unwrap();
    let (empty, names) = it.get_schema();
    assert_eq!(empty.num_columns(), 2);
    assert_eq!(names, &["id".to_string(), "name".to_string()]);
    it.prepare();
    let mut rows = 0;
    while let Some(b) = it.next_batch() {
        rows += b.unwrap().num_rows();
    }
    assert_eq!(rows, 4);
}

#[test]
fn source_reports_row_count_of_the_origin_query() {
    let db = TempDb::new("count", TYPED);
    let mut src = SQLiteSource::new(&db.path(), 1).unwrap();
    assert_eq!(src.result_rows().unwrap(), None);
    src.set_origin_query(Some("SELECT * FROM t WHERE id > 1".into()));
    assert_eq!(src.result_rows().unwrap(), Some(3));

    src.set_queries(&[CXQuery::naked("SELECT id FROM t")]);
    src.fetch_metadata().unwrap();
    let mut parts = src.partition().unwrap();
    parts[0].result_rows().unwrap();
    assert_eq!(parts[0].nrows(), 4);
    assert_eq!(parts[0].ncols(), 1);
}

#[test]
fn only_row_major_is_supported() {
    let db = TempDb::new("order", TYPED);
    let mut src = SQLiteSource::new(&db.path(), 1).unwrap();
    assert!(src.set_data_order(DataOrder::RowMajor).is_ok());
    assert!(src.set_data_order(DataOrder::ColumnMajor).is_err());
}

// A Windows path must survive the trip through `SourceConn` (a `url::Url`)
// when it is percent-encoded, and the `[9..]` slice that get_arrow/partition
// take must decode back to it. A raw `C:\...` path does not survive parsing.
#[test]
fn percent_encoded_windows_path_round_trips_through_the_url() {
    let path = r"C:\Users\RUNNER~1\AppData\Local\Temp\cx test.db";
    let encoded = urlencoding::encode(path);
    let conn = SourceConn::try_from(format!("sqlite://{}", encoded).as_str()).unwrap();
    let decoded = urlencoding::decode(&conn.conn.as_str()[9..]).unwrap();
    assert_eq!(decoded, path);
}

/// A column declared `TEXT` that holds BLOB values (#439): bytes that are valid UTF-8 are read
/// as text; other bytes are an error that names the column.
#[test]
fn text_column_with_blob_values() {
    let db = TempDb::new(
        "text_blob",
        "CREATE TABLE oc (id INTEGER, raw_metadata TEXT);
         INSERT INTO oc VALUES
             (1, CAST('{\"a\": 1}' AS BLOB)),
             (2, 'plain text'),
             (3, NULL),
             (4, x'e7b981e9ab94');",
    );
    let rb = read(&db, &["SELECT * FROM oc ORDER BY id"]);
    assert_eq!(rb.schema().field(1).data_type(), &DataType::Utf8);
    let col = rb.column(1).as_string::<i32>();
    assert_eq!(col.value(0), "{\"a\": 1}");
    assert_eq!(col.value(1), "plain text");
    assert!(col.is_null(2));
    assert_eq!(col.value(3), "繁體");

    let db = TempDb::new(
        "text_bad_blob",
        "CREATE TABLE oc (id INTEGER, raw_metadata TEXT);
         INSERT INTO oc VALUES (1, 'ok'), (2, x'ff00');",
    );
    let err = get_arrow(
        &db.conn(),
        None,
        &[CXQuery::naked("SELECT * FROM oc ORDER BY id")],
        None,
    )
    .err()
    .expect("bytes that are not UTF-8 can't be text")
    .to_string();
    assert!(err.contains("raw_metadata"), "{err}");
    assert!(err.contains("CAST(raw_metadata AS BLOB)"), "{err}");

    // The suggested cast reads the same value as binary.
    let rb = read(
        &db,
        &["SELECT id, CAST(raw_metadata AS BLOB) AS raw FROM oc ORDER BY id"],
    );
    assert_eq!(rb.column(1).as_binary::<i64>().value(1), &[0xff, 0x00]);
}

/// SQLite stores 5.00 in a DECIMAL column as the INTEGER 5, so the first value doesn't tell
/// whether a DECIMAL or NUMERIC column has fractions.
#[test]
fn decimal_columns_with_fractions_are_floats() {
    let db = TempDb::new(
        "decimal",
        "CREATE TABLE items (
             id NUMERIC, price DECIMAL(10, 2), rate numeric, units DECIMAL(10, 2), day NUMERIC
         );
         INSERT INTO items VALUES
             (9007199254740993, 5.00, NULL, 3, '2020-01-02'),
             (2, 6.00, 1, NULL, '2020-01-03'),
             (3, NULL, 2, 4.00, NULL),
             (4, 5.50, 0.25, 5, 5);",
    );
    let floats = |rb: &RecordBatch, col: usize| -> Vec<Option<f64>> {
        rb.column(col)
            .as_primitive::<Float64Type>()
            .iter()
            .collect()
    };

    // The fraction is in the last row, or in the last partition.
    for queries in [
        vec!["SELECT * FROM items"],
        vec![
            "SELECT * FROM items WHERE rowid < 3",
            "SELECT * FROM items WHERE rowid > 100",
            "SELECT * FROM items WHERE rowid >= 3",
        ],
    ] {
        let rb = read(&db, &queries);
        assert_eq!(floats(&rb, 1), [Some(5.0), Some(6.0), None, Some(5.5)]);
        assert_eq!(floats(&rb, 2), [None, Some(1.0), Some(2.0), Some(0.25)]);
        // Only whole numbers: an integer column, with all its digits.
        let ids = rb.column(0).as_primitive::<Int64Type>();
        assert_eq!(ids.values(), &[9007199254740993, 2, 3, 4]);
        let units = rb.column(3).as_primitive::<Int64Type>();
        assert_eq!(
            units.iter().collect::<Vec<_>>(),
            [Some(3), None, Some(4), Some(5)]
        );
        // The first value is text.
        assert_eq!(rb.column(4).as_string::<i32>().value(0), "2020-01-02");
    }
}

/// A JSON column is read as text, even when every value is NULL (#488), and
/// numbers stored in it come back as their text.
#[test]
fn json_columns_are_text() {
    let db = TempDb::new(
        "json",
        "CREATE TABLE records (name TEXT, access_list JSON, doc JSON);
         INSERT INTO records VALUES
             ('hi', NULL, '{\"a\": [1, 2]}'),
             ('bye', NULL, 5),
             ('yes', NULL, 1.5),
             ('no', NULL, NULL);",
    );
    let rb = read(&db, &["SELECT * FROM records"]);
    assert_eq!(rb.schema().field(1).data_type(), &DataType::Utf8);
    assert_eq!(rb.schema().field(2).data_type(), &DataType::Utf8);
    assert_eq!(rb.column(1).null_count(), 4);
    let doc = rb.column(2).as_string::<i32>();
    assert_eq!(doc.value(0), "{\"a\": [1, 2]}");
    assert_eq!(doc.value(1), "5");
    assert_eq!(doc.value(2), "1.5");
    assert!(doc.is_null(3));
}

#[test]
fn connect_timeout_is_split_off_the_path() {
    let split = |conn| {
        let (path, timeout) = split_connect_timeout(conn).unwrap();
        (path.into_owned(), timeout.map(|t| t.as_secs()))
    };
    assert_eq!(split("/tmp/db.sqlite"), ("/tmp/db.sqlite".into(), None));
    assert_eq!(
        split("/tmp/db.sqlite?connect_timeout=5"),
        ("/tmp/db.sqlite".into(), Some(5))
    );
    assert_eq!(
        split("/tmp/db.sqlite?a=1&connect_timeout=5&b"),
        ("/tmp/db.sqlite?a=1&b".into(), Some(5))
    );
    // Without the parameter, the string is left alone.
    assert_eq!(split("/tmp/db?x=1"), ("/tmp/db?x=1".into(), None));
    // 0 means "not set", as in libpq: the parameter is still taken off the path.
    assert_eq!(
        split("/tmp/db.sqlite?connect_timeout=0"),
        ("/tmp/db.sqlite".into(), None)
    );
    for value in ["-3", "2.5"] {
        let err = split_connect_timeout(&format!("db.sqlite?connect_timeout={value}"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("connect_timeout"), "{value}: {err}");
    }
}

/// `connect_timeout` is not part of the file name, in a read or in partitioning.
#[test]
fn reads_with_connect_timeout() {
    let db = TempDb::new(
        "connect_timeout",
        "CREATE TABLE t (id INTEGER, name TEXT); INSERT INTO t VALUES (1, 'a'), (2, 'b');",
    );
    let path = urlencoding::encode(&db.path()).into_owned();
    let conn = SourceConn::try_from(format!("sqlite://{path}?connect_timeout=5").as_str()).unwrap();
    let part = PartitionQuery::new("SELECT id, name FROM t", "id", None, None, 2);
    let queries = partition(&part, &conn).unwrap();
    let batches = get_arrow(&conn, Some("SELECT id, name FROM t".into()), &queries, None)
        .unwrap()
        .arrow()
        .unwrap();
    assert_eq!(all(&batches).num_rows(), 2);
}

/// A database that can't be opened fails after `connect_timeout`, not r2d2's default 30 s of
/// retries, and the error says why it couldn't be opened (#710).
#[test]
fn connect_timeout_bounds_the_wait_for_a_connection() {
    let path = std::env::temp_dir().join("connectorx_no_such_dir/db.sqlite");
    let path = urlencoding::encode(&path.display().to_string()).into_owned();
    let conn = SourceConn::try_from(format!("sqlite://{path}?connect_timeout=1").as_str()).unwrap();
    let queries = [CXQuery::naked("SELECT 1")];
    let start = std::time::Instant::now();
    let Err(err) = get_arrow(&conn, None, &queries, None) else {
        panic!("opening a file in a missing directory should fail");
    };
    let elapsed = start.elapsed();
    assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
    let err = err.to_string();
    assert!(err.contains("timed out waiting for connection"), "{err}");
    assert!(err.contains("unable to open database file"), "{err}");
}
