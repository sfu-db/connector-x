#![cfg(all(feature = "src_tdengine", feature = "dst_arrow"))]
//! Integration tests of the TDengine source against `scripts/tdengine.sql`, loaded into the
//! server at `TDENGINE_URL` or into a `tdengine/tdengine` container (see `test_db::tdengine_url`).

use arrow::array::*;
use arrow::datatypes::{DataType, TimeUnit};
use connectorx::{
    destinations::arrow::ArrowDestination,
    get_arrow::{get_arrow, new_record_batch_iter},
    partition::{get_col_range, partition, PartitionQuery},
    prelude::*,
    source_router::parse_source,
    sources::tdengine::TDengineSource,
    sql::CXQuery,
    transports::TDengineArrowTransport,
};
use rust_decimal::Decimal;
use std::str::FromStr;

mod test_db;

const ALLTYPES: &str = "SELECT * FROM cx_test.alltypes";

macro_rules! col {
    ($batch:expr, $name:expr, $ty:ty) => {
        $batch
            .column_by_name($name)
            .unwrap_or_else(|| panic!("no column {}", $name))
            .as_any()
            .downcast_ref::<$ty>()
            .unwrap_or_else(|| panic!("column {} is not {}", $name, stringify!($ty)))
    };
}

fn read(query: &str) -> RecordBatch {
    let url = test_db::tdengine_url();
    let source = TDengineSource::new(&url).unwrap();
    let mut destination = ArrowDestination::new();
    Dispatcher::<_, _, TDengineArrowTransport>::new(
        source,
        &mut destination,
        &[CXQuery::naked(query)],
        Some(query.to_string()),
    )
    .run()
    .unwrap();
    concat(destination.arrow().unwrap())
}

fn concat(batches: Vec<RecordBatch>) -> RecordBatch {
    let schema = batches[0].schema();
    arrow::compute::concat_batches(&schema, &batches).unwrap()
}

/// Sort the rows of `batch` by its `id` column, so partitioned reads compare equal.
fn sorted_ids(batch: &RecordBatch) -> Vec<Option<i32>> {
    let mut ids: Vec<_> = col!(batch, "id", Int32Array).iter().collect();
    ids.sort();
    ids
}

#[test]
fn reads_every_type() {
    let batch = read(&format!("{ALLTYPES} ORDER BY id"));
    assert_eq!(batch.num_rows(), 3);

    let schema = batch.schema();
    let types: Vec<_> = schema
        .fields()
        .iter()
        .map(|f| (f.name().as_str(), f.data_type().clone()))
        .collect();
    assert_eq!(
        types,
        [
            ("ts", DataType::Timestamp(TimeUnit::Nanosecond, None)),
            ("id", DataType::Int32),
            ("b", DataType::Boolean),
            ("ti", DataType::Int8),
            ("si", DataType::Int16),
            ("i", DataType::Int32),
            ("bi", DataType::Int64),
            ("uti", DataType::UInt8),
            ("usi", DataType::UInt16),
            ("ui", DataType::UInt32),
            ("ubi", DataType::UInt64),
            ("f", DataType::Float32),
            ("d", DataType::Float64),
            ("vc", DataType::Utf8),
            ("nc", DataType::Utf8),
            ("vb", DataType::LargeBinary),
            ("g", DataType::LargeBinary),
            ("dec", DataType::Decimal128(38, 10)),
        ]
    );
    assert!(schema.fields().iter().all(|f| f.is_nullable()));

    let ts: Vec<_> = col!(batch, "ts", TimestampNanosecondArray).iter().collect();
    assert_eq!(
        ts,
        [
            Some(1_704_067_200_000_000_000),
            Some(1_704_067_200_123_456_000),
            Some(1_704_153_600_000_000_000)
        ]
    );
    let bools: Vec<_> = col!(batch, "b", BooleanArray).iter().collect();
    assert_eq!(bools, [Some(true), Some(false), None]);
    assert_eq!(
        col!(batch, "ti", Int8Array).iter().collect::<Vec<_>>(),
        [Some(-128), Some(127), None]
    );
    assert_eq!(
        col!(batch, "si", Int16Array).iter().collect::<Vec<_>>(),
        [Some(i16::MIN), Some(i16::MAX), None]
    );
    assert_eq!(
        col!(batch, "i", Int32Array).iter().collect::<Vec<_>>(),
        [Some(i32::MIN), Some(i32::MAX), None]
    );
    assert_eq!(
        col!(batch, "bi", Int64Array).iter().collect::<Vec<_>>(),
        [Some(i64::MIN), Some(i64::MAX), None]
    );
    assert_eq!(
        col!(batch, "uti", UInt8Array).iter().collect::<Vec<_>>(),
        [Some(0), Some(254), None]
    );
    assert_eq!(
        col!(batch, "usi", UInt16Array).iter().collect::<Vec<_>>(),
        [Some(0), Some(65534), None]
    );
    assert_eq!(
        col!(batch, "ui", UInt32Array).iter().collect::<Vec<_>>(),
        [Some(0), Some(4_294_967_294), None]
    );
    assert_eq!(
        col!(batch, "ubi", UInt64Array).iter().collect::<Vec<_>>(),
        [Some(0), Some(18_446_744_073_709_551_614), None]
    );
    assert_eq!(
        col!(batch, "f", Float32Array).iter().collect::<Vec<_>>(),
        [Some(-1.5), Some(3.5), None]
    );
    assert_eq!(
        col!(batch, "d", Float64Array).iter().collect::<Vec<_>>(),
        [Some(-2.25), Some(1e300), None]
    );
    assert_eq!(
        col!(batch, "vc", StringArray).iter().collect::<Vec<_>>(),
        [Some("abc"), Some(""), None]
    );
    assert_eq!(
        col!(batch, "nc", StringArray).iter().collect::<Vec<_>>(),
        [Some("nä"), Some("数据"), None]
    );
    assert_eq!(
        col!(batch, "vb", LargeBinaryArray)
            .iter()
            .collect::<Vec<_>>(),
        [Some(&[1u8, 2, 255][..]), Some(&[][..]), None]
    );
    // GEOMETRY arrives as little-endian WKB: POINT(1 2).
    let point = col!(batch, "g", LargeBinaryArray).value(0);
    assert_eq!(&point[..5], &[1, 1, 0, 0, 0]);
    assert_eq!(f64::from_le_bytes(point[5..13].try_into().unwrap()), 1.0);
    assert_eq!(f64::from_le_bytes(point[13..21].try_into().unwrap()), 2.0);
    assert!(col!(batch, "g", LargeBinaryArray).is_null(2));

    let dec = col!(batch, "dec", Decimal128Array);
    let as_decimal = |i| Decimal::from_i128_with_scale(dec.value(i), dec.scale() as u32);
    assert_eq!(as_decimal(0), Decimal::from_str("-12345.6789").unwrap());
    assert_eq!(
        as_decimal(1),
        Decimal::from_str("99999999999999.9999").unwrap()
    );
    assert!(dec.is_null(2));
}

/// A supertable in a nanosecond database: timestamps keep every digit, the JSON tag arrives as
/// its JSON text, and pseudo-columns like `tbname` can be selected.
#[test]
fn reads_supertables_with_json_tags_at_nanosecond_precision() {
    let batch = read("SELECT ts, v, info, tbname FROM cx_test_ns.meters ORDER BY ts");
    assert_eq!(
        col!(batch, "ts", TimestampNanosecondArray)
            .iter()
            .collect::<Vec<_>>(),
        [
            Some(1_704_067_200_000_000_001),
            Some(1_704_067_200_000_000_002),
            Some(1_704_067_200_000_000_003)
        ]
    );
    assert_eq!(
        col!(batch, "v", Float64Array).iter().collect::<Vec<_>>(),
        [Some(1.5), Some(2.5), None]
    );
    let info = col!(batch, "info", StringArray);
    let tag: serde_json::Value = serde_json::from_str(info.value(0)).unwrap();
    assert_eq!(tag, serde_json::json!({"k": 1, "s": "x"}));
    assert!(info.is_null(2));
    assert_eq!(
        col!(batch, "tbname", StringArray)
            .iter()
            .collect::<Vec<_>>(),
        [Some("m1"), Some("m1"), Some("m2")]
    );
}

#[test]
fn reads_empty_results_with_their_schema() {
    let batch = read(&format!("{ALLTYPES} WHERE id > 100"));
    assert_eq!(batch.num_rows(), 0);
    assert_eq!(batch.num_columns(), 18);
}

#[test]
fn counts_rows() {
    let url = test_db::tdengine_url();
    let mut source = TDengineSource::new(&url).unwrap();
    source.set_queries(&[CXQuery::naked(ALLTYPES)]);
    source.set_origin_query(Some(ALLTYPES.to_string()));
    source.fetch_metadata().unwrap();
    assert_eq!(source.result_rows().unwrap(), Some(3));
    let mut partitions = source.partition().unwrap();
    partitions[0].result_rows().unwrap();
    assert_eq!(partitions[0].nrows(), 3);
}

#[test]
fn partitions_on_an_integer_column() {
    let conn = parse_source(&test_db::tdengine_url(), None).unwrap();
    assert_eq!(get_col_range(&conn, ALLTYPES, "id").unwrap(), (0, 2));
    let queries = partition(&PartitionQuery::new(ALLTYPES, "id", None, None, 3), &conn).unwrap();
    assert_eq!(queries.len(), 3);
    let batch = concat(
        get_arrow(&conn, None, &queries, None)
            .unwrap()
            .arrow()
            .unwrap(),
    );
    assert_eq!(sorted_ids(&batch), [Some(0), Some(1), Some(2)]);
}

/// `TIMESTAMP` has no MIN/MAX in TDengine; the range is that of its integer value in the
/// database precision (here µs), and partition queries compare the column with integers.
#[test]
fn partitions_on_a_timestamp_column() {
    let conn = parse_source(&test_db::tdengine_url(), None).unwrap();
    assert_eq!(
        get_col_range(&conn, ALLTYPES, "ts").unwrap(),
        (1_704_067_200_000_000, 1_704_153_600_000_000)
    );
    let queries = partition(&PartitionQuery::new(ALLTYPES, "ts", None, None, 2), &conn).unwrap();
    let batch = concat(
        get_arrow(&conn, None, &queries, None)
            .unwrap()
            .arrow()
            .unwrap(),
    );
    assert_eq!(sorted_ids(&batch), [Some(0), Some(1), Some(2)]);

    // A closed range keeps only the rows inside it.
    let queries = partition(
        &PartitionQuery::new(
            ALLTYPES,
            "ts",
            Some(1_704_067_200_000_000),
            Some(1_704_067_200_123_457),
            2,
        ),
        &conn,
    )
    .unwrap();
    let batch = concat(
        get_arrow(&conn, None, &queries, None)
            .unwrap()
            .arrow()
            .unwrap(),
    );
    assert_eq!(sorted_ids(&batch), [Some(0), Some(1)]);
}

#[test]
fn partitions_on_a_float_column_by_whole_numbers() {
    let conn = parse_source(&test_db::tdengine_url(), None).unwrap();
    assert_eq!(get_col_range(&conn, ALLTYPES, "f").unwrap(), (-2, 4));
}

#[test]
fn rejects_partitioning_on_other_types() {
    let conn = parse_source(&test_db::tdengine_url(), None).unwrap();
    let err = get_col_range(&conn, ALLTYPES, "vc")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("cannot partition on column vc of type VARCHAR"),
        "{err}"
    );
    let err = get_col_range(&conn, ALLTYPES, "nosuch")
        .unwrap_err()
        .to_string();
    assert!(err.contains("not in the result"), "{err}");
    // BIGINT UNSIGNED values above i64::MAX have no partition bound.
    let err = get_col_range(&conn, ALLTYPES, "ubi")
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not fit"), "{err}");
}

#[test]
fn streams_record_batches() {
    let conn = parse_source(&test_db::tdengine_url(), None).unwrap();
    let queries = [
        CXQuery::naked(format!("{ALLTYPES} WHERE id < 2")),
        CXQuery::naked(format!("{ALLTYPES} WHERE id >= 2")),
    ];
    let mut iter = new_record_batch_iter(&conn, None, &queries, 2, None).unwrap();
    let (empty, names) = iter.get_schema();
    assert_eq!(empty.num_rows(), 0);
    assert_eq!(names.len(), 18);
    iter.prepare();
    let mut batches = vec![];
    while let Some(batch) = iter.next_batch() {
        batches.push(batch.unwrap());
    }
    let batch = concat(batches);
    assert_eq!(sorted_ids(&batch), [Some(0), Some(1), Some(2)]);
}

#[test]
fn reports_server_errors() {
    let conn = parse_source(&test_db::tdengine_url(), None).unwrap();
    let err = get_arrow(
        &conn,
        None,
        &[CXQuery::naked("SELECT * FROM cx_test.nosuch")],
        None,
    )
    .err()
    .unwrap()
    .to_string();
    assert!(err.starts_with("TDengine error 0x"), "{err}");
    assert!(err.contains("does not exist"), "{err}");
}

#[test]
fn reports_bad_credentials() {
    let url = test_db::tdengine_url().replacen("taosdata", "wrong", 1);
    let conn = parse_source(&url, None).unwrap();
    let err = get_arrow(&conn, None, &[CXQuery::naked(ALLTYPES)], None)
        .err()
        .unwrap()
        .to_string();
    assert!(err.starts_with("TDengine error"), "{err}");
}
