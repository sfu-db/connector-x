use arrow::{
    array::{
        Array, BooleanArray, BooleanBuilder, Date32Array, Decimal128Array, Decimal128Builder,
        Float32Array, Float64Array, Int16Array, Int32Array, Int64Array, LargeBinaryArray,
        LargeListArray, LargeListBuilder, StringArray, StringBuilder, Time64MicrosecondArray,
        TimestampMicrosecondArray,
    },
    datatypes::{Float32Type, Float64Type, Int16Type, Int32Type, Int64Type},
    record_batch::RecordBatch,
};
use chrono::naive::NaiveDate;
use connectorx::{
    destinations::arrow::ArrowDestination,
    partition::{partition, PartitionQuery},
    prelude::*,
    source_router::parse_source,
    sources::{
        postgres::{
            rewrite_tls_args, BinaryProtocol, CSVProtocol, CursorProtocol, PostgresSource,
            SimpleProtocol,
        },
        PartitionParser,
    },
    sql::CXQuery,
    transports::PostgresArrowTransport,
};
use postgres::NoTls;
use std::convert::TryFrom;
use url::Url;

mod test_db;

fn postgres_url_or_skip() -> Option<String> {
    match std::panic::catch_unwind(test_db::postgres_url) {
        Ok(url) => Some(url),
        Err(_) => {
            eprintln!(
                "Skipping postgres test: unable to initialize postgres test environment. Ensure Docker is running or set POSTGRES_URL."
            );
            None
        }
    }
}

#[test]
fn load_and_parse() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };
    #[derive(Debug, PartialEq)]
    struct Row(i32, Option<i32>, Option<String>, Option<f64>, Option<bool>);

    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let mut source = PostgresSource::<BinaryProtocol, NoTls>::new(config, NoTls, 1).unwrap();
    source.set_queries(&[CXQuery::naked("select * from test_table")]);
    source.fetch_metadata().unwrap();

    let mut partitions = source.partition().unwrap();
    assert!(partitions.len() == 1);
    let mut partition = partitions.remove(0);
    partition.result_rows().expect("run query");

    let mut parser = partition.parser().unwrap();

    let mut rows: Vec<Row> = Vec::new();
    loop {
        let (n, is_last) = parser.fetch_next().unwrap();
        for _i in 0..n {
            rows.push(Row(
                parser.produce().unwrap(),
                parser.produce().unwrap(),
                Produce::<Option<&str>>::produce(&mut parser)
                    .unwrap()
                    .map(ToString::to_string),
                parser.produce().unwrap(),
                parser.produce().unwrap(),
            ));
        }
        if is_last {
            break;
        }
    }

    assert_eq!(
        vec![
            Row(1, Some(3), Some("str1".into()), None, Some(true)),
            Row(2, None, Some("str2".into()), Some(2.2), Some(false)),
            Row(0, Some(5), Some("a".into()), Some(3.1), None),
            Row(3, Some(7), Some("b".into()), Some(3.), Some(false)),
            Row(4, Some(9), Some("c".into()), Some(7.8), None),
            Row(1314, Some(2), None, Some(-10.), Some(true)),
        ],
        rows
    );
}

#[test]
fn load_and_parse_csv() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };
    #[derive(Debug, PartialEq)]
    struct Row(i32, Option<i32>, Option<String>, Option<f64>, Option<bool>);

    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let mut source = PostgresSource::<CSVProtocol, NoTls>::new(config, NoTls, 1).unwrap();
    source.set_queries(&[CXQuery::naked("select * from test_table")]);
    source.fetch_metadata().unwrap();

    let mut partitions = source.partition().unwrap();
    assert!(partitions.len() == 1);
    let mut partition = partitions.remove(0);
    partition.result_rows().expect("run query");

    assert_eq!(6, partition.nrows());
    assert_eq!(5, partition.ncols());

    let mut parser = partition.parser().unwrap();

    let mut rows: Vec<Row> = Vec::new();
    loop {
        let (n, is_last) = parser.fetch_next().unwrap();
        for _i in 0..n {
            rows.push(Row(
                parser.produce().unwrap(),
                parser.produce().unwrap(),
                Produce::<Option<&str>>::produce(&mut parser)
                    .unwrap()
                    .map(ToString::to_string),
                parser.produce().unwrap(),
                parser.produce().unwrap(),
            ));
        }
        if is_last {
            break;
        }
    }
    assert_eq!(
        vec![
            Row(1, Some(3), Some("str1".into()), None, Some(true)),
            Row(2, None, Some("str2".into()), Some(2.2), Some(false)),
            Row(0, Some(5), Some("a".into()), Some(3.1), None),
            Row(3, Some(7), Some("b".into()), Some(3.), Some(false)),
            Row(4, Some(9), Some("c".into()), Some(7.8), None),
            Row(1314, Some(2), None, Some(-10.), Some(true)),
        ],
        rows
    );
}

#[test]
fn test_postgres_binary() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let queries = [
        CXQuery::naked("select * from test_table where test_int < 2"),
        CXQuery::naked("select * from test_table where test_int >= 2"),
    ];
    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let builder = PostgresSource::<BinaryProtocol, NoTls>::new(config, NoTls, 2).unwrap();
    let mut destination = ArrowDestination::new();
    let dispatcher = Dispatcher::<_, _, PostgresArrowTransport<BinaryProtocol, NoTls>>::new(
        builder,
        &mut destination,
        &queries,
        Some(String::from("select * from test_table")),
    );

    dispatcher.run().expect("run dispatcher");

    let result = destination.arrow().unwrap();
    verify_arrow_results(result);
}

#[test]
fn test_postgres_csv() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let queries = [
        CXQuery::naked("select * from test_table where test_int < 2"),
        CXQuery::naked("select * from test_table where test_int >= 2"),
    ];
    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let builder = PostgresSource::<CSVProtocol, NoTls>::new(config, NoTls, 2).unwrap();
    let mut dst = ArrowDestination::new();
    let dispatcher = Dispatcher::<_, _, PostgresArrowTransport<CSVProtocol, NoTls>>::new(
        builder, &mut dst, &queries, None,
    );

    dispatcher.run().expect("run dispatcher");
    let result = dst.arrow().unwrap();
    println!("{:?}", result);
    verify_arrow_results(result);
}

#[test]
fn test_postgres_cursor() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let queries = [
        CXQuery::naked("select * from test_table where test_int < 2"),
        CXQuery::naked("select * from test_table where test_int >= 2"),
    ];
    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let builder = PostgresSource::<CursorProtocol, NoTls>::new(config, NoTls, 2).unwrap();
    let mut dst = ArrowDestination::new();
    let dispatcher = Dispatcher::<_, _, PostgresArrowTransport<CursorProtocol, NoTls>>::new(
        builder, &mut dst, &queries, None,
    );

    dispatcher.run().expect("run dispatcher");
    let result = dst.arrow().unwrap();
    println!("{:?}", result);
    verify_arrow_results(result);
}

#[test]
fn test_postgres_simple() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let queries = [
        CXQuery::naked("select * from test_table where test_int < 2"),
        CXQuery::naked("select * from test_table where test_int >= 2"),
    ];
    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let builder = PostgresSource::<SimpleProtocol, NoTls>::new(config, NoTls, 2).unwrap();
    let mut dst = ArrowDestination::new();
    let dispatcher = Dispatcher::<_, _, PostgresArrowTransport<SimpleProtocol, NoTls>>::new(
        builder, &mut dst, &queries, None,
    );

    dispatcher.run().expect("run dispatcher");
    let result = dst.arrow().unwrap();
    println!("{:?}", result);
    verify_arrow_results(result);
}

pub fn verify_arrow_results(result: Vec<RecordBatch>) {
    assert!(result.len() == 2);

    for r in result {
        match r.num_rows() {
            2 => {
                assert!(r
                    .column(0)
                    .as_any()
                    .downcast_ref::<Int32Array>()
                    .unwrap()
                    .eq(&Int32Array::from(vec![1, 0])));
                assert!(r
                    .column(1)
                    .as_any()
                    .downcast_ref::<Int32Array>()
                    .unwrap()
                    .eq(&Int32Array::from(vec![3, 5])));
                assert!(r
                    .column(2)
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .unwrap()
                    .eq(&StringArray::from(vec!["str1", "a"])));
                assert!(r
                    .column(3)
                    .as_any()
                    .downcast_ref::<Float64Array>()
                    .unwrap()
                    .eq(&Float64Array::from(vec![None, Some(3.1)])));
                assert!(r
                    .column(4)
                    .as_any()
                    .downcast_ref::<BooleanArray>()
                    .unwrap()
                    .eq(&BooleanArray::from(vec![Some(true), None])));
            }
            4 => {
                assert!(r
                    .column(0)
                    .as_any()
                    .downcast_ref::<Int32Array>()
                    .unwrap()
                    .eq(&Int32Array::from(vec![2, 3, 4, 1314])));
                assert!(r
                    .column(1)
                    .as_any()
                    .downcast_ref::<Int32Array>()
                    .unwrap()
                    .eq(&Int32Array::from(vec![None, Some(7), Some(9), Some(2)])));
                assert!(r
                    .column(2)
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .unwrap()
                    .eq(&StringArray::from(vec![
                        Some("str2"),
                        Some("b"),
                        Some("c"),
                        None
                    ])));
                assert!(r
                    .column(3)
                    .as_any()
                    .downcast_ref::<Float64Array>()
                    .unwrap()
                    .eq(&Float64Array::from(vec![2.2, 3., 7.8, -10.])));
                assert!(r
                    .column(4)
                    .as_any()
                    .downcast_ref::<BooleanArray>()
                    .unwrap()
                    .eq(&BooleanArray::from(vec![
                        Some(false),
                        Some(false),
                        None,
                        Some(true)
                    ])));
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn test_postgres_agg() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let queries = [CXQuery::naked(
        "SELECT test_bool, SUM(test_float) FROM test_table GROUP BY test_bool",
    )];

    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let builder = PostgresSource::<BinaryProtocol, NoTls>::new(config, NoTls, 1).unwrap();
    let mut destination = ArrowDestination::new();
    let dispatcher = Dispatcher::<_, _, PostgresArrowTransport<BinaryProtocol, NoTls>>::new(
        builder,
        &mut destination,
        &queries,
        Some("SELECT test_bool, SUM(test_float) FROM test_table GROUP BY test_bool".to_string()),
    );

    dispatcher.run().expect("run dispatcher");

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

macro_rules! test_types {
    ($protocol: expr, $sql: expr, $P: ty, $verify: expr) => {
        let _ = env_logger::builder().is_test(true).try_init();
        let Some(dburl) = postgres_url_or_skip() else {
            return;
        };
        let queries = [CXQuery::naked($sql)];
        let url = Url::parse(dburl.as_str()).unwrap();
        let (config, _tls) = rewrite_tls_args(&url).unwrap();
        let builder = PostgresSource::<$P, NoTls>::new(config, NoTls, 2).unwrap();
        let mut destination = ArrowDestination::new();
        let dispatcher = Dispatcher::<_, _, PostgresArrowTransport<$P, NoTls>>::new(
            builder,
            &mut destination,
            &queries,
            Some(String::from("select * from test_types")),
        );

        dispatcher.run().expect("run dispatcher");

        let result = destination.arrow().unwrap();
        $verify(result, $protocol);
    };
}

#[test]
fn test_types_binary_postgres() {
    test_types!(
        "binary",
        "select test_bool,test_date,test_timestamp,test_timestamptz,test_int2,test_int4,test_int8,test_float4,test_float8,test_numeric,test_bpchar,test_char,test_varchar,test_uuid,test_time,test_json,test_jsonb,test_bytea,test_enum,test_f4array,test_f8array,test_narray,test_boolarray,test_i2array,test_i4array,test_i8array,test_citext,test_ltree,test_lquery,test_ltxtquery,test_varchararray,test_textarray,test_name,test_inet from test_types",
        BinaryProtocol,
        verify_arrow_type_results
    );
}

#[test]
fn test_range_types_binary_postgres() {
    test_types!(
        "binary",
        "select test_int4range, test_int8range, test_numrange, test_tsrange, test_tstzrange, test_daterange from range_types ORDER BY id",
        BinaryProtocol,
        verify_range_type_results
    );
}

const TSVECTOR_QUERY: &str = r#"
    SELECT * FROM (VALUES
        (1, $$'fat':2A,4 'rat':3B$$::tsvector),
        (2, $$'fat' 'rat'$$::tsvector),
        (3, ''::tsvector),
        (4, NULL::tsvector),
        (5, array_to_tsvector(ARRAY['a,b', 'a"b']))
    ) AS documents(id, "search""vector") ORDER BY id
"#;

#[test]
fn test_tsvector_binary_postgres() {
    test_types!(
        "binary",
        TSVECTOR_QUERY,
        BinaryProtocol,
        verify_tsvector_results
    );
}

#[test]
fn test_tsvector_csv_postgres() {
    test_types!("csv", TSVECTOR_QUERY, CSVProtocol, verify_tsvector_results);
}

#[test]
fn test_tsvector_cursor_postgres() {
    test_types!(
        "cursor",
        TSVECTOR_QUERY,
        CursorProtocol,
        verify_tsvector_results
    );
}

#[test]
fn test_tsvector_simple_postgres() {
    test_types!(
        "simple",
        TSVECTOR_QUERY,
        SimpleProtocol,
        verify_tsvector_results
    );
}

fn verify_tsvector_results(result: Vec<RecordBatch>, protocol: &str) {
    assert_eq!(result.len(), 1);
    let rb = &result[0];
    assert_eq!(rb.num_columns(), 2);
    assert_eq!(rb.schema().field(1).name(), "search\"vector");
    assert_eq!(
        rb.column(0).as_any().downcast_ref::<Int32Array>().unwrap(),
        &Int32Array::from(vec![1, 2, 3, 4, 5])
    );
    let values = rb.column(1).as_any().downcast_ref::<StringArray>().unwrap();
    assert_eq!(
        values.iter().collect::<Vec<_>>(),
        vec![
            Some("'fat':2A,4 'rat':3B"),
            Some("'fat' 'rat'"),
            if protocol == "csv" { None } else { Some("") },
            None,
            Some("'a\"b' 'a,b'"),
        ]
    );
}

pub fn verify_range_type_results(result: Vec<RecordBatch>, _protocol: &str) {
    assert!(result.len() == 1);
    let rb = &result[0];
    assert!(rb.columns().len() == 6);
    let as_vec = |idx: usize| {
        rb.column(idx)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .iter()
            .map(|v| v.map(str::to_string))
            .collect::<Vec<Option<String>>>()
    };

    // test_int4range (discrete: normalizes bounds, e.g. [1,10] -> [1,11))
    assert_eq!(
        as_vec(0),
        vec![
            Some("[1,11)"),
            Some("[-5,5)"),
            None,
            Some("empty"),
            Some("(,)"),
        ]
        .into_iter()
        .map(|v| v.map(str::to_string))
        .collect::<Vec<Option<String>>>()
    );

    // test_int8range (discrete: normalizes bounds, e.g. [100,1000] -> [100,1001))
    assert_eq!(
        as_vec(1),
        vec![
            Some("[100,1001)"),
            Some("[-9223372036854775808,0)"),
            None,
            Some("empty"),
            Some("(,)"),
        ]
        .into_iter()
        .map(|v| v.map(str::to_string))
        .collect::<Vec<Option<String>>>()
    );

    // test_numrange (continuous: preserves original bounds)
    assert_eq!(
        as_vec(2),
        vec![
            Some("[1.5,10.0)"),
            Some("(-Infinity,100]"),
            None,
            Some("empty"),
            Some("(,)"),
        ]
        .into_iter()
        .map(|v| v.map(str::to_string))
        .collect::<Vec<Option<String>>>()
    );

    // test_tsrange (continuous: preserves bounds, quotes values)
    assert_eq!(
        as_vec(3),
        vec![
            Some("[\"2020-01-01 00:00:00\",\"2020-12-31 23:59:59\")"),
            Some("[\"2010-01-01 00:00:00\",\"2015-06-15 12:00:00\")"),
            None,
            Some("empty"),
            Some("(,)"),
        ]
        .into_iter()
        .map(|v| v.map(str::to_string))
        .collect::<Vec<Option<String>>>()
    );

    // test_tstzrange (timezone-dependent, verify non-null structure)
    let tstz_col = rb.column(4).as_any().downcast_ref::<StringArray>().unwrap();
    assert!(tstz_col.is_null(2));
    assert!(!tstz_col.is_null(0));
    assert!(!tstz_col.is_null(1));
    assert!(!tstz_col.is_null(3)); // empty
    assert!(!tstz_col.is_null(4)); // unbounded
    assert!(tstz_col.value(3) == "empty");
    assert!(tstz_col.value(4) == "(,)");

    // test_daterange (discrete: normalizes bounds)
    assert_eq!(
        as_vec(5),
        vec![
            Some("[2020-01-01,2021-01-01)"),
            Some("[2010-01-01,2015-07-01)"),
            None,
            Some("empty"),
            Some("(,)"),
        ]
        .into_iter()
        .map(|v| v.map(str::to_string))
        .collect::<Vec<Option<String>>>()
    );
}

#[test]
fn test_pgvector_types_binary_postgres() {
    test_types!(
        "binary",
        "select * from vector_types",
        BinaryProtocol,
        verfiy_pgvector_results
    );
}

#[test]
fn test_types_csv_postgres() {
    test_types!(
        "csv",
        "select test_bool,test_date,test_timestamp,test_timestamptz,test_int2,test_int4,test_int8,test_float4,test_float8,test_numeric,test_bpchar,test_char,test_varchar,test_uuid,test_time,test_json,test_jsonb,test_bytea,test_enum,test_f4array,test_f8array,test_narray,test_boolarray,test_i2array,test_i4array,test_i8array,test_citext,test_ltree,test_lquery,test_ltxtquery,test_varchararray,test_textarray,test_name,test_inet from test_types",
        CSVProtocol,
        verify_arrow_type_results
    );
}

#[test]
fn test_range_types_csv_postgres() {
    test_types!(
        "csv",
        "select test_int4range, test_int8range, test_numrange, test_tsrange, test_tstzrange, test_daterange from range_types ORDER BY id",
        CSVProtocol,
        verify_range_type_results
    );
}

#[test]
fn test_types_cursor_postgres() {
    test_types!(
        "cursor",
        "select test_bool,test_date,test_timestamp,test_timestamptz,test_int2,test_int4,test_int8,test_float4,test_float8,test_numeric,test_bpchar,test_char,test_varchar,test_uuid,test_time,test_json,test_jsonb,test_bytea,test_f4array,test_f8array,test_narray,test_boolarray,test_i2array,test_i4array,test_i8array,test_citext,test_ltree,test_lquery,test_ltxtquery,test_varchararray,test_textarray,test_name,test_inet from test_types",
        CursorProtocol,
        verify_arrow_type_results
    );
}

#[test]
fn test_range_types_cursor_postgres() {
    test_types!(
        "cursor",
        "select test_int4range, test_int8range, test_numrange, test_tsrange, test_tstzrange, test_daterange from range_types ORDER BY id",
        CursorProtocol,
        verify_range_type_results
    );
}

#[test]
fn test_types_simple_postgres() {
    test_types!(
        "simple",
        "select test_bool,test_date,test_timestamp,test_timestamptz,test_int2,test_int4,test_int8,test_float4,test_float8,test_numeric,test_bpchar,test_char,test_varchar,test_uuid,test_time,test_bytea,test_f4array,test_f8array,test_narray,test_boolarray,test_i2array,test_i4array,test_i8array,test_citext,test_ltree,test_lquery,test_ltxtquery,test_varchararray,test_textarray,test_name,test_inet from test_types",
        SimpleProtocol,
        verify_arrow_type_results
    );
}

#[test]
fn test_range_types_simple_postgres() {
    test_types!(
        "simple",
        "select test_int4range, test_int8range, test_numrange, test_tsrange, test_tstzrange, test_daterange from range_types ORDER BY id",
        SimpleProtocol,
        verify_range_type_results
    );
}

pub fn verify_arrow_type_results(result: Vec<RecordBatch>, protocol: &str) {
    assert!(result.len() == 1);

    let mut col = 0;

    // test_bool
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<BooleanArray>()
        .unwrap()
        .eq(&BooleanArray::from(vec![
            Some(true),
            Some(true),
            Some(false),
            Some(false),
            None,
        ])));

    fn time_to_arrow(
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        min: u32,
        sec: u32,
        tz: i64,
    ) -> i64 {
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(hour, min, sec)
            .unwrap()
            .and_utc()
            .timestamp()
            + (tz * 60 * 60)
    }

    // test_date
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<Date32Array>()
        .unwrap()
        .eq(&Date32Array::from(vec![
            Some((time_to_arrow(1970, 1, 1, 0, 0, 0, 0) / 86_400) as i32),
            Some((time_to_arrow(2000, 2, 28, 0, 0, 0, 0) / 86_400) as i32),
            Some((time_to_arrow(9999, 12, 31, 0, 0, 0, 0) / 86_400) as i32),
            Some((time_to_arrow(1901, 12, 14, 0, 0, 0, 0) / 86_400) as i32),
            None,
        ])));

    // test_timestamp
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<TimestampMicrosecondArray>()
        .unwrap()
        .eq(&TimestampMicrosecondArray::from(vec![
            Some(time_to_arrow(1970, 1, 1, 0, 0, 1, 0) * 1_000_000),
            Some(time_to_arrow(2000, 2, 28, 12, 0, 10, 0) * 1_000_000),
            Some(time_to_arrow(9999, 12, 31, 20, 30, 0, 0) * 1_000_000),
            Some(time_to_arrow(1901, 12, 14, 0, 0, 0, 0) * 1_000_000 + 62_547),
            None,
        ])));

    // test_timestamptz
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<TimestampMicrosecondArray>()
        .unwrap()
        .eq(&TimestampMicrosecondArray::from(vec![
            Some(time_to_arrow(1970, 1, 1, 0, 0, 1, 0) * 1000000),
            Some(time_to_arrow(2000, 2, 28, 12, 0, 10, 4) * 1000000),
            Some(time_to_arrow(9999, 12, 31, 12, 0, 0, 0) * 1000000),
            Some(time_to_arrow(1901, 12, 14, 0, 0, 0, 12) * 1000000 + 62547),
            None,
        ])
        .with_timezone("+00:00")));

    // test_int2
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<Int16Array>()
        .unwrap()
        .eq(&Int16Array::from(vec![
            Some(-32768),
            Some(0),
            Some(1),
            Some(32767),
            None,
        ])));

    // test_int4
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<Int32Array>()
        .unwrap()
        .eq(&Int32Array::from(vec![
            Some(0),
            Some(1),
            Some(-2147483648),
            Some(2147483647),
            None,
        ])));

    // test_int8
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<Int64Array>()
        .unwrap()
        .eq(&Int64Array::from(vec![
            Some(-9223372036854775808),
            Some(0),
            Some(9223372036854775807),
            Some(1),
            None,
        ])));

    // test_float4
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<Float32Array>()
        .unwrap()
        .eq(&Float32Array::from(vec![
            Some(-1.1),
            Some(0.00),
            Some(2.123456),
            Some(-12345.1),
            None,
        ])));

    // test_float8
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<Float64Array>()
        .unwrap()
        .eq(&Float64Array::from(vec![
            Some(-1.1),
            Some(0.00),
            Some(2.12345678901),
            Some(-12345678901.1),
            None,
        ])));

    // test_numeric: NUMERIC(5, 2) keeps its declared precision and scale
    col += 1;
    let actual = result[0]
        .column(col)
        .as_any()
        .downcast_ref::<Decimal128Array>()
        .unwrap();
    assert_eq!(
        actual.data_type(),
        &arrow::datatypes::DataType::Decimal128(5, 2)
    );
    let expected = build_decimal_array(
        5,
        2,
        vec![Some(1), Some(52134), Some(0), Some(-11230), None],
    );
    assert_eq!(actual, &expected);

    // test_bpchar
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .eq(&StringArray::from(vec![
            Some("👨‍🍳  "), // 👨‍🍳 is 3 char
            Some("bb   "),
            Some("     "),
            Some("ddddd"),
            None,
        ])));

    // test_char
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .eq(&StringArray::from(vec![
            Some("a"),
            Some("ಠ"),
            Some("😃"),
            Some("@"),
            None,
        ])));

    // test_varchar
    col += 1;
    if protocol == "csv" {
        assert!(result[0]
            .column(col)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .eq(&StringArray::from(vec![
                Some("abcdefghij"),
                None, // CSV Protocol can't distinguish "" from NULL
                Some("👨‍🍳👨‍🍳👨‍🍳👨"),
                Some("@"),
                None,
            ])));
    } else {
        assert!(result[0]
            .column(col)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .eq(&StringArray::from(vec![
                Some("abcdefghij"),
                Some(""),
                Some("👨‍🍳👨‍🍳👨‍🍳👨"),
                Some("@"),
                None,
            ])));
    }

    // test_uuid
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .eq(&StringArray::from(vec![
            Some("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
            Some("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
            Some("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
            Some("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
            None,
        ])));

    // test_time
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<Time64MicrosecondArray>()
        .unwrap()
        .eq(&Time64MicrosecondArray::from(vec![
            Some(time_to_arrow(1970, 1, 1, 8, 12, 40, 0) * 1_000_000),
            Some(time_to_arrow(1970, 1, 1, 18, 30, 0, 0) * 1_000_000),
            Some(time_to_arrow(1970, 1, 1, 23, 00, 10, 0) * 1_000_000),
            Some(time_to_arrow(1970, 1, 1, 0, 0, 59, 0) * 1_000_000 + 62547),
            None,
        ])));

    if protocol != "simple" {
        // test_json
        col += 1;
        assert!(result[0]
            .column(col)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .eq(&StringArray::from(vec![
                Some("{\"customer\":\"John Doe\",\"items\":{\"product\":\"Beer\",\"qty\":6}}"),
                Some("{\"customer\":\"Lily Bush\",\"items\":{\"product\":\"Diaper\",\"qty\":24}}"),
                Some(
                    "{\"customer\":\"Josh William\",\"items\":{\"product\":\"Toy Car\",\"qty\":1}}"
                ),
                Some("{}"),
                None,
            ])));

        // test_jsonb
        col += 1;
        assert!(result[0]
            .column(col)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .eq(&StringArray::from(vec![
                Some("{\"customer\":\"John Doe\",\"items\":{\"product\":\"Beer\",\"qty\":6}}"),
                Some("{\"customer\":\"Lily Bush\",\"items\":{\"product\":\"Diaper\",\"qty\":24}}"),
                Some(
                    "{\"customer\":\"Josh William\",\"items\":{\"product\":\"Toy Car\",\"qty\":1}}"
                ),
                Some("{}"),
                None,
            ])));
    }

    // test_bytea
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<LargeBinaryArray>()
        .unwrap()
        .eq(&LargeBinaryArray::from(vec![
            Some("\x08".as_bytes()),
            Some("Здра́вствуйте".as_bytes()),
            Some("".as_bytes()),
            Some("😜".as_bytes()),
            None,
        ])));

    // test_enum
    if protocol != "cursor" && protocol != "simple" {
        col += 1;
        assert!(result[0]
            .column(col)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .eq(&StringArray::from(vec![
                Some("happy"),
                Some("very happy"),
                Some("ecstatic"),
                Some("ecstatic"),
                None,
            ])));
    }

    // test_f4array
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap()
        .eq(&LargeListArray::from_iter_primitive::<Float32Type, _, _>(
            vec![
                Some(vec![Some(-1.1), Some(0.00)]),
                Some(vec![]),
                Some(vec![Some(1.0), Some(-2.0), Some(-12345.1)]),
                Some(vec![Some(2.123456), None, Some(123.123)]),
                None,
            ]
        )));

    // test_f8array
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap()
        .eq(&LargeListArray::from_iter_primitive::<Float64Type, _, _>(
            vec![
                Some(vec![Some(-1.1), Some(0.00)]),
                Some(vec![]),
                Some(vec![Some(2.12345678901), Some(-12345678901.1)]),
                Some(vec![Some(2.123456), None, Some(123.123)]),
                None,
            ]
        )));

    // test_narray
    col += 1;
    let actual = result[0]
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap();

    let mut expected = LargeListBuilder::new(
        Decimal128Builder::new()
            .with_precision_and_scale(38, 10)
            .unwrap(),
    );
    expected.append_value(vec![Some(100000000), Some(5212300000000)]);
    expected.append_value(vec![
        Some(1200000000),
        Some(3333300000000),
        Some(222200000000),
    ]);
    expected.append_value(vec![]);
    expected.append_value(vec![Some(0), None, Some(-1121000000000)]);
    expected.append_null();

    assert!(actual.eq(&expected.finish()));

    // test_boolarray (from_iter_primitive not available for boolean)
    col += 1;
    let b0: BooleanArray = vec![Some(true), Some(false)].into();
    let empty_vec: Vec<bool> = vec![];
    let b1: BooleanArray = empty_vec.into();
    let b2: BooleanArray = vec![Some(true)].into();
    let b3: BooleanArray = vec![Some(true), Some(false), None].into();

    let mut builder: LargeListBuilder<BooleanBuilder> =
        LargeListBuilder::with_capacity(BooleanBuilder::new(), 5);
    builder.append_value(&b0);
    builder.append_value(&b1);
    builder.append_value(&b2);
    builder.append_value(&b3);
    builder.append_null();

    let bool_array = builder.finish();

    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap()
        .eq(&bool_array));

    // test_i2array
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap()
        .eq(&LargeListArray::from_iter_primitive::<Int16Type, _, _>(
            vec![
                Some(vec![Some(12)]),
                Some(vec![]),
                Some(vec![Some(-32768), Some(32767)]),
                Some(vec![Some(-1), Some(0), Some(1), None]),
                None,
            ]
        )));

    // test_i4array
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap()
        .eq(&LargeListArray::from_iter_primitive::<Int32Type, _, _>(
            vec![
                Some(vec![Some(-1)]),
                Some(vec![]),
                Some(vec![Some(-2147483648), Some(2147483647)]),
                Some(vec![Some(-1), Some(0), Some(1123), None]),
                None,
            ]
        )));

    // test_i8array
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap()
        .eq(&LargeListArray::from_iter_primitive::<Int64Type, _, _>(
            vec![
                Some(vec![Some(-9223372036854775808), Some(9223372036854775807)]),
                Some(vec![]),
                Some(vec![Some(-0)]),
                Some(vec![Some(-1), Some(0), Some(1), None]),
                None,
            ]
        )));

    // test_citext
    col += 1;
    if protocol == "csv" {
        assert!(result[0]
            .column(col)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .eq(&StringArray::from(vec![
                Some("str_citext"),
                None, // CSV Protocol can't distinguish "" from NULL
                Some("abcdef"),
                Some("1234"),
                None,
            ])));
    } else {
        assert!(result[0]
            .column(col)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .eq(&StringArray::from(vec![
                Some("str_citext"),
                Some(""),
                Some("abcdef"),
                Some("1234"),
                None,
            ])));
    }

    // test_ltree
    col += 1;
    if protocol == "csv" {
        assert!(result[0]
            .column(col)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .eq(&StringArray::from(vec![
                Some("A.B.C.D"),
                Some("A.B.E"),
                Some("A"),
                None, // CSV Protocol can't distinguish "" from NULL
                None,
            ])));
    } else {
        assert!(result[0]
            .column(col)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .eq(&StringArray::from(vec![
                Some("A.B.C.D"),
                Some("A.B.E"),
                Some("A"),
                Some(""),
                None,
            ])));
    }

    // test_lquery
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .eq(&StringArray::from(vec![
            Some("*.B.*"),
            Some("A.*"),
            Some("*"),
            Some("*.A"),
            None,
        ])));

    // test_ltxtquery
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .eq(&StringArray::from(vec![
            Some("A & B*"),
            Some("A | B"),
            Some("A@"),
            Some("A & B*"),
            None,
        ])));

    // test_varchararray (does not implement from_iter_primitive)
    col += 1;
    let b0: StringArray = vec![Some("str1"), Some("str2")].into();
    let b1: StringArray = vec![
        Some("0123456789"),
        Some("abcdefghijklmnopqrstuvwxyz"),
        Some("!@#$%^&*()_-+=~`:;<>?/"),
    ]
    .into();
    let b2: StringArray = vec![Some(""), Some("  ")].into();
    let b3: StringArray = vec![Some("👨‍🍳👨‍🍳👨‍🍳👨"), Some(""), None].into();
    let mut builder: LargeListBuilder<StringBuilder> =
        LargeListBuilder::with_capacity(StringBuilder::new(), 5);
    builder.append_value(&b0);
    builder.append_value(&b1);
    builder.append_value(&b2);
    builder.append_value(&b3);
    builder.append_null();

    let array = builder.finish();

    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap()
        .eq(&array));

    // test_textarray (does not implement from_iter_primitive)
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap()
        .eq(&array));

    // test_name (does not implement from_iter_primitive)
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .eq(&StringArray::from(vec![
            Some("0"), // 👨‍🍳 is 3 char
            Some("21"),
            Some("someName"),
            Some("101203203-1212323-22131235"),
            None,
        ])));

    // test_inet
    col += 1;
    assert!(result[0]
        .column(col)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .eq(&StringArray::from(vec![
            Some("192.168.1.1"),
            Some("10.0.0.0/24"),
            Some("2001:db8::1"),
            Some("2001:db8::/32"),
            None,
        ])));
}

#[test]
fn test_postgres_json_arrays_arrow() {
    let dburl = test_db::postgres_url();
    let rows = r#"
        (VALUES
            (1, ARRAY['{ "a": 1 }', NULL, 'null', '"null"', '"ünï,{x},\"q\",\\"', '[1, true]']::json[]),
            (2, ARRAY[]::json[]),
            (3, NULL::json[]),
            (4, ARRAY[NULL]::json[])
        ) AS t(id, v) ORDER BY id
    "#;
    let mut builder = LargeListBuilder::new(StringBuilder::new());
    builder.append_value([
        Some(r#"{"a":1}"#),
        None,
        Some("null"),
        Some(r#""null""#),
        Some(r#""ünï,{x},\"q\",\\""#),
        Some("[1,true]"),
    ]);
    builder.append_value::<[Option<&str>; 0], &str>([]);
    builder.append_null();
    builder.append_value([None::<&str>]);
    let expected = builder.finish();

    for protocol in ["binary", "csv", "cursor", "simple"] {
        let conn = parse_source(&dburl, Some(protocol)).unwrap();
        for pg_type in ["json", "jsonb"] {
            let query = format!("SELECT id, v::{pg_type}[] AS arr FROM {rows}");
            let result = get_arrow(&conn, None, &[CXQuery::naked(query)], None)
                .unwrap_or_else(|e| panic!("{protocol}, {pg_type}: {e}"))
                .arrow()
                .unwrap();
            assert_eq!(result.len(), 1, "{protocol}, {pg_type}");
            let array = result[0]
                .column(1)
                .as_any()
                .downcast_ref::<LargeListArray>()
                .unwrap();
            assert_eq!(array, &expected, "{protocol}, {pg_type}");
        }
    }
}

fn verfiy_pgvector_results(result: Vec<RecordBatch>, _protocol: &str) {
    let rb = &result[0];
    let mut col = 0;

    assert!(result.len() == 1);
    assert!(rb.columns().len() == 5); // id + 4 vector types

    // Verify id column
    assert!(rb
        .column(col)
        .as_any()
        .downcast_ref::<Int32Array>()
        .unwrap()
        .eq(&Int32Array::from(vec![1, 2])));

    // Verify dense_vector column
    col += 1;
    let dense_vector = rb
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap();
    let dense_vector_value = dense_vector.value(0);
    let dense_vector_values = dense_vector_value
        .as_any()
        .downcast_ref::<Float32Array>()
        .unwrap();
    let expected = vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0];
    for (i, val) in expected.iter().enumerate() {
        assert_eq!(dense_vector_values.value(i), *val);
    }
    assert!(dense_vector.is_null(1));

    // Verify half_vector column
    col += 1;
    let half_vector = rb
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap();
    let half_vector_value = half_vector.value(0);
    let half_vector_values = half_vector_value
        .as_any()
        .downcast_ref::<Float32Array>()
        .unwrap();
    let expected = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
    for (i, val) in expected.iter().enumerate() {
        assert_eq!(half_vector_values.value(i), *val);
    }
    assert!(half_vector.is_null(1));

    // Verify binary_vector column
    col += 1;
    let binary_vector = rb
        .column(col)
        .as_any()
        .downcast_ref::<LargeBinaryArray>()
        .unwrap();
    let binary_vector_value = binary_vector.value(0);
    let expected = [170, 128];
    for (i, val) in expected.iter().enumerate() {
        assert_eq!(binary_vector_value[i], *val);
    }
    assert!(binary_vector.is_null(1));

    // Verify sparse_vector column
    col += 1;
    let sparse_vector = rb
        .column(col)
        .as_any()
        .downcast_ref::<LargeListArray>()
        .unwrap();
    let sparse_vector_value = sparse_vector.value(0);
    let sparse_vector_value = sparse_vector_value
        .as_any()
        .downcast_ref::<Float32Array>()
        .unwrap();
    let expected = [1.0, 0.0, 2.0, 0.0, 3.0];
    for (i, val) in expected.iter().enumerate() {
        assert_eq!(sparse_vector_value.value(i), *val);
    }
    assert!(sparse_vector.is_null(1));
}

#[test]
fn test_postgres_pre_execution_queries() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let queries = [
        CXQuery::naked("SELECT CAST(name AS TEXT) AS name, CAST(setting AS INTEGER) AS setting FROM pg_settings WHERE name IN ('statement_timeout', 'idle_in_transaction_session_timeout') ORDER BY name"),
    ];

    let pre_execution_queries = [
        String::from("SET SESSION statement_timeout = 2151"),
        String::from("SET SESSION idle_in_transaction_session_timeout = 2252"),
    ];

    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let builder = PostgresSource::<BinaryProtocol, NoTls>::new(config, NoTls, 2).unwrap();
    let mut destination = ArrowDestination::new();
    let mut dispatcher = Dispatcher::<_, _, PostgresArrowTransport<BinaryProtocol, NoTls>>::new(
        builder,
        &mut destination,
        &queries,
        None,
    );

    dispatcher.set_pre_execution_queries(Some(&pre_execution_queries));

    dispatcher.run().expect("run dispatcher");

    let result = destination.arrow().unwrap();

    assert!(result.len() == 1);

    assert!(result[0]
        .column(1)
        .as_any()
        .downcast_ref::<Int32Array>()
        .unwrap()
        .eq(&Int32Array::from(vec![2252, 2151])));
}

#[test]
fn test_postgres_partitioned_pre_execution_queries() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let queries = [
        "SELECT CAST(name AS TEXT) AS name, CAST(setting AS INTEGER) AS setting FROM pg_settings WHERE name = 'statement_timeout'", 
        "SELECT CAST(name AS TEXT) AS name, CAST(setting AS INTEGER) AS setting FROM pg_settings WHERE name = 'idle_in_transaction_session_timeout'"
    ];

    let pre_execution_queries = [
        String::from("SET SESSION statement_timeout = 2151"),
        String::from("SET SESSION idle_in_transaction_session_timeout = 2252"),
    ];

    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let builder = PostgresSource::<BinaryProtocol, NoTls>::new(config, NoTls, 2).unwrap();
    let mut destination = ArrowDestination::new();
    let mut dispatcher = Dispatcher::<_, _, PostgresArrowTransport<BinaryProtocol, NoTls>>::new(
        builder,
        &mut destination,
        &queries,
        None,
    );

    dispatcher.set_pre_execution_queries(Some(&pre_execution_queries));

    dispatcher.run().expect("run dispatcher");

    let result = destination.arrow().unwrap();

    assert!(result.len() == 2);

    let mut result_map = std::collections::HashMap::new();
    for record_batch in result {
        let name = record_batch
            .column(0)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .value(0)
            .to_string();
        let setting = record_batch
            .column(1)
            .as_any()
            .downcast_ref::<Int32Array>()
            .unwrap()
            .value(0);
        result_map.insert(name, setting);
    }

    assert_eq!(result_map.get("statement_timeout"), Some(&2151));
    assert_eq!(
        result_map.get("idle_in_transaction_session_timeout"),
        Some(&2252)
    );
}

fn build_decimal_array(precision: u8, scale: i8, vals: Vec<Option<i128>>) -> Decimal128Array {
    let mut builder = Decimal128Builder::new()
        .with_precision_and_scale(precision, scale)
        .unwrap();

    for val in vals {
        match val {
            Some(v) => builder.append_value(v),
            None => builder.append_null(),
        }
    }

    builder.finish()
}

/// A column of a type ConnectorX cannot read is an error that names it and the
/// cast to use, not a panic (#492); with the cast, the query works.
#[test]
fn unsupported_type_is_an_error() {
    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };
    let source_conn = SourceConn::try_from(dburl.as_str()).unwrap();
    let query = "SELECT '<a>1</a>'::xml AS doc";
    let err = match get_arrow(&source_conn, None, &[CXQuery::naked(query)], None) {
        Ok(_) => panic!("expected an error for an xml column"),
        Err(e) => e.to_string(),
    };
    assert!(
        err.contains("column `doc` has Postgres type `xml`"),
        "{err}"
    );
    assert!(err.contains("`doc::text`"), "{err}");

    assert_eq!(
        query_single_string(&dburl, "SELECT ('<a>1</a>'::xml)::text AS doc"),
        "<a>1</a>"
    );
}

fn query_single_string(url: &str, query: &str) -> String {
    let source_conn = SourceConn::try_from(url).unwrap();
    let destination = get_arrow(&source_conn, None, &[CXQuery::naked(query)], None).unwrap();
    let batches = destination.arrow().unwrap();
    batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .value(0)
        .to_string()
}

/// A value containing a space must survive the URL rewriting: serializing the query
/// as `application/x-www-form-urlencoded` would turn the space into a literal `+`.
#[test]
fn url_param_with_space_reaches_the_server() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let url = format!("{dburl}?application_name=cx%20e2e&cxprotocol=binary");
    let application_name = query_single_string(
        &url,
        "SELECT application_name FROM pg_stat_activity WHERE pid = pg_backend_pid()",
    );

    assert_eq!(application_name, "cx e2e");
}

/// Session settings are passed as `options=-c name=value`, so the space between the
/// `-c` flag and its argument has to reach the server intact.
#[test]
fn url_options_param_is_applied_by_the_server() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let url = format!("{dburl}?options=-c%20statement_timeout%3D1234ms");
    let statement_timeout =
        query_single_string(&url, "SELECT current_setting('statement_timeout')");

    assert_eq!(statement_timeout, "1234ms");
}

/// An option upstream rust-postgres does not know about is a configuration error,
/// not a reason to panic.
#[test]
fn unknown_url_param_is_reported_as_an_error() {
    let url = Url::parse("postgresql://user:pass@localhost:5432/db?not_a_pg_option=1").unwrap();

    assert!(rewrite_tls_args(&url).is_err());
}

/// Connects directly, retrying while the test container restarts.
fn connect_with_retry(dburl: &str) -> postgres::Client {
    let mut attempts = 0;
    loop {
        match postgres::Client::connect(dburl, NoTls) {
            Ok(client) => return client,
            Err(e) if attempts < 60 => {
                attempts += 1;
                eprintln!("postgres not ready yet: {e}");
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            Err(e) => panic!("cannot connect to postgres: {e}"),
        }
    }
}

#[test]
fn test_postgres_pre_execution_queries_all_connections() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let mut client = connect_with_retry(&dburl);
    client
        .batch_execute(
            "DROP SCHEMA IF EXISTS cx_pre_exec CASCADE;
             CREATE SCHEMA cx_pre_exec;
             CREATE TABLE cx_pre_exec.only_here (id INT);
             INSERT INTO cx_pre_exec.only_here VALUES (1), (2), (3), (4), (5), (6);",
        )
        .unwrap();

    // Range lookup, metadata and partitions all need the pre-execution query to resolve
    // `only_here`.
    let pre_execution_queries = [String::from("SET search_path TO cx_pre_exec")];
    let origin_query = String::from("select * from only_here");

    let source_conn = parse_source(&dburl, None).unwrap();
    let part = PartitionQuery::new(&origin_query, "id", None, None, 2)
        .with_pre_execution_queries(Some(&pre_execution_queries));
    let queries = partition(&part, &source_conn).unwrap();
    assert_eq!(queries.len(), 2);

    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let builder = PostgresSource::<BinaryProtocol, NoTls>::new(config, NoTls, 2).unwrap();
    let mut destination = ArrowDestination::new();
    let mut dispatcher = Dispatcher::<_, _, PostgresArrowTransport<BinaryProtocol, NoTls>>::new(
        builder,
        &mut destination,
        &queries,
        Some(origin_query),
    );
    dispatcher.set_pre_execution_queries(Some(&pre_execution_queries));
    dispatcher.run().expect("run dispatcher");

    let nrows: usize = destination
        .arrow()
        .unwrap()
        .iter()
        .map(|batch| batch.num_rows())
        .sum();
    assert_eq!(nrows, 6);
}

#[test]
fn test_postgres_pre_execution_queries_result_rows() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };

    let mut client = connect_with_retry(&dburl);
    client
        .batch_execute(
            "DROP SCHEMA IF EXISTS cx_pre_exec_rows CASCADE;
             CREATE SCHEMA cx_pre_exec_rows;
             CREATE TABLE cx_pre_exec_rows.only_here (id INT);
             INSERT INTO cx_pre_exec_rows.only_here VALUES (1), (2), (3);",
        )
        .unwrap();

    // The row count connection must run the pre-execution queries too.
    let pre_execution_queries = [String::from("SET search_path TO cx_pre_exec_rows")];
    let url = Url::parse(dburl.as_str()).unwrap();
    let (config, _tls) = rewrite_tls_args(&url).unwrap();
    let mut source = PostgresSource::<BinaryProtocol, NoTls>::new(config, NoTls, 2).unwrap();
    source.set_origin_query(Some(String::from("select * from only_here")));
    source.set_pre_execution_queries(Some(&pre_execution_queries));
    assert_eq!(source.result_rows().unwrap(), Some(3));
}

/// A wrong password fails after `connect_timeout` instead of r2d2's default 30 s of retries, and
/// the error says why the connections failed (#710).
#[test]
fn test_postgres_connect_timeout_reports_the_login_error() {
    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };
    let mut url = Url::parse(&dburl).unwrap();
    url.set_password(Some("not-the-password")).unwrap();
    url.query_pairs_mut().append_pair("connect_timeout", "2");
    let conn = parse_source(url.as_str(), None).unwrap();
    let start = std::time::Instant::now();
    let Err(err) = get_arrow(&conn, None, &[CXQuery::naked("SELECT 1")], None) else {
        panic!("a wrong password should fail");
    };
    let elapsed = start.elapsed();
    assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
    let err = err.to_string();
    assert!(err.contains("password authentication failed"), "{err}");
}

fn postgis_url_or_skip() -> Option<String> {
    match test_db::postgis_url() {
        Ok(url) => Some(url),
        Err(e) => {
            eprintln!("Skipping PostGIS test: {e}");
            None
        }
    }
}

/// Each geometry column next to the server's own `ST_AsEWKB` of it, which is `bytea`.
const POSTGIS_QUERY: &str = "SELECT id, \
     geom, ST_AsEWKB(geom) AS geom_ewkb, \
     geom_srid, ST_AsEWKB(geom_srid) AS geom_srid_ewkb, \
     geog, ST_AsEWKB(geog::geometry) AS geog_ewkb \
     FROM postgis_types";

/// Read `POSTGIS_QUERY` with `protocol`, in two partitions on `id` if `partitioned`, and return
/// its rows sorted by `id`, each column as bytes.
fn read_postgis(dburl: &str, protocol: &str, partitioned: bool) -> Vec<Vec<Option<Vec<u8>>>> {
    let source_conn = parse_source(dburl, Some(protocol)).unwrap();
    let queries = if partitioned {
        let part = PartitionQuery::new(POSTGIS_QUERY, "id", None, None, 2);
        let queries = partition(&part, &source_conn).unwrap();
        assert_eq!(queries.len(), 2);
        queries
    } else {
        vec![CXQuery::naked(POSTGIS_QUERY)]
    };
    let destination =
        get_arrow(&source_conn, None, &queries, None).unwrap_or_else(|e| panic!("{protocol}: {e}"));
    let batches = destination.arrow().unwrap();

    let mut rows = vec![];
    for batch in &batches {
        for field in batch.schema().fields().iter().skip(1) {
            assert_eq!(
                field.data_type(),
                &arrow::datatypes::DataType::LargeBinary,
                "{protocol}: {}",
                field.name()
            );
        }
        let ids = batch
            .column(0)
            .as_any()
            .downcast_ref::<Int32Array>()
            .unwrap();
        for r in 0..batch.num_rows() {
            let mut row = vec![Some(ids.value(r).to_be_bytes().to_vec())];
            for c in 1..batch.num_columns() {
                let col = batch
                    .column(c)
                    .as_any()
                    .downcast_ref::<LargeBinaryArray>()
                    .unwrap();
                row.push((!col.is_null(r)).then(|| col.value(r).to_vec()));
            }
            rows.push(row);
        }
    }
    rows.sort();
    rows
}

/// PostGIS `geometry` and `geography` columns read as the EWKB the server itself produces, with
/// every protocol, whole or partitioned (#723).
#[test]
fn test_postgis_types_postgres() {
    let _ = env_logger::builder().is_test(true).try_init();
    let Some(dburl) = postgis_url_or_skip() else {
        return;
    };

    for protocol in ["binary", "csv", "cursor", "simple"] {
        for partitioned in [false, true] {
            let rows = read_postgis(&dburl, protocol, partitioned);
            let ctx = format!("{protocol}, partitioned: {partitioned}");
            assert_eq!(rows.len(), 4, "{ctx}");
            for row in &rows {
                // geom, geom_srid and geog equal ST_AsEWKB of themselves.
                for c in [1, 3, 5] {
                    assert_eq!(row[c], row[c + 1], "{ctx}: column {c}");
                }
            }

            // POINT(1 2) without an SRID is plain little-endian WKB.
            assert_eq!(
                hex::encode(rows[0][1].as_ref().unwrap()),
                "0101000000000000000000f03f0000000000000040",
                "{ctx}"
            );
            // An SRID survives: the type has the EWKB SRID flag, followed by 4326.
            for c in [3, 5] {
                let ewkb = rows[0][c].as_ref().unwrap();
                assert_eq!(ewkb[4] & 0x20, 0x20, "{ctx}: column {c}");
                assert_eq!(&ewkb[5..9], &4326u32.to_le_bytes(), "{ctx}: column {c}");
            }
            // Polygon (with a hole) and linestring: WKB type codes 3 and 2.
            assert_eq!(rows[1][1].as_ref().unwrap()[1], 3, "{ctx}");
            assert_eq!(rows[2][1].as_ref().unwrap()[1], 2, "{ctx}");
            // NULLs stay NULL.
            assert!(rows[3][1..].iter().all(Option::is_none), "{ctx}");
        }
    }
}

/// `interval` columns are read exactly, in Arrow's month/day/nanosecond intervals (#26), with
/// every protocol and, for the text ones, every `IntervalStyle`.
#[test]
fn test_postgres_interval() {
    use arrow::array::AsArray;
    use arrow::datatypes::{DataType, IntervalMonthDayNano, IntervalUnit};
    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };
    let query = "SELECT v::interval AS i, id FROM (VALUES
        (1, '1 year 2 mons 3 days 04:05:06.789'), (2, '-1 year -2 mons +3 days -04:05:06'),
        (3, '-3 days -04:05:06.5'), (4, '0'), (5, NULL), (6, '1 mon'), (7, '-100:00:00'),
        (8, '1 year 2 mons -3 days'), (9, '-0.000001 secs')) AS t (id, v) ORDER BY id";
    let hms = |h: i64, m: i64, ms: i64| ((h * 60 + m) * 60_000 + ms) * 1_000_000;
    let expected = [
        Some(IntervalMonthDayNano::new(14, 3, hms(4, 5, 6_789))),
        Some(IntervalMonthDayNano::new(-14, 3, -hms(4, 5, 6_000))),
        Some(IntervalMonthDayNano::new(0, -3, -hms(4, 5, 6_500))),
        Some(IntervalMonthDayNano::new(0, 0, 0)),
        None,
        Some(IntervalMonthDayNano::new(1, 0, 0)),
        Some(IntervalMonthDayNano::new(0, 0, -hms(100, 0, 0))),
        Some(IntervalMonthDayNano::new(14, -3, 0)),
        Some(IntervalMonthDayNano::new(0, 0, -1_000)),
    ];
    for protocol in ["binary", "csv", "cursor", "simple"] {
        for style in ["postgres", "postgres_verbose", "iso_8601", "sql_standard"] {
            let conn = connectorx::source_router::parse_source(&dburl, Some(protocol)).unwrap();
            let set_style = [format!("SET intervalstyle = {style}")];
            let batches = get_arrow(&conn, None, &[CXQuery::naked(query)], Some(&set_style))
                .unwrap()
                .arrow()
                .unwrap();
            assert_eq!(
                batches[0].schema().field(0).data_type(),
                &DataType::Interval(IntervalUnit::MonthDayNano)
            );
            let got: Vec<_> = batches
                .iter()
                .flat_map(|b| {
                    b.column(0)
                        .as_primitive::<arrow::datatypes::IntervalMonthDayNanoType>()
                        .iter()
                        .collect::<Vec<_>>()
                })
                .collect();
            assert_eq!(got, expected, "{protocol}, {style}");
        }
    }
}
