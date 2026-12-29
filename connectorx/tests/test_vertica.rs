//! Reads from Vertica through its PostgreSQL protocol support (Vertica 25.2+, #137).
//!
//! These tests need a running Vertica and are skipped unless `VERTICA_URL` is set, e.g.
//! `VERTICA_URL=vertica://dbadmin@localhost:5433/main`. CI does not start one: the only
//! official image is the Kubernetes one, and creating a database takes minutes.

use arrow::array::{
    Array, BooleanArray, Date32Array, Decimal128Array, Float64Array, Int64Array, LargeBinaryArray,
    StringArray, Time64MicrosecondArray, TimestampMicrosecondArray,
};
use arrow::record_batch::RecordBatch;
use connectorx::{
    get_arrow::get_arrow,
    partition::{partition, PartitionQuery},
    source_router::parse_source,
    sql::CXQuery,
};

fn vertica_url_or_skip() -> Option<String> {
    let url = std::env::var("VERTICA_URL").ok();
    if url.is_none() {
        eprintln!("Skipping Vertica test: set VERTICA_URL to run it.");
    }
    url
}

/// Three rows, the second all NULL, built from literals so no table is needed.
const ROWS: &str = "\
SELECT 1 AS id, 1.5::FLOAT AS f, 123.456::NUMERIC(12,3) AS n, 'abc'::VARCHAR(20) AS s, \
       true AS b, '2020-01-02'::DATE AS d, '2020-01-02 03:04:05.123456'::TIMESTAMP AS ts, \
       '2020-01-02 03:04:05+00'::TIMESTAMPTZ AS tstz, '03:04:05.5'::TIME AS t, \
       HEX_TO_BINARY('0102ff')::VARBINARY(10) AS bin, \
       '6d6fd5a6-1d43-4d22-8f29-3d3f3b8f0b11'::UUID AS u \
UNION ALL SELECT 2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL \
UNION ALL SELECT 3, -2.25, -0.5, 'héllo', false, '1999-12-31'::DATE, \
       '1999-12-31 23:59:59'::TIMESTAMP, '1999-12-31 23:59:59-05'::TIMESTAMPTZ, '23:59:59'::TIME, \
       HEX_TO_BINARY('5c00'), '00000000-0000-0000-0000-000000000001'::UUID";

fn read(url: &str, queries: &[CXQuery<String>], origin: Option<String>) -> RecordBatch {
    let conn = parse_source(url, None).unwrap();
    let batches = get_arrow(&conn, origin, queries, None)
        .unwrap()
        .arrow()
        .unwrap();
    arrow::compute::concat_batches(&batches[0].schema(), &batches).unwrap()
}

fn col<'a, T: 'static>(rb: &'a RecordBatch, name: &str) -> &'a T {
    rb.column_by_name(name)
        .unwrap()
        .as_any()
        .downcast_ref::<T>()
        .unwrap()
}

#[test]
fn vertica_reads_common_types() {
    let Some(url) = vertica_url_or_skip() else {
        return;
    };
    let query = format!("SELECT * FROM ({ROWS}) AS t ORDER BY id");
    let rb = read(&url, &[CXQuery::naked(query)], None);

    assert_eq!(
        col::<Int64Array>(&rb, "id").values().to_vec(),
        vec![1, 2, 3]
    );
    let f = col::<Float64Array>(&rb, "f");
    assert_eq!((f.value(0), f.is_null(1), f.value(2)), (1.5, true, -2.25));
    let n = col::<Decimal128Array>(&rb, "n");
    assert_eq!(n.value_as_string(0), "123.4560000000");
    assert_eq!(n.value_as_string(2), "-0.5000000000");
    let s = col::<StringArray>(&rb, "s");
    assert_eq!(
        (s.value(0), s.is_null(1), s.value(2)),
        ("abc", true, "héllo")
    );
    let b = col::<BooleanArray>(&rb, "b");
    assert_eq!((b.value(0), b.is_null(1), b.value(2)), (true, true, false));
    let d = col::<Date32Array>(&rb, "d");
    assert_eq!(d.value_as_date(0).unwrap().to_string(), "2020-01-02");
    assert_eq!(d.value_as_date(2).unwrap().to_string(), "1999-12-31");
    let ts = col::<TimestampMicrosecondArray>(&rb, "ts");
    assert_eq!(
        ts.value_as_datetime(0).unwrap().to_string(),
        "2020-01-02 03:04:05.123456"
    );
    let tstz = col::<TimestampMicrosecondArray>(&rb, "tstz");
    assert_eq!(
        tstz.value_as_datetime(2).unwrap().to_string(),
        "2000-01-01 04:59:59"
    );
    let t = col::<Time64MicrosecondArray>(&rb, "t");
    assert_eq!(t.value_as_time(0).unwrap().to_string(), "03:04:05.500");
    // Vertica writes VARBINARY in bytea's escape format (`\001\002\377`).
    let bin = col::<LargeBinaryArray>(&rb, "bin");
    assert_eq!(
        (bin.value(0), bin.is_null(1), bin.value(2)),
        (&[1u8, 2, 255][..], true, &[b'\\', 0][..])
    );
    let u = col::<StringArray>(&rb, "u");
    assert_eq!(u.value(0), "6d6fd5a6-1d43-4d22-8f29-3d3f3b8f0b11");
    assert!(u.is_null(1));
    for name in ["n", "s", "d", "ts", "tstz", "t"] {
        assert!(rb.column_by_name(name).unwrap().is_null(1), "{name}");
    }
}

/// Partitioning runs Vertica's MIN/MAX and COUNT queries and the per-partition queries.
#[test]
fn vertica_reads_partitioned() {
    let Some(url) = vertica_url_or_skip() else {
        return;
    };
    let query = format!("SELECT id, s FROM ({ROWS}) AS t");
    let conn = parse_source(&url, None).unwrap();
    let queries = partition(&PartitionQuery::new(&query, "id", None, None, 2), &conn).unwrap();
    assert_eq!(queries.len(), 2);
    let rb = read(&url, &queries, Some(query));
    let mut ids = col::<Int64Array>(&rb, "id").values().to_vec();
    ids.sort();
    assert_eq!(ids, vec![1, 2, 3]);
}

/// Day-to-second and year-to-month intervals are read as Arrow intervals, with Vertica's sign,
/// which it writes once for the whole value (#26).
#[test]
fn vertica_reads_intervals() {
    use arrow::array::AsArray;
    use arrow::datatypes::{IntervalMonthDayNano, IntervalMonthDayNanoType};
    let Some(url) = vertica_url_or_skip() else {
        return;
    };
    let time = (2 * 3600 + 3 * 60 + 4) * 1_000_000_000;
    for (literal, expected) in [
        ("'1 02:03:04' DAY TO SECOND", (0, 1, time)),
        ("'-1 02:03:04' DAY TO SECOND", (0, -1, -time)),
        ("'-02:03:04' HOUR TO SECOND", (0, 0, -time)),
        ("'90' MINUTE", (0, 0, 5_400_000_000_000)),
        ("'1-2' YEAR TO MONTH", (14, 0, 0)),
        ("'-1-2' YEAR TO MONTH", (-14, 0, 0)),
    ] {
        let query = [CXQuery::naked(format!("SELECT INTERVAL {literal} AS i"))];
        let rb = read(&url, &query, None);
        let (months, days, nanos) = expected;
        assert_eq!(
            rb.column(0)
                .as_primitive::<IntervalMonthDayNanoType>()
                .value(0),
            IntervalMonthDayNano::new(months, days, nanos),
            "{literal}"
        );
    }
}
