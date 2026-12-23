//! `numeric(p, s)` columns keep their declared precision and scale, and
//! values with more than 28 significant digits load exactly.
#![allow(dead_code, unused_imports)]

use arrow::{
    array::{Array, ArrayRef, ArrowPrimitiveType, Decimal128Array, PrimitiveArray, StringArray},
    datatypes::{DataType, Int32Type, Int64Type},
    record_batch::RecordBatch,
};
use connectorx::{
    arrow_batch_iter::ArrowBatchIter,
    destinations::arrow::ArrowDestination,
    partition::{partition, PartitionQuery},
    prelude::*,
    source_router::parse_source,
    sources::postgres::{
        rewrite_tls_args, BinaryProtocol, CSVProtocol, CursorProtocol, PostgresSource,
        SimpleProtocol,
    },
    sql::CXQuery,
    transports::PostgresArrowTransport,
};
use postgres::NoTls;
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

const COLUMNS: [&str; 5] = ["rate", "amount", "big", "plain", "small"];

const SELECT: &str = "SELECT id, rate, amount, big, plain, small FROM numeric_ps_cases";

const SELECT_WITH_RANGE: &str =
    "SELECT id, rate, amount, big, plain, small, int4range(id, id) AS r FROM numeric_ps_cases";

const REPEATED_AMOUNT: &str = "SELECT amount, amount FROM numeric_ps_cases ORDER BY id";

const REPEATED_AMOUNT_WITH_TEXT: &str =
    "SELECT amount, amount::text AS amount FROM numeric_ps_cases ORDER BY id";

const REPEATED_ALIAS: &str =
    "SELECT amount AS a, amount AS a, rate AS r FROM numeric_ps_cases ORDER BY id";

const REPEATED_ID: &str =
    "SELECT id, id, small AS unique_num, big AS unique_big FROM numeric_ps_cases ORDER BY id";

const REPEATED_WITH_RANGE: &str =
    "SELECT small, int4range(id, id) AS r, small FROM numeric_ps_cases ORDER BY id";

/// Same helper as in `test_postgres.rs` (each test binary is its own crate, so it
/// cannot be shared across files). The postgres testcontainer is reported ready
/// on the first `database system is ready to accept connections` line, which the
/// temporary instance from `initdb` prints; the entrypoint then stops that
/// instance, runs the init scripts and starts the real one, and connections made
/// in between are reset.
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

/// Creates the fixture once per test process. Tests run on parallel threads by
/// default, and `just coverage-integration` runs this target without
/// `--test-threads=1`, so a per-test `DROP`/`CREATE` of the same table would race.
fn setup_numeric_ps_cases(dburl: &str) {
    static SETUP: std::sync::Once = std::sync::Once::new();
    SETUP.call_once(|| {
        let mut client = connect_with_retry(dburl);
        client
            .batch_execute(
            "DROP TABLE IF EXISTS numeric_ps_cases;
             CREATE TABLE numeric_ps_cases (
                 id int,
                 rate numeric(38, 18),
                 amount numeric(10, 2),
                 big numeric(38, 0),
                 plain numeric,
                 small numeric(4, 2)
             );
             INSERT INTO numeric_ps_cases VALUES
                 (1, 0.123456789012345678, 12345678.91, 123456789012345678901234567890, 0.123456789012345678901234567, 1.25),
                 (2, -0.000000000000000001, -0.01, -99999999999999999999999999999999999999, -1.5, -7.50),
                 (3, 0, 0, 0, 0, 0),
                 (4, NULL, NULL, NULL, NULL, NULL),
                 (5, 123456789012345678.123456789012345678, 99999999.99, 99999999999999999999999999999999999999, 12345, 99.99);",
            )
            .unwrap();
    });
}

/// Loads `queries` through Arrow with the given protocol.
macro_rules! load_arrow {
    ($protocol:ty, $dburl:expr) => {
        |queries: &[CXQuery<String>], origin_query: Option<String>| -> ArrowDestination {
            let url = Url::parse($dburl.as_str()).unwrap();
            let (config, _tls) = rewrite_tls_args(&url).unwrap();
            let builder = PostgresSource::<$protocol, NoTls>::new(config, NoTls, 2).unwrap();
            let mut destination = ArrowDestination::new();
            let dispatcher = Dispatcher::<_, _, PostgresArrowTransport<$protocol, NoTls>>::new(
                builder,
                &mut destination,
                queries,
                origin_query,
            );
            dispatcher.run().expect("run dispatcher");
            destination
        }
    };
}

/// Loads `queries` through ArrowStream with the given protocol.
macro_rules! load_stream {
    ($protocol:ty, $dburl:expr) => {
        |queries: &[CXQuery<String>], origin_query: Option<String>| -> Vec<RecordBatch> {
            let url = Url::parse($dburl.as_str()).unwrap();
            let (config, _tls) = rewrite_tls_args(&url).unwrap();
            let source = PostgresSource::<$protocol, NoTls>::new(config, NoTls, 2).unwrap();
            let mut stream =
                ArrowBatchIter::<_, PostgresArrowStreamTransport<$protocol, NoTls>>::new(
                    source,
                    ArrowStreamDestination::new(),
                    origin_query,
                    queries,
                )
                .unwrap();
            stream.prepare();
            stream.map(|batch| batch.expect("next batch")).collect()
        }
    };
}

/// Asserts the declared types and the unscaled values of every row, sorted by `id`.
fn verify_numeric_ps(batches: Vec<RecordBatch>) {
    let schema = batches[0].schema();
    let expected_types = [
        ("rate", DataType::Decimal128(38, 18)),
        ("amount", DataType::Decimal128(10, 2)),
        ("big", DataType::Decimal128(38, 0)),
        ("plain", DataType::Decimal128(38, 10)),
        ("small", DataType::Decimal128(4, 2)),
    ];
    for (name, expected) in expected_types {
        assert_eq!(
            schema.field_with_name(name).unwrap().data_type(),
            &expected,
            "unexpected Arrow type for column {name}"
        );
    }

    let mut rows: Vec<[Option<i128>; 6]> = vec![];
    for batch in &batches {
        let ids = batch.column_by_name("id").unwrap();
        let ids: Vec<i128> = match ids.data_type() {
            DataType::Int32 => int_values::<Int32Type>(ids),
            // ArrowStream widens int4 to Int64
            DataType::Int64 => int_values::<Int64Type>(ids),
            other => panic!("unexpected Arrow type for column id: {other:?}"),
        };
        let columns: Vec<Decimal128Array> = COLUMNS
            .iter()
            .map(|name| {
                batch
                    .column_by_name(name)
                    .unwrap()
                    .as_any()
                    .downcast_ref::<Decimal128Array>()
                    .unwrap()
                    .clone()
            })
            .collect();
        for (row, id) in ids.iter().enumerate() {
            let mut values = [None; 6];
            values[0] = Some(*id);
            for (k, column) in columns.iter().enumerate() {
                values[k + 1] = if column.is_null(row) {
                    None
                } else {
                    Some(column.value(row))
                };
            }
            rows.push(values);
        }
    }
    rows.sort_by_key(|row| row[0]);

    let expected = vec![
        [
            Some(1),
            Some(123456789012345678),
            Some(1234567891),
            Some(123456789012345678901234567890),
            Some(1234567890),
            Some(125),
        ],
        [
            Some(2),
            Some(-1),
            Some(-1),
            Some(-99999999999999999999999999999999999999),
            Some(-15000000000),
            Some(-750),
        ],
        [Some(3), Some(0), Some(0), Some(0), Some(0), Some(0)],
        [Some(4), None, None, None, None, None],
        [
            Some(5),
            Some(123456789012345678123456789012345678),
            Some(9999999999),
            Some(99999999999999999999999999999999999999),
            Some(123450000000000),
            Some(9999),
        ],
    ];
    assert_eq!(rows, expected);
}

/// Values of an integer column, widened to `i128`.
fn int_values<T: ArrowPrimitiveType>(array: &ArrayRef) -> Vec<i128>
where
    T::Native: Into<i128>,
{
    array
        .as_any()
        .downcast_ref::<PrimitiveArray<T>>()
        .unwrap()
        .iter()
        .map(|value| value.unwrap().into())
        .collect()
}

/// `amount` of the five rows, unscaled at scale 10.
fn amount_at_scale_10() -> Vec<Option<i128>> {
    vec![
        Some(123_456_789_100_000_000),
        Some(-100_000_000),
        Some(0),
        None,
        Some(999_999_999_900_000_000),
    ]
}

/// A `numeric(p, s)` column whose output name is repeated stays on the unconstrained
/// `numeric` path: such a query ran before the fix and must keep running, with the
/// same `Decimal128(38, 10)` columns.
fn verify_repeated_name_keeps_old_path(batches: Vec<RecordBatch>) {
    // SELECT amount, amount FROM numeric_ps_cases ORDER BY id
    assert_eq!(batches[0].schema().fields().len(), 2);
    for field in batches[0].schema().fields() {
        assert_eq!(field.name(), "amount");
        assert_eq!(field.data_type(), &DataType::Decimal128(38, 10));
    }
    let mut columns: Vec<Vec<Option<i128>>> = vec![vec![], vec![]];
    for batch in &batches {
        assert_eq!(batch.num_columns(), 2);
        for (k, column) in batch.columns().iter().enumerate() {
            let column = column.as_any().downcast_ref::<Decimal128Array>().unwrap();
            for row in 0..column.len() {
                columns[k].push(if column.is_null(row) {
                    None
                } else {
                    Some(column.value(row))
                });
            }
        }
    }
    assert_eq!(columns, vec![amount_at_scale_10(), amount_at_scale_10()]);
}

/// A repeated name next to a text column of the same name: the same rule applies,
/// and the output names are kept as they are.
fn verify_repeated_name_with_text_column(batches: Vec<RecordBatch>) {
    // SELECT amount, amount::text AS amount FROM numeric_ps_cases ORDER BY id
    let schema = batches[0].schema();
    assert_eq!(schema.field(0).name(), "amount");
    assert_eq!(schema.field(0).data_type(), &DataType::Decimal128(38, 10));
    assert_eq!(schema.field(1).name(), "amount");
    assert_eq!(schema.field(1).data_type(), &DataType::Utf8);
    let mut amounts = vec![];
    let mut texts: Vec<Option<String>> = vec![];
    for batch in &batches {
        let column = batch
            .column(0)
            .as_any()
            .downcast_ref::<Decimal128Array>()
            .unwrap();
        for row in 0..column.len() {
            amounts.push(if column.is_null(row) {
                None
            } else {
                Some(column.value(row))
            });
        }
        let column = batch
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        for row in 0..column.len() {
            texts.push(if column.is_null(row) {
                None
            } else {
                Some(column.value(row).to_string())
            });
        }
    }
    assert_eq!(amounts, amount_at_scale_10());
    assert_eq!(
        texts,
        vec![
            Some("12345678.91".to_string()),
            Some("-0.01".to_string()),
            Some("0.00".to_string()),
            None,
            Some("99999999.99".to_string()),
        ]
    );
}

// Queries without a repeated name still get the declared precision and scale: see
// the plain, rewritten and partitioned queries in `numeric_ps_test!`.

macro_rules! numeric_ps_test {
    ($name:ident, $protocol:ty) => {
        #[test]
        fn $name() {
            let _ = env_logger::builder().is_test(true).try_init();

            let Some(dburl) = postgres_url_or_skip() else {
                return;
            };
            setup_numeric_ps_cases(&dburl);
            let load = load_arrow!($protocol, &dburl);

            // plain query
            verify_numeric_ps(load(&[CXQuery::naked(SELECT)], None).arrow().unwrap());

            // query that is wrapped by the text cast rewrite (the range column)
            verify_numeric_ps(
                load(&[CXQuery::naked(SELECT_WITH_RANGE)], None)
                    .arrow()
                    .unwrap(),
            );

            // partitioned query
            let source_conn = parse_source(&dburl, None).unwrap();
            let part = PartitionQuery::new(SELECT, "id", None, None, 2);
            let queries = partition(&part, &source_conn).unwrap();
            assert_eq!(queries.len(), 2);
            verify_numeric_ps(load(&queries, Some(SELECT.to_string())).arrow().unwrap());

            // repeated output names: the old path, names kept
            verify_repeated_name_keeps_old_path(
                load(&[CXQuery::naked(REPEATED_AMOUNT)], None)
                    .arrow()
                    .unwrap(),
            );
            verify_repeated_name_with_text_column(
                load(&[CXQuery::naked(REPEATED_AMOUNT_WITH_TEXT)], None)
                    .arrow()
                    .unwrap(),
            );
        }
    };
}

numeric_ps_test!(numeric_ps_binary, BinaryProtocol);
numeric_ps_test!(numeric_ps_csv, CSVProtocol);
numeric_ps_test!(numeric_ps_cursor, CursorProtocol);
numeric_ps_test!(numeric_ps_simple, SimpleProtocol);

/// Names and types of every column, in order.
fn columns(batches: &[RecordBatch]) -> Vec<(String, DataType)> {
    batches[0]
        .schema()
        .fields()
        .iter()
        .map(|field| (field.name().to_string(), field.data_type().clone()))
        .collect()
}

/// Unscaled values of decimal column `col`, in the order the query returns the rows.
fn decimal_values(batches: &[RecordBatch], col: usize) -> Vec<Option<i128>> {
    let mut values = vec![];
    for batch in batches {
        let column = batch
            .column(col)
            .as_any()
            .downcast_ref::<Decimal128Array>()
            .unwrap();
        for row in 0..column.len() {
            values.push(if column.is_null(row) {
                None
            } else {
                Some(column.value(row))
            });
        }
    }
    values
}

/// Values of a string column `col`, in the order the query returns the rows.
fn string_values(batches: &[RecordBatch], col: usize) -> Vec<Option<String>> {
    let mut values = vec![];
    for batch in batches {
        let column = batch
            .column(col)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        for row in 0..column.len() {
            values.push(if column.is_null(row) {
                None
            } else {
                Some(column.value(row).to_string())
            });
        }
    }
    values
}

/// `rate` of the five rows, unscaled at scale 18.
fn rate_at_scale_18() -> Vec<Option<i128>> {
    vec![
        Some(123_456_789_012_345_678),
        Some(-1),
        Some(0),
        None,
        Some(123_456_789_012_345_678_123_456_789_012_345_678),
    ]
}

/// `big` of the five rows, unscaled at scale 0.
fn big_at_scale_0() -> Vec<Option<i128>> {
    vec![
        Some(123456789012345678901234567890),
        Some(-99999999999999999999999999999999999999),
        Some(0),
        None,
        Some(99999999999999999999999999999999999999),
    ]
}

/// `small` of the five rows, unscaled at scale 10, the scale of the unconstrained path.
fn small_at_scale_10() -> Vec<Option<i128>> {
    vec![
        Some(12_500_000_000),
        Some(-75_000_000_000),
        Some(0),
        None,
        Some(999_900_000_000),
    ]
}

/// SELECT amount AS a, amount AS a, rate AS r FROM numeric_ps_cases ORDER BY id:
/// only the repeated columns fall back to Decimal128(38, 10).
fn verify_falls_back_per_column(batches: Vec<RecordBatch>) {
    assert_eq!(
        columns(&batches),
        [
            ("a".to_string(), DataType::Decimal128(38, 10)),
            ("a".to_string(), DataType::Decimal128(38, 10)),
            ("r".to_string(), DataType::Decimal128(38, 18)),
        ]
    );
    assert_eq!(decimal_values(&batches, 0), amount_at_scale_10());
    assert_eq!(decimal_values(&batches, 1), amount_at_scale_10());
    assert_eq!(decimal_values(&batches, 2), rate_at_scale_18());
}

/// SELECT id, id, small AS unique_num, big AS unique_big FROM numeric_ps_cases ORDER BY id:
/// a repeated name that is not a numeric(p, s) column sends nothing back.
fn verify_keeps_exact_numerics(batches: Vec<RecordBatch>, id_type: DataType) {
    assert_eq!(
        columns(&batches),
        [
            ("id".to_string(), id_type.clone()),
            ("id".to_string(), id_type),
            ("unique_num".to_string(), DataType::Decimal128(4, 2)),
            ("unique_big".to_string(), DataType::Decimal128(38, 0)),
        ]
    );
    assert_eq!(
        decimal_values(&batches, 2),
        vec![Some(125), Some(-750), Some(0), None, Some(9999)]
    );
    assert_eq!(decimal_values(&batches, 3), big_at_scale_0());
}

/// SELECT small, int4range(id, id) AS r, small FROM numeric_ps_cases ORDER BY id: the
/// text cast of the range column gets along with the repeated name.
fn verify_with_range_column(batches: Vec<RecordBatch>) {
    assert_eq!(
        columns(&batches),
        [
            ("small".to_string(), DataType::Decimal128(38, 10)),
            ("r".to_string(), DataType::Utf8),
            ("small".to_string(), DataType::Decimal128(38, 10)),
        ]
    );
    assert_eq!(decimal_values(&batches, 0), small_at_scale_10());
    assert_eq!(
        string_values(&batches, 1),
        vec![Some("empty".to_string()); 5]
    );
    assert_eq!(decimal_values(&batches, 2), small_at_scale_10());
}

/// Only the repeated `numeric(p, s)` columns of a query fall back to the old path;
/// the other ones keep their declared precision and scale. The text rewrite refers to
/// the columns of such a query by position, whatever else the query selects.
macro_rules! numeric_ps_repeated_name_test {
    ($protocol:ty, $repeated:ident, $unique:ident, $range:ident) => {
        #[test]
        fn $repeated() {
            let _ = env_logger::builder().is_test(true).try_init();

            let Some(dburl) = postgres_url_or_skip() else {
                return;
            };
            setup_numeric_ps_cases(&dburl);
            verify_falls_back_per_column(
                load_arrow!($protocol, &dburl)(&[CXQuery::naked(REPEATED_ALIAS)], None)
                    .arrow()
                    .unwrap(),
            );
        }

        #[test]
        fn $unique() {
            let _ = env_logger::builder().is_test(true).try_init();

            let Some(dburl) = postgres_url_or_skip() else {
                return;
            };
            setup_numeric_ps_cases(&dburl);
            verify_keeps_exact_numerics(
                load_arrow!($protocol, &dburl)(&[CXQuery::naked(REPEATED_ID)], None)
                    .arrow()
                    .unwrap(),
                DataType::Int32,
            );
        }

        #[test]
        fn $range() {
            let _ = env_logger::builder().is_test(true).try_init();

            let Some(dburl) = postgres_url_or_skip() else {
                return;
            };
            setup_numeric_ps_cases(&dburl);
            verify_with_range_column(
                load_arrow!($protocol, &dburl)(&[CXQuery::naked(REPEATED_WITH_RANGE)], None)
                    .arrow()
                    .unwrap(),
            );
        }
    };
}

numeric_ps_repeated_name_test!(
    BinaryProtocol,
    repeated_name_falls_back_per_column_binary,
    repeated_non_numeric_name_keeps_exact_numerics_binary,
    repeated_name_with_range_column_binary
);
numeric_ps_repeated_name_test!(
    CSVProtocol,
    repeated_name_falls_back_per_column_csv,
    repeated_non_numeric_name_keeps_exact_numerics_csv,
    repeated_name_with_range_column_csv
);
numeric_ps_repeated_name_test!(
    CursorProtocol,
    repeated_name_falls_back_per_column_cursor,
    repeated_non_numeric_name_keeps_exact_numerics_cursor,
    repeated_name_with_range_column_cursor
);
numeric_ps_repeated_name_test!(
    SimpleProtocol,
    repeated_name_falls_back_per_column_simple,
    repeated_non_numeric_name_keeps_exact_numerics_simple,
    repeated_name_with_range_column_simple
);

/// The ArrowStream destination takes the same declarations and values as Arrow.
macro_rules! numeric_ps_stream_test {
    ($name:ident, $protocol:ty) => {
        #[test]
        fn $name() {
            let _ = env_logger::builder().is_test(true).try_init();

            let Some(dburl) = postgres_url_or_skip() else {
                return;
            };
            setup_numeric_ps_cases(&dburl);
            let load = load_stream!($protocol, &dburl);

            // plain query
            verify_numeric_ps(load(&[CXQuery::naked(SELECT)], None));

            // query that is wrapped by the text cast rewrite (the range column)
            verify_numeric_ps(load(&[CXQuery::naked(SELECT_WITH_RANGE)], None));

            // partitioned query
            let source_conn = parse_source(&dburl, None).unwrap();
            let part = PartitionQuery::new(SELECT, "id", None, None, 2);
            let queries = partition(&part, &source_conn).unwrap();
            assert_eq!(queries.len(), 2);
            verify_numeric_ps(load(&queries, Some(SELECT.to_string())));

            // repeated output names
            verify_repeated_name_keeps_old_path(load(&[CXQuery::naked(REPEATED_AMOUNT)], None));
            verify_repeated_name_with_text_column(load(
                &[CXQuery::naked(REPEATED_AMOUNT_WITH_TEXT)],
                None,
            ));
            verify_falls_back_per_column(load(&[CXQuery::naked(REPEATED_ALIAS)], None));
            verify_keeps_exact_numerics(
                load(&[CXQuery::naked(REPEATED_ID)], None),
                DataType::Int64,
            );
            verify_with_range_column(load(&[CXQuery::naked(REPEATED_WITH_RANGE)], None));
        }
    };
}

numeric_ps_stream_test!(numeric_ps_stream_binary, BinaryProtocol);
numeric_ps_stream_test!(numeric_ps_stream_csv, CSVProtocol);
numeric_ps_stream_test!(numeric_ps_stream_cursor, CursorProtocol);
numeric_ps_stream_test!(numeric_ps_stream_simple, SimpleProtocol);

/// Postgres strips trailing zero digit groups from a value, so 10000 reaches the client as
/// the single group 1 of weight 1 and the binary decoder has to pad the missing groups. None
/// of the `numeric_ps_cases` values has such an encoding.
#[test]
fn binary_protocol_decodes_values_without_their_zero_groups() {
    let _ = env_logger::builder().is_test(true).try_init();

    let Some(dburl) = postgres_url_or_skip() else {
        return;
    };
    connect_with_retry(&dburl)
        .batch_execute(
            "DROP TABLE IF EXISTS numeric_ps_zero_groups;
             CREATE TABLE numeric_ps_zero_groups (
                 id int,
                 a numeric(10, 0),
                 b numeric(10, 2),
                 c numeric(10, 4),
                 d numeric(38, 18),
                 e numeric(20, 2)
             );
             INSERT INTO numeric_ps_zero_groups VALUES
                 (1, 10000, 10000.00, 12.0000, 1.000000000000000000, 100000000.00),
                 (2, 100000000, 0.05, 100.0000, 10000, 0.00),
                 (3, -10000, 150.00, 0.0001, -100000000, 250000.50),
                 (4, 0, 0.00, 0.0000, 0.000000000000000001, NULL);",
        )
        .unwrap();

    let load = load_arrow!(BinaryProtocol, &dburl);
    let batches = load(
        &[CXQuery::naked(
            "SELECT id, a, b, c, d, e FROM numeric_ps_zero_groups ORDER BY id",
        )],
        None,
    )
    .arrow()
    .unwrap();

    let schema = batches[0].schema();
    for (name, expected) in [
        ("a", DataType::Decimal128(10, 0)),
        ("b", DataType::Decimal128(10, 2)),
        ("c", DataType::Decimal128(10, 4)),
        ("d", DataType::Decimal128(38, 18)),
        ("e", DataType::Decimal128(20, 2)),
    ] {
        assert_eq!(
            schema.field_with_name(name).unwrap().data_type(),
            &expected,
            "{name}"
        );
    }
    assert_eq!(
        int_values::<Int32Type>(batches[0].column(0)),
        vec![1, 2, 3, 4]
    );
    // 10000, 100000000, -10000, 0
    assert_eq!(
        decimal_values(&batches, 1),
        vec![Some(10_000), Some(100_000_000), Some(-10_000), Some(0)]
    );
    // 10000.00, 0.05, 150.00, 0.00
    assert_eq!(
        decimal_values(&batches, 2),
        vec![Some(1_000_000), Some(5), Some(15_000), Some(0)]
    );
    // 12.0000, 100.0000, 0.0001, 0.0000
    assert_eq!(
        decimal_values(&batches, 3),
        vec![Some(120_000), Some(1_000_000), Some(1), Some(0)]
    );
    // 1, 10000, -100000000, 1e-18, each at scale 18
    let e18 = 10_i128.pow(18);
    assert_eq!(
        decimal_values(&batches, 4),
        vec![
            Some(e18),
            Some(10_000 * e18),
            Some(-100_000_000 * e18),
            Some(1)
        ]
    );
    // 100000000.00, 0.00, 250000.50, NULL
    assert_eq!(
        decimal_values(&batches, 5),
        vec![Some(10_000_000_000), Some(0), Some(25_000_050), None]
    );
}
