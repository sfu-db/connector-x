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

// Columns whose declared type connectorx does not map (JSON, NUMERIC, MONEY)
// take their type from the values, unless every sampled value is NULL.
const UNMAPPED: &str = "
CREATE TABLE records (name TEXT, access_list JSON);
INSERT INTO records (name) VALUES ('hi'), ('bye'), ('yes'), ('no');
CREATE TABLE late (id INTEGER, v JSON);
INSERT INTO late VALUES (1, NULL), (2, '[1, 2]');
CREATE TABLE nulls (id INTEGER, n NUMERIC, s MONEY);
INSERT INTO nulls (id) VALUES (1), (2);
CREATE TABLE valued (id INTEGER, n NUMERIC, s MONEY);
INSERT INTO valued VALUES (1, 7, 'x');
CREATE TABLE sparse (id INTEGER, v NUMERIC);
INSERT INTO sparse VALUES (1, NULL), (2, 5), (3, 0.5);
CREATE TABLE mixed (id INTEGER, v JSON);
INSERT INTO mixed VALUES (1, NULL), (2, 7), (3, 0.5), (4, x'ff'), (5, 'ok');
CREATE TABLE all_null (id INTEGER, v JSON);
INSERT INTO all_null (id) VALUES (1), (2), (3), (4);
CREATE TABLE late_parts (id INTEGER, v JSON);
INSERT INTO late_parts VALUES (1, NULL), (2, '[1]'), (3, NULL), (4, '[3]');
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
fn declared_but_unmapped_column_that_is_always_null_defaults_to_text() {
    // Issue #488: a JSON column that is NULL in every row.
    let db = TempDb::new("always_null", UNMAPPED);
    let rb = read(&db, &["SELECT * FROM records"]);
    assert_eq!(rb.num_rows(), 4);
    assert_eq!(rb.schema().field(1).data_type(), &DataType::Utf8);
    assert!(rb.schema().field(1).is_nullable());
    assert_eq!(rb.column(1).null_count(), 4);
}

#[test]
fn every_unmapped_declared_type_that_is_always_null_defaults_to_text() {
    let db = TempDb::new("unmapped_null", UNMAPPED);
    let rb = read(&db, &["SELECT * FROM nulls"]);
    assert_eq!(rb.num_rows(), 2);
    for c in 1..rb.num_columns() {
        assert_eq!(
            rb.schema().field(c).data_type(),
            &DataType::Utf8,
            "column {c}"
        );
        assert_eq!(rb.column(c).null_count(), 2, "column {c}");
    }
}

#[test]
fn declared_but_unmapped_column_null_in_the_first_row_is_text() {
    let db = TempDb::new("first_row_null", UNMAPPED);
    let rb = read(&db, &["SELECT id, v FROM late ORDER BY id"]);
    assert_eq!(rb.schema().field(1).data_type(), &DataType::Utf8);
    assert!(rb.column(1).is_null(0));
    assert_eq!(rb.column(1).as_string::<i32>().value(1), "[1, 2]");
}

#[test]
fn declared_but_unmapped_column_still_infers_its_type_from_values() {
    let db = TempDb::new("valued", UNMAPPED);
    let rb = read(&db, &["SELECT n, s FROM valued"]);
    assert_eq!(rb.schema().field(0).data_type(), &DataType::Int64);
    assert_eq!(rb.schema().field(1).data_type(), &DataType::Utf8);
}

#[test]
fn a_later_partition_still_infers_the_type_of_an_unmapped_column() {
    let db = TempDb::new("later_partition", UNMAPPED);
    let queries = [
        CXQuery::naked("SELECT id, v FROM sparse WHERE id = 1"),
        CXQuery::naked("SELECT id, v FROM sparse WHERE id = 2"),
    ];
    let batches = get_arrow(&db.conn(), None, &queries, None)
        .unwrap()
        .arrow()
        .unwrap();
    let rb = all(&batches);
    assert_eq!(rb.schema().field(1).data_type(), &DataType::Int64);
    assert_eq!(rb.column(1).null_count(), 1);
    // Partitions finish in any order, so check each value against its id.
    let mut null_ids = Vec::new();
    let mut valued_ids = Vec::new();
    for row in 0..rb.num_rows() {
        let id = rb.column(0).as_primitive::<Int64Type>().value(row);
        if rb.column(1).is_null(row) {
            null_ids.push(id);
        } else {
            assert_eq!(rb.column(1).as_primitive::<Int64Type>().value(row), 5);
            valued_ids.push(id);
        }
    }
    null_ids.sort();
    valued_ids.sort();
    assert_eq!(null_ids, vec![1]);
    assert_eq!(valued_ids, vec![2]);
}

#[test]
fn all_null_json_column_over_two_partitions_defaults_to_text() {
    // Each partition samples a NULL first row, so no partition can type the
    // column from its values.
    let db = TempDb::new("all_null_parts", UNMAPPED);
    let queries = [
        CXQuery::naked("SELECT id, v FROM all_null WHERE id <= 2 ORDER BY id"),
        CXQuery::naked("SELECT id, v FROM all_null WHERE id > 2 ORDER BY id"),
    ];
    let batches = get_arrow(&db.conn(), None, &queries, None)
        .unwrap()
        .arrow()
        .unwrap();
    let rb = all(&batches);
    assert_eq!(rb.num_rows(), 4);
    assert_eq!(rb.schema().field(1).data_type(), &DataType::Utf8);
    assert!(rb.schema().field(1).is_nullable());
    assert_eq!(rb.column(1).null_count(), 4);
}

#[test]
fn json_column_null_in_the_first_row_of_each_partition_is_text() {
    let db = TempDb::new("first_row_null_parts", UNMAPPED);
    let queries = [
        CXQuery::naked("SELECT id, v FROM late_parts WHERE id <= 2 ORDER BY id"),
        CXQuery::naked("SELECT id, v FROM late_parts WHERE id > 2 ORDER BY id"),
    ];
    let batches = get_arrow(&db.conn(), None, &queries, None)
        .unwrap()
        .arrow()
        .unwrap();
    let rb = all(&batches);
    assert_eq!(rb.schema().field(1).data_type(), &DataType::Utf8);
    assert_eq!(rb.column(1).null_count(), 2);
    // Partitions finish in any order, so check each value against its id.
    let mut null_ids = Vec::new();
    let mut texts = Vec::new();
    for row in 0..rb.num_rows() {
        let id = rb.column(0).as_primitive::<Int64Type>().value(row);
        if rb.column(1).is_null(row) {
            null_ids.push(id);
        } else {
            texts.push(rb.column(1).as_string::<i32>().value(row).to_string());
        }
    }
    null_ids.sort();
    texts.sort();
    assert_eq!(null_ids, vec![1, 3]);
    assert_eq!(texts.len(), 2);
    assert_eq!(texts[0], "[1]");
    assert_eq!(texts[1], "[3]");
}

#[test]
fn text_fallback_is_an_error_when_later_values_are_not_text() {
    // The column is read as text, so a value of another storage class is an
    // error rather than silently NULL.
    let db = TempDb::new("not_text", UNMAPPED);
    let tables = [
        "SELECT v FROM sparse ORDER BY id",
        "SELECT v FROM mixed ORDER BY id",
    ];
    for query in tables {
        let queries = [CXQuery::naked(query)];
        let Err(err) = get_arrow(&db.conn(), None, &queries, None) else {
            panic!("expected an error for {query}");
        };
        assert!(
            err.to_string().contains("Invalid column type"),
            "{query}: {err}"
        );
    }
}

#[test]
fn undeclared_column_is_still_an_error_next_to_a_declared_one() {
    let db = TempDb::new("mixed_null", UNMAPPED);
    let queries = [CXQuery::naked("SELECT NULL AS n, access_list FROM records")];
    let Err(err) = get_arrow(&db.conn(), None, &queries, None) else {
        panic!("expected an error");
    };
    assert!(err.to_string().contains("infer type from null"), "{err}");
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
