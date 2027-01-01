//! Source implementation for Postgres database, including the TLS support (client only).

mod connection;
mod copy_binary;
mod csv_rows;
mod errors;
mod interval;
mod pgpass;
pub mod plan;
mod raw;
mod typesystem;

pub use self::errors::PostgresSourceError;
pub use cidr_02::IpInet;
pub use connection::rewrite_tls_args;
pub use csv_rows::CsvRows;
pub use interval::PgInterval;
pub use pgvector::{Bit, HalfVector, SparseVector, Vector};
pub use typesystem::{numeric_typmod, NumericParams, PostgresTypePairs, PostgresTypeSystem, Wkb};

use crate::constants::DB_BUFFER_SIZE;
use crate::{
    data_order::DataOrder,
    errors::ConnectorXError,
    sources::{PartitionParser, Produce, Source, SourcePartition},
    sql::{count_query, CXQuery},
    typesystem::DecimalParams,
};
use anyhow::anyhow;
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use copy_binary::{decode_numeric_ps, BinaryCopyReader};
use csv::{ReaderBuilder, StringRecord, StringRecordsIntoIter};
use fehler::{throw, throws};
use hex::decode;
use log::debug;
use postgres::{
    fallible_iterator::FallibleIterator,
    tls::{MakeTlsConnect, TlsConnect},
    types::{FromSql, WrongType},
    Config, CopyOutReader, Row, RowIter, SimpleQueryMessage, Socket,
};
use r2d2::{Pool, PooledConnection};
use r2d2_postgres::PostgresConnectionManager;
use rust_decimal::Decimal;
use serde_json::{from_str, Value};
use sqlparser::dialect::PostgreSqlDialect;
use std::cell::Cell;
use std::collections::HashMap;
use std::convert::TryFrom;
use std::marker::PhantomData;
use uuid::Uuid;

/// Protocol - Binary based bulk load
pub enum BinaryProtocol {}

/// Protocol - CSV based bulk load
pub enum CSVProtocol {}

/// Protocol - use Cursor
pub enum CursorProtocol {}

/// Protocol - use Simple Query
pub enum SimpleProtocol {}

/// How a protocol carries a `numeric(p, s)` column: as text, through a `::text` cast in the
/// query, or in the binary format of `COPY ... (FORMAT binary)`, which ConnectorX decodes
/// itself (see [`copy_binary`]).
trait NumericPsWire {
    const AS_TEXT: bool;
}

impl NumericPsWire for BinaryProtocol {
    const AS_TEXT: bool = false;
}

impl NumericPsWire for CSVProtocol {
    const AS_TEXT: bool = true;
}

impl NumericPsWire for CursorProtocol {
    const AS_TEXT: bool = true;
}

impl NumericPsWire for SimpleProtocol {
    const AS_TEXT: bool = true;
}

/// The declared scale of each `numeric(p, s)` column, for the parsers that read it as text.
fn numeric_scales(params: &[Option<NumericParams>]) -> Vec<Option<u8>> {
    params
        .iter()
        .map(|params| params.map(|params| params.scale))
        .collect()
}

type PgManager<C> = PostgresConnectionManager<C>;
type PgConn<C> = PooledConnection<PgManager<C>>;

macro_rules! impl_produce_unimplemented {
    ($(($protocol: ty, $t: ty, $msg: expr),)+) => {
        $(
            impl<'r> Produce<'r, $t> for $protocol {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> $t {
                   unimplemented!($msg);
                }
            }

            impl<'r> Produce<'r, Option<$t>> for $protocol {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                   unimplemented!($msg);
                }
            }
        )+
    };
}

impl_produce_unimplemented!(
    (PostgresCSVSourceParser<'_>, HashMap<String, Option<String>>, "Please use `cursor` protocol for hstore type"),
    (PostgresCSVSourceParser<'_>, Vector, "Please use `binary` protocol for vector type"),
    (PostgresCSVSourceParser<'_>, HalfVector, "Please use `binary` protocol for halfvector type"),
    (PostgresCSVSourceParser<'_>, Bit, "Please use `binary` protocol for bit type"),
    (PostgresCSVSourceParser<'_>, SparseVector, "Please use `binary` protocol for sparsevector type"),


    (PostgresSimpleSourceParser,HashMap<String, Option<String>>, "unimplemented"),
    (PostgresSimpleSourceParser,Value, "unimplemented"),
    (PostgresSimpleSourceParser, Vector, "Please use `binary` protocol for vector type"),
    (PostgresSimpleSourceParser, HalfVector, "Please use `binary` protocol for halfvector type"),
    (PostgresSimpleSourceParser, Bit, "Please use `binary` protocol for bit type"),
    (PostgresSimpleSourceParser, SparseVector, "Please use `binary` protocol for sparsevector type"),

);

/// Wrap queries containing range or tsvector columns to cast those columns to `::text`,
/// and `numeric(p, s)` columns too unless the protocol reads them in binary
/// (`numeric_as_text`).
/// For example:
///   SELECT * FROM orders WHERE id < 2
/// becomes:
///   SELECT "id", "period"::text, "name" FROM (SELECT * FROM orders WHERE id < 2) AS _cx_sub
///
/// This makes binary and cursor protocols work without type-specific FromSql
/// implementations, and preserves the text representation for CSV and simple.
/// On the protocols that read `numeric(p, s)` as text it travels this way, so values
/// with more than 28 significant digits never pass through a `rust_decimal::Decimal`. The
/// binary protocol leaves those columns alone and decodes them from the COPY stream.
///
/// The wrapper refers to the columns of the subquery by name, which is ambiguous as
/// soon as an output name is repeated. Such a query gets a name for every column by
/// position instead, and the select list gives the output columns their names back:
///   SELECT "period", "period" FROM orders
/// becomes:
///   SELECT "_cx_col_0"::text AS "period", "_cx_col_1"::text AS "period"
///     FROM (SELECT "period", "period" FROM orders) AS _cx_sub("_cx_col_0", "_cx_col_1")
fn maybe_rewrite_text_query(
    query: &CXQuery<String>,
    names: &[String],
    schema: &[PostgresTypeSystem],
    numeric_as_text: bool,
) -> CXQuery<String> {
    let text_mask: Vec<bool> = schema
        .iter()
        .map(|ts| {
            matches!(
                ts,
                PostgresTypeSystem::Range(_)
                    | PostgresTypeSystem::TsVector(_)
                    | PostgresTypeSystem::NumericPS(_)
            ) && (numeric_as_text || !matches!(ts, PostgresTypeSystem::NumericPS(_)))
        })
        .collect();

    if !text_mask.iter().any(|&cast| cast) {
        return query.clone();
    }

    let by_position = repeated_names(names).into_iter().any(|repeated| repeated);
    let cols: String = names
        .iter()
        .zip(text_mask.iter())
        .enumerate()
        .map(|(col, (name, cast))| {
            if by_position {
                let source = quote_ident(&column_alias(col));
                format!("{} AS {}", text_cast(source, *cast), quote_ident(name))
            } else {
                text_cast(quote_ident(name), *cast)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");

    let aliases = if by_position {
        let aliases: Vec<String> = (0..names.len())
            .map(|col| quote_ident(&column_alias(col)))
            .collect();
        format!("({})", aliases.join(", "))
    } else {
        String::new()
    };

    let rewritten = format!(
        "SELECT {} FROM ({}) AS _cx_sub{}",
        cols,
        query.as_str(),
        aliases
    );
    CXQuery::Wrapped(rewritten)
}

/// `source`, with a `::text` cast when the column needs one.
fn text_cast(source: String, cast: bool) -> String {
    if cast {
        format!("{source}::text")
    } else {
        source
    }
}

/// The name the text rewrite gives to the subquery column `col` when output names
/// are repeated, see [`maybe_rewrite_text_query`].
fn column_alias(col: usize) -> String {
    format!("_cx_col_{col}")
}

/// Whether the name of each column is also the name of another column.
fn repeated_names(names: &[String]) -> Vec<bool> {
    names
        .iter()
        .enumerate()
        .map(|(col, name)| names[..col].contains(name) || names[col + 1..].contains(name))
        .collect()
}

fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('\"', "\"\""))
}

/// Decode a `bytea` value in text form, in either output format: hex (`\x01ff`, the PostgreSQL
/// default) or escape (`\001\377`, used by Vertica and by PostgreSQL with `bytea_output = escape`).
/// In escape format a byte is itself, a doubled backslash, or a backslash and three octal digits.
#[throws(PostgresSourceError)]
fn decode_bytea_text(text: &str) -> Vec<u8> {
    if let Some(hex) = text.strip_prefix("\\x") {
        return decode(hex)?;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            out.push(bytes[i]);
            i += 1;
        } else if bytes.get(i + 1) == Some(&b'\\') {
            out.push(b'\\');
            i += 2;
        } else {
            match bytes.get(i + 1..i + 4) {
                Some(&[a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7']) => {
                    out.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
                    i += 4;
                }
                _ => throw!(anyhow!("invalid escape-format bytea value at byte {i}")),
            }
        }
    }
    out
}

#[cfg(test)]
mod bytea_text_tests {
    use super::decode_bytea_text;

    #[test]
    fn decodes_hex_format() {
        assert_eq!(decode_bytea_text("\\x0102ff").unwrap(), vec![1, 2, 255]);
        assert_eq!(decode_bytea_text("\\x").unwrap(), Vec::<u8>::new());
    }

    /// Vertica (and PostgreSQL with `bytea_output = escape`) write bytea in escape format.
    #[test]
    fn decodes_escape_format() {
        assert_eq!(
            decode_bytea_text("\\001\\002\\377").unwrap(),
            vec![1, 2, 255]
        );
        assert_eq!(decode_bytea_text("\\000").unwrap(), vec![0]);
        assert_eq!(decode_bytea_text("a\\\\b").unwrap(), b"a\\b".to_vec());
        assert_eq!(decode_bytea_text("\\\\A").unwrap(), b"\\A".to_vec());
        assert_eq!(decode_bytea_text("").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn rejects_malformed_escapes() {
        for bad in ["\\", "\\4", "\\12", "\\400", "\\08x", "a\\q"] {
            assert!(decode_bytea_text(bad).is_err(), "{bad:?}");
        }
    }
}

#[cfg(test)]
mod text_rewrite_tests {
    use super::{maybe_rewrite_text_query, quote_ident, repeated_names, PostgresTypeSystem};
    use crate::sql::CXQuery;

    #[test]
    fn quote_ident_escapes_embedded_quotes() {
        assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn rewrite_escapes_column_names_and_casts_only_ranges() {
        let q = CXQuery::Naked("SELECT 1".to_string());
        let names = vec!["plain".to_string(), "a\"b".to_string()];
        let schema = vec![
            PostgresTypeSystem::Int4(true),
            PostgresTypeSystem::Range(true),
        ];
        let rewritten = maybe_rewrite_text_query(&q, &names, &schema, true);
        assert_eq!(
            rewritten.as_str(),
            "SELECT \"plain\", \"a\"\"b\"::text FROM (SELECT 1) AS _cx_sub"
        );
    }

    #[test]
    fn rewrite_casts_tsvector_and_ranges() {
        let q = CXQuery::Wrapped("SELECT * FROM documents WHERE id < 2".to_string());
        let names = vec!["id".to_string(), "a\"b".to_string(), "period".to_string()];
        for nullable in [false, true] {
            let schema = vec![
                PostgresTypeSystem::Int4(false),
                PostgresTypeSystem::TsVector(nullable),
                PostgresTypeSystem::Range(nullable),
            ];
            assert_eq!(
                maybe_rewrite_text_query(&q, &names, &schema, true).as_str(),
                "SELECT \"id\", \"a\"\"b\"::text, \"period\"::text FROM (SELECT * FROM documents WHERE id < 2) AS _cx_sub"
            );
        }
    }

    #[test]
    fn rewrite_leaves_other_types_unchanged() {
        for q in [
            CXQuery::Naked("SELECT 'hello' AS text".to_string()),
            CXQuery::Wrapped("SELECT 'hello' AS text".to_string()),
        ] {
            let rewritten = maybe_rewrite_text_query(
                &q,
                &["text".to_string()],
                &[PostgresTypeSystem::Text(true)],
                true,
            );
            assert_eq!(rewritten.as_str(), q.as_str());
            assert_eq!(
                std::mem::discriminant(&rewritten),
                std::mem::discriminant(&q)
            );
        }
    }

    /// Constrained numerics travel as text; unconstrained ones keep their own type.
    #[test]
    fn rewrite_casts_constrained_numerics_only() {
        let q = CXQuery::Naked("SELECT * FROM t".to_string());
        let names = vec!["plain".to_string(), "amount".to_string()];
        let schema = vec![
            PostgresTypeSystem::Numeric(true),
            PostgresTypeSystem::NumericPS(true),
        ];
        assert_eq!(
            maybe_rewrite_text_query(&q, &names, &schema, true).as_str(),
            "SELECT \"plain\", \"amount\"::text FROM (SELECT * FROM t) AS _cx_sub"
        );
        assert_eq!(
            maybe_rewrite_text_query(
                &q,
                &names,
                &[
                    PostgresTypeSystem::Numeric(true),
                    PostgresTypeSystem::Numeric(true)
                ],
                true,
            )
            .as_str(),
            q.as_str()
        );
    }

    /// A repeated output name is ambiguous in the wrapper, so every column of the
    /// subquery gets a name by position; the output columns keep their names.
    #[test]
    fn rewrite_refers_to_repeated_names_by_position() {
        let q = CXQuery::Naked("SELECT id, period, period FROM orders".to_string());
        let names = vec!["id".to_string(), "period".to_string(), "period".to_string()];
        let schema = vec![
            PostgresTypeSystem::Int4(true),
            PostgresTypeSystem::Range(true),
            PostgresTypeSystem::Range(true),
        ];
        assert_eq!(
            maybe_rewrite_text_query(&q, &names, &schema, true).as_str(),
            "SELECT \"_cx_col_0\" AS \"id\", \"_cx_col_1\"::text AS \"period\", \
             \"_cx_col_2\"::text AS \"period\" FROM (SELECT id, period, period FROM orders) \
             AS _cx_sub(\"_cx_col_0\", \"_cx_col_1\", \"_cx_col_2\")"
        );
    }

    /// Only an exact repetition counts; names that differ in case do not.
    #[test]
    fn repeated_names_are_compared_exactly() {
        let names = ["a", "A", "a", "a\"b", "a\"b"].map(String::from);
        assert_eq!(repeated_names(&names), [true, false, true, true, true]);
        assert_eq!(repeated_names(&["a".to_string()]), [false]);
        assert!(repeated_names(&[]).is_empty());
    }

    /// The binary protocol decodes `numeric(p, s)` from the COPY stream, so those columns
    /// are not cast: a query with nothing else to cast is left as it is.
    #[test]
    fn rewrite_leaves_constrained_numerics_to_the_binary_protocol() {
        let q = CXQuery::Naked("SELECT * FROM t".to_string());
        let names = vec!["plain".to_string(), "amount".to_string()];
        let schema = vec![
            PostgresTypeSystem::Numeric(true),
            PostgresTypeSystem::NumericPS(false),
        ];
        let rewritten = maybe_rewrite_text_query(&q, &names, &schema, false);
        assert_eq!(rewritten.as_str(), q.as_str());
        assert_eq!(
            std::mem::discriminant(&rewritten),
            std::mem::discriminant(&q)
        );

        // Next to a range column, only the range is cast.
        let names = vec!["amount".to_string(), "period".to_string()];
        let schema = vec![
            PostgresTypeSystem::NumericPS(true),
            PostgresTypeSystem::Range(true),
        ];
        assert_eq!(
            maybe_rewrite_text_query(&q, &names, &schema, false).as_str(),
            "SELECT \"amount\", \"period\"::text FROM (SELECT * FROM t) AS _cx_sub"
        );
    }

    /// A repeated output name only matters to the wrapper, so on the binary protocol it is
    /// no reason to send a `numeric(p, s)` column through it.
    #[test]
    fn binary_protocol_wraps_nothing_for_a_repeated_name_and_a_numeric() {
        let q = CXQuery::Naked("SELECT id, id, big FROM t".to_string());
        let names = ["id", "id", "big"].map(String::from);
        let schema = [
            PostgresTypeSystem::Int4(true),
            PostgresTypeSystem::Int4(true),
            PostgresTypeSystem::NumericPS(true),
        ];
        assert_eq!(
            maybe_rewrite_text_query(&q, &names, &schema, false).as_str(),
            q.as_str()
        );
    }

    #[test]
    fn text_parsers_get_the_scale_of_each_constrained_numeric() {
        use super::{numeric_scales, NumericParams};
        let params = [
            None,
            Some(NumericParams {
                precision: 38,
                scale: 18,
            }),
            None,
        ];
        assert_eq!(numeric_scales(&params), [None, Some(18), None]);
        assert!(numeric_scales(&[]).is_empty());
    }
}

/// Multiply `acc` by ten and add `digit`, an ASCII byte; `None` when `digit` is not a
/// digit or the result does not fit an `i128`.
fn push_digit(acc: i128, digit: u8) -> Option<i128> {
    if !digit.is_ascii_digit() {
        return None;
    }
    acc.checked_mul(10)?.checked_add(i128::from(digit - b'0'))
}

/// Parse the text form of a `numeric(p, s)` value into the unscaled `i128` at `scale`.
/// Postgres prints at most `s` fractional digits for such a column, so the digits are
/// only padded with zeros, never rounded. `NaN` and (minus) `Infinity` have no
/// `Decimal128` counterpart and are rejected.
fn parse_scaled_decimal(s: &str, scale: u8) -> Result<i128, PostgresSourceError> {
    let cannot_parse =
        || PostgresSourceError::from(ConnectorXError::cannot_produce::<i128>(Some(s.to_string())));
    let (negative, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let (integer, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let padding = usize::from(scale).checked_sub(fraction.len());
    let Some(padding) = padding.filter(|_| !integer.is_empty()) else {
        return Err(cannot_parse());
    };
    let mut unscaled: i128 = 0;
    for digit in integer
        .bytes()
        .chain(fraction.bytes())
        .chain(std::iter::repeat_n(b'0', padding))
    {
        unscaled = push_digit(unscaled, digit).ok_or_else(cannot_parse)?;
    }
    Ok(if negative { -unscaled } else { unscaled })
}

/// Declared scale of the `numeric(p, s)` column `col`.
fn numeric_scale(scales: &[Option<u8>], col: usize) -> Result<u8, PostgresSourceError> {
    scales
        .get(col)
        .copied()
        .flatten()
        .ok_or_else(|| anyhow!("missing scale for numeric column {col}").into())
}

#[cfg(test)]
mod scaled_decimal_tests {
    use super::{numeric_scale, parse_scaled_decimal};

    fn parse(s: &str, scale: u8) -> i128 {
        parse_scaled_decimal(s, scale).unwrap()
    }

    /// Digits are padded with zeros up to the scale; the sign and zero are kept.
    #[test]
    fn parses_text_at_the_declared_scale() {
        assert_eq!(parse("0.123456789012345678", 18), 123456789012345678);
        assert_eq!(parse("-0.000000000000000001", 18), -1);
        assert_eq!(parse("12345678.91", 2), 1234567891);
        assert_eq!(parse("0.00", 2), 0);
        assert_eq!(parse("-0.00", 2), 0);
        assert_eq!(parse("0", 0), 0);
        assert_eq!(parse("5.", 0), 5);
        assert_eq!(parse("0000012.30", 2), 1230);
    }

    /// 38 significant digits fill an `i128` exactly, at any scale.
    #[test]
    fn keeps_38_significant_digits() {
        assert_eq!(
            parse("99999999999999999999999999999999999999", 0),
            10_i128.pow(38) - 1
        );
        assert_eq!(
            parse("-123456789012345678901234567890", 0),
            -123_456_789_012_345_678_901_234_567_890_i128
        );
        assert_eq!(
            parse("123456789012345678.123456789012345678", 18),
            123_456_789_012_345_678_123_456_789_012_345_678_i128
        );
        assert_eq!(parse("0.00000000000000000000000000000000000001", 38), 1);
    }

    /// Anything Postgres does not print for a `numeric(p, s)` column is an error rather
    /// than a rounded or made-up value.
    #[test]
    fn rejects_values_it_cannot_represent_exactly() {
        for (s, scale) in [
            ("NaN", 2),       // special value
            ("Infinity", 2),  // special value
            ("-Infinity", 2), // special value
            ("1.234", 2),     // more fractional digits than the scale
            ("1e3", 2),       // exponent notation
            ("", 2),          // empty
            (".5", 1),        // Postgres prints a leading zero
            ("1..2", 2),      // not a number
            ("--1", 2),       // not a number
            (
                "400000000000000000000000000000000000000", // beyond i128
                0,
            ),
            (
                "170141183460469231731687303715884105728", // i128::MAX + 1
                0,
            ),
        ] {
            assert!(
                parse_scaled_decimal(s, scale).is_err(),
                "{s:?} at scale {scale} should not parse"
            );
        }
    }

    #[test]
    fn looks_up_the_scale_of_a_constrained_numeric_only() {
        assert_eq!(numeric_scale(&[None, Some(2)], 1).unwrap(), 2);
        assert!(numeric_scale(&[None, Some(2)], 0).is_err());
        assert!(numeric_scale(&[None, Some(2)], 2).is_err());
        assert!(numeric_scale(&[], 0).is_err());
    }
}

// take a row and unwrap the interior field from column 0
fn convert_row<'b, R: TryFrom<usize> + postgres::types::FromSql<'b> + Clone>(row: &'b Row) -> R {
    let nrows: Option<R> = row.get(0);
    nrows.expect("Could not parse int result from count_query")
}

#[throws(PostgresSourceError)]
fn get_total_rows<C>(conn: &mut PgConn<C>, query: &CXQuery<String>) -> usize
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    let dialect = PostgreSqlDialect {};

    let row = conn.query_one(count_query(query, &dialect)?.as_str(), &[])?;
    let col = &row.columns()[0];
    let col_type = PostgresTypeSystem::for_column(col.name(), col.type_())?;
    match col_type {
        PostgresTypeSystem::Int2(_) => convert_row::<i16>(&row) as usize,
        PostgresTypeSystem::Int4(_) => convert_row::<i32>(&row) as usize,
        PostgresTypeSystem::Int8(_) => convert_row::<i64>(&row) as usize,
        _ => throw!(anyhow!(
            "The result of the count query was not an int, aborting."
        )),
    }
}

/// Source that reads from Postgres. `P` selects the protocol, `C` the TLS connector.
pub struct PostgresSource<P, C>
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    pool: Pool<PgManager<C>>,
    origin_query: Option<String>,
    queries: Vec<CXQuery<String>>,
    names: Vec<String>,
    schema: Vec<PostgresTypeSystem>,
    pg_schema: Vec<postgres::types::Type>,
    pre_execution_queries: Option<Vec<String>>,
    /// Whether the destination takes `numeric(p, s)` with its declared precision and scale.
    exact_decimals: bool,
    /// The `numeric(p, s)` declaration of each column, after [`Source::fetch_metadata`].
    numeric_params: Vec<Option<NumericParams>>,
    snapshot: Option<Snapshot<C>>,
    config: Config,
    /// A raw connection, when the binary protocol can read through raw connections (#1247): the
    /// partitions then do, and the pool only serves the schema lookup and the snapshot.
    raw: Option<raw::RawConn>,
    _protocol: PhantomData<P>,
}

/// A transaction whose snapshot every partition imports, so that the partitions, the schema
/// lookup and the row count all see the database in the same state (#1236). Its connection must
/// stay open until every partition has imported the snapshot.
struct Snapshot<C>
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    conn: PgConn<C>,
    id: String,
}

/// Start a `REPEATABLE READ` transaction on `conn` and export its snapshot. Returns `None`, with
/// `conn` back outside any transaction, when the server can't do this (Redshift and other
/// Postgres-compatible servers, or a pooler in statement mode); the partitions then run in
/// independent transactions, as before.
fn export_snapshot<C>(conn: &mut PgConn<C>) -> Option<String>
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    let exported = conn
        .batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .and_then(|_| conn.query_one("SELECT pg_export_snapshot()", &[]))
        .and_then(|row| row.try_get::<_, String>(0));
    match exported {
        Ok(id) => Some(id),
        Err(e) => {
            debug!("cannot export a snapshot, partitions will use separate transactions: {e}");
            let _ = conn.batch_execute("ROLLBACK");
            None
        }
    }
}

/// Takes a connection from the pool and runs the pre-execution queries on it.
#[throws(PostgresSourceError)]
fn pooled_conn<C>(
    pool: &Pool<PgManager<C>>,
    pre_execution_queries: &Option<Vec<String>>,
) -> PgConn<C>
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    let mut conn = pool.get()?;
    if let Some(pre_queries) = pre_execution_queries {
        for pre_query in pre_queries {
            conn.query(pre_query, &[])?;
        }
    }
    conn
}

impl<P, C> PostgresSource<P, C>
where
    P: 'static,
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    /// Create a source with a pool of up to `nconn` connections.
    #[throws(PostgresSourceError)]
    pub fn new(config: Config, tls: C, nconn: usize) -> Self {
        // The binary protocol reads through raw connections where it can. Try one now: if it
        // works, the partitions won't take connections from the pool, so it opens only one ahead.
        let raw = if std::any::TypeId::of::<P>() == std::any::TypeId::of::<BinaryProtocol>() {
            match raw::RawConn::connect(&config) {
                Ok(raw::Connect::Ready(conn)) => {
                    debug!("reading binary COPY output through raw connections");
                    Some(conn)
                }
                Ok(raw::Connect::Unsupported(reason)) => {
                    debug!("reading through tokio_postgres: {reason}");
                    None
                }
                Err(e) => {
                    // The pooled connection will run into the same problem and report it.
                    debug!("reading through tokio_postgres: raw connection failed: {e}");
                    None
                }
            }
        } else {
            None
        };
        let min_idle = if raw.is_some() { 1 } else { nconn as u32 };

        let manager = PostgresConnectionManager::new(config.clone(), tls);
        // One connection more than the partitions, for the transaction that exports the shared
        // snapshot. It is opened only when there is more than one partition.
        // tokio-postgres reads `connect_timeout` from the URL to bound each connect; the same
        // timeout bounds the pool's wait for a connection.
        let last_error = crate::sources::pool::LastError::default();
        let pool = crate::sources::pool::builder(nconn + 1, config.get_connect_timeout().copied())
            .min_idle(Some(min_idle))
            .error_handler(Box::new(last_error.clone()))
            .build(manager)
            .map_err(|e| last_error.explain(e))?;

        Self {
            pool,
            origin_query: None,
            queries: vec![],
            names: vec![],
            schema: vec![],
            pg_schema: vec![],
            pre_execution_queries: None,
            exact_decimals: false,
            numeric_params: vec![],
            snapshot: None,
            config,
            raw,
            _protocol: PhantomData,
        }
    }
}

/// `n` raw connections, opened in parallel, with the pre-execution queries run on each.
fn raw_connections(
    config: &Config,
    n: usize,
    pre_execution_queries: &Option<Vec<String>>,
) -> Result<Vec<Option<raw::RawConn>>, PostgresSourceError> {
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..n)
            .map(|_| scope.spawn(|| raw::RawConn::connect(config)))
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                match handle
                    .join()
                    .map_err(|_| anyhow!("opening a connection panicked"))??
                {
                    raw::Connect::Ready(mut conn) => {
                        for query in pre_execution_queries.iter().flatten() {
                            conn.batch_execute(query)?;
                        }
                        Ok(Some(conn))
                    }
                    raw::Connect::Unsupported(_) => Ok(None),
                }
            })
            .collect()
    })
}

impl<P, C> Source for PostgresSource<P, C>
where
    PostgresSourcePartition<P, C>:
        SourcePartition<TypeSystem = PostgresTypeSystem, Error = PostgresSourceError>,
    P: NumericPsWire + Send,
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::RowMajor];
    type Partition = PostgresSourcePartition<P, C>;
    type TypeSystem = PostgresTypeSystem;
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn set_data_order(&mut self, data_order: DataOrder) {
        if !matches!(data_order, DataOrder::RowMajor) {
            throw!(ConnectorXError::UnsupportedDataOrder(data_order));
        }
    }

    fn set_queries<Q: ToString>(&mut self, queries: &[CXQuery<Q>]) {
        self.queries = queries.iter().map(|q| q.map(Q::to_string)).collect();
    }

    fn set_origin_query(&mut self, query: Option<String>) {
        self.origin_query = query;
    }

    fn set_exact_decimals(&mut self, exact: bool) {
        self.exact_decimals = exact;
    }

    fn set_pre_execution_queries(&mut self, pre_execution_queries: Option<&[String]>) {
        self.pre_execution_queries = pre_execution_queries.map(|s| s.to_vec());
    }

    #[throws(PostgresSourceError)]
    fn fetch_metadata(&mut self) {
        assert!(!self.queries.is_empty());

        // With more than one partition, export a snapshot first and look up the schema inside it.
        let mut own = None;
        if self.snapshot.is_none() {
            let mut conn = pooled_conn(&self.pool, &self.pre_execution_queries)?;
            match (self.queries.len() > 1)
                .then(|| export_snapshot(&mut conn))
                .flatten()
            {
                Some(id) => self.snapshot = Some(Snapshot { conn, id }),
                None => own = Some(conn),
            }
        }
        let conn = match own.as_mut() {
            Some(conn) => conn,
            None => &mut self.snapshot.as_mut().expect("set above").conn,
        };
        let first_query = &self.queries[0];

        let stmt = conn.prepare(first_query.as_str())?;

        let (names, pg_types): (Vec<String>, Vec<postgres::types::Type>) = stmt
            .columns()
            .iter()
            .map(|col| (col.name().to_string(), col.type_().clone()))
            .unzip();
        let typmods: Vec<i32> = stmt
            .columns()
            .iter()
            .map(|col| col.type_modifier())
            .collect();

        self.schema = names
            .iter()
            .zip(&pg_types)
            .map(|(name, ty)| PostgresTypeSystem::for_column(name, ty))
            .collect::<Result<_, _>>()?;
        self.names = names;
        // numeric(p, s) is only exact when the destination can take (p, s); anything
        // else stays on the unconstrained numeric path. That also goes for a column
        // whose output name is repeated: `SELECT amount, amount FROM t` ran before
        // the fix and must keep returning the same Decimal128(38, 10) values. The
        // other numeric(p, s) columns of such a query keep their precision and
        // scale: the text rewrite addresses the columns of a query with a repeated
        // name by position (see `maybe_rewrite_text_query`).
        self.numeric_params = pg_types
            .iter()
            .zip(typmods)
            .zip(repeated_names(&self.names))
            .map(|((ty, typmod), repeated)| {
                if self.exact_decimals && !repeated && ty == &postgres::types::Type::NUMERIC {
                    numeric_typmod(typmod)
                } else {
                    None
                }
            })
            .collect();
        self.schema = pg_types
            .iter()
            .zip(&self.numeric_params)
            .map(|(ty, params)| match params {
                Some(_) => PostgresTypeSystem::NumericPS(true),
                None => PostgresTypeSystem::from(ty),
            })
            .collect();
        self.pg_schema = self
            .schema
            .iter()
            .zip(pg_types.iter())
            .map(|(t1, t2)| PostgresTypePairs(t2, t1).into())
            .collect();
    }

    #[throws(PostgresSourceError)]
    fn result_rows(&mut self) -> Option<usize> {
        match &self.origin_query {
            Some(q) => {
                let cxq = CXQuery::Naked(q.clone());
                let nrows = match self.snapshot.as_mut() {
                    Some(snapshot) => get_total_rows(&mut snapshot.conn, &cxq)?,
                    None => {
                        let mut conn = pooled_conn(&self.pool, &self.pre_execution_queries)?;
                        get_total_rows(&mut conn, &cxq)?
                    }
                };
                Some(nrows)
            }
            None => None,
        }
    }

    fn names(&self) -> Vec<String> {
        self.names.clone()
    }

    fn schema(&self) -> Vec<Self::TypeSystem> {
        self.schema.clone()
    }

    fn decimal_params(&self) -> Vec<Option<DecimalParams>> {
        if !self.exact_decimals {
            return Vec::new();
        }
        self.numeric_params
            .iter()
            .map(|params| {
                params.map(|params| DecimalParams {
                    precision: params.precision,
                    scale: params.scale as i8,
                })
            })
            .collect()
    }

    #[throws(PostgresSourceError)]
    fn partition(self) -> Vec<Self::Partition> {
        let mut ret = vec![];
        let snapshot = self.snapshot;
        let import = snapshot.as_ref().map(|snapshot| {
            format!(
                "BEGIN ISOLATION LEVEL REPEATABLE READ; SET TRANSACTION SNAPSHOT '{}'",
                snapshot.id.replace('\'', "''")
            )
        });
        // Raw connections for the partitions, if the one opened by `new` worked.
        let mut raws: Vec<Option<raw::RawConn>> = match self.raw {
            Some(mut first) => {
                for query in self.pre_execution_queries.iter().flatten() {
                    first.batch_execute(query)?;
                }
                let mut raws = vec![Some(first)];
                let more = self.queries.len().saturating_sub(1);
                raws.extend(raw_connections(
                    &self.config,
                    more,
                    &self.pre_execution_queries,
                )?);
                raws
            }
            None => vec![],
        };
        raws.reverse(); // so that `pop` hands them out in order
        for query in self.queries {
            let rewritten = maybe_rewrite_text_query(&query, &self.names, &self.schema, P::AS_TEXT);

            let mut partition = match raws.pop().flatten() {
                Some(mut conn) => {
                    if let Some(import) = &import {
                        // The exporting transaction is still open, so the import can't miss it.
                        conn.batch_execute(import)?;
                    }
                    PostgresSourcePartition::<P, C>::new_raw(
                        conn,
                        &rewritten,
                        &self.schema,
                        &self.pg_schema,
                    )
                }
                None => {
                    let mut conn = pooled_conn(&self.pool, &self.pre_execution_queries)?;
                    if let Some(import) = &import {
                        conn.batch_execute(import)?;
                    }
                    PostgresSourcePartition::<P, C>::new(
                        conn,
                        &rewritten,
                        &self.schema,
                        &self.pg_schema,
                    )
                }
            };
            partition.numeric_params = self.numeric_params.clone();
            ret.push(partition);
        }
        if let Some(mut snapshot) = snapshot {
            // Every partition holds the snapshot now; the exporting transaction can end.
            snapshot.conn.batch_execute("COMMIT")?;
        }
        ret
    }
}

/// One partition of a [`PostgresSource`].
pub struct PostgresSourcePartition<P, C>
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    /// The pooled connection, unless the partition reads through `raw`.
    conn: Option<PgConn<C>>,
    raw: Option<raw::RawConn>,
    query: CXQuery<String>,
    schema: Vec<PostgresTypeSystem>,
    pg_schema: Vec<postgres::types::Type>,
    nrows: usize,
    ncols: usize,
    /// The declaration of each `numeric(p, s)` column, see [`PostgresTypeSystem::NumericPS`].
    numeric_params: Vec<Option<NumericParams>>,
    _protocol: PhantomData<P>,
}

impl<P, C> PostgresSourcePartition<P, C>
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    /// Create a partition that runs `query` on `conn`.
    pub fn new(
        conn: PgConn<C>,
        query: &CXQuery<String>,
        schema: &[PostgresTypeSystem],
        pg_schema: &[postgres::types::Type],
    ) -> Self {
        Self {
            conn: Some(conn),
            raw: None,
            query: query.clone(),
            schema: schema.to_vec(),
            pg_schema: pg_schema.to_vec(),
            nrows: 0,
            ncols: schema.len(),
            numeric_params: vec![],
            _protocol: PhantomData,
        }
    }

    /// Create a partition that runs `query` on a raw connection (binary protocol only).
    fn new_raw(
        conn: raw::RawConn,
        query: &CXQuery<String>,
        schema: &[PostgresTypeSystem],
        pg_schema: &[postgres::types::Type],
    ) -> Self {
        Self {
            conn: None,
            raw: Some(conn),
            query: query.clone(),
            schema: schema.to_vec(),
            pg_schema: pg_schema.to_vec(),
            nrows: 0,
            ncols: schema.len(),
            numeric_params: vec![],
            _protocol: PhantomData,
        }
    }

    /// The pooled connection. Only the binary protocol reads through raw connections, so every
    /// other protocol has one.
    fn pooled(&mut self) -> &mut PgConn<C> {
        self.conn
            .as_mut()
            .expect("only binary partitions read through raw connections")
    }

    /// The row count of the partition's query.
    #[throws(PostgresSourceError)]
    fn count_rows(&mut self) -> usize {
        match self.raw.as_mut() {
            Some(raw) => {
                let sql = count_query(&self.query, &PostgreSqlDialect {})?;
                let value = raw
                    .query_value(sql.as_str())?
                    .ok_or_else(|| anyhow!("the count query returned no row"))?;
                value
                    .parse::<usize>()
                    .map_err(|_| anyhow!("the count query returned {value:?}"))?
            }
            None => {
                let query = self.query.clone();
                get_total_rows(self.pooled(), &query)?
            }
        }
    }
}

impl<C> SourcePartition for PostgresSourcePartition<BinaryProtocol, C>
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    type TypeSystem = PostgresTypeSystem;
    type Parser<'a> = PostgresBinarySourcePartitionParser<'a>;
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn result_rows(&mut self) -> () {
        self.nrows = self.count_rows()?;
    }

    #[throws(PostgresSourceError)]
    fn parser(&mut self) -> Self::Parser<'_> {
        let query = format!("COPY ({}) TO STDOUT WITH BINARY", self.query);
        let reader = match self.raw.as_mut() {
            Some(raw) => CopySource::Raw(raw.copy_out(&query)?),
            None => CopySource::Pooled(
                self.conn
                    .as_mut()
                    .expect("a partition has a connection")
                    .copy_out(&*query)?,
            ),
        };

        let mut parser =
            PostgresBinarySourcePartitionParser::new(reader, &self.pg_schema, &self.schema);
        parser.numeric_params = self.numeric_params.clone();
        parser
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}

impl<C> SourcePartition for PostgresSourcePartition<CSVProtocol, C>
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    type TypeSystem = PostgresTypeSystem;
    type Parser<'a> = PostgresCSVSourceParser<'a>;
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn result_rows(&mut self) {
        self.nrows = self.count_rows()?;
    }

    #[throws(PostgresSourceError)]
    fn parser(&mut self) -> Self::Parser<'_> {
        let query = format!("COPY ({}) TO STDOUT WITH CSV", self.query);
        let reader = self
            .conn
            .as_mut()
            .expect("a CSV partition has a pooled connection")
            .copy_out(&*query)?; // unless reading the data, it seems like issue the query is fast
        let iter = ReaderBuilder::new()
            .has_headers(false)
            .from_reader(CsvRows::new(reader, self.schema.len()))
            .into_records();

        let mut parser = PostgresCSVSourceParser::new(iter, &self.schema);
        parser.numeric_scales = numeric_scales(&self.numeric_params);
        parser
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}

impl<C> SourcePartition for PostgresSourcePartition<CursorProtocol, C>
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    type TypeSystem = PostgresTypeSystem;
    type Parser<'a> = PostgresRawSourceParser<'a>;
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn result_rows(&mut self) {
        self.nrows = self.count_rows()?;
    }

    #[throws(PostgresSourceError)]
    fn parser(&mut self) -> Self::Parser<'_> {
        let query = self.query.clone();
        let iter = self
            .conn
            .as_mut()
            .expect("a cursor partition has a pooled connection")
            .query_raw::<_, bool, _>(query.as_str(), vec![])?; // unless reading the data, it seems like issue the query is fast
        let mut parser = PostgresRawSourceParser::new(iter, &self.schema);
        parser.numeric_scales = numeric_scales(&self.numeric_params);
        parser
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}
/// Where binary `COPY` output comes from: a pooled `tokio_postgres` connection, or a raw one.
pub enum CopySource<'a> {
    /// Through `tokio_postgres`.
    Pooled(CopyOutReader<'a>),
    /// Straight from the socket, see [`raw`].
    Raw(raw::RawCopyOut<'a>),
}

impl std::io::Read for CopySource<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            CopySource::Pooled(r) => r.read(buf),
            CopySource::Raw(r) => r.read(buf),
        }
    }
}

impl std::io::BufRead for CopySource<'_> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        match self {
            CopySource::Pooled(r) => r.fill_buf(),
            CopySource::Raw(r) => r.fill_buf(),
        }
    }

    fn consume(&mut self, amt: usize) {
        match self {
            CopySource::Pooled(r) => r.consume(amt),
            CopySource::Raw(r) => r.consume(amt),
        }
    }
}

/// Parser for `COPY ... TO STDOUT (FORMAT binary)` output.
pub struct PostgresBinarySourcePartitionParser<'a> {
    copy: BinaryCopyReader<CopySource<'a>>,
    /// The Postgres type each column is requested as, which `FromSql` decodes from.
    types: Vec<postgres::types::Type>,
    /// Whether a column's type was checked against the Rust type it is read as. `accepts`
    /// compares type names for some types, so it runs once per column rather than per value.
    checked: Vec<Cell<bool>>,
    nrows: usize,
    ncols: usize,
    current_col: usize,
    current_row: usize,
    /// The declaration of each `numeric(p, s)` column, see `get_scaled_decimal`.
    numeric_params: Vec<Option<NumericParams>>,
}

impl<'a> PostgresBinarySourcePartitionParser<'a> {
    /// Wrap a binary copy stream whose columns have the Postgres types `pg_schema`.
    pub fn new(
        reader: CopySource<'a>,
        pg_schema: &[postgres::types::Type],
        schema: &[PostgresTypeSystem],
    ) -> Self {
        Self {
            copy: BinaryCopyReader::new(reader, pg_schema.len()),
            types: pg_schema.to_vec(),
            checked: vec![Cell::new(false); pg_schema.len()],
            nrows: 0,
            ncols: schema.len(),
            current_row: 0,
            current_col: 0,
            numeric_params: vec![],
        }
    }

    #[throws(PostgresSourceError)]
    fn next_loc(&mut self) -> (usize, usize) {
        let ret = (self.current_row, self.current_col);
        self.current_row += (self.current_col + 1) / self.ncols;
        self.current_col = (self.current_col + 1) % self.ncols;
        ret
    }

    /// Decode the value at `(ridx, cidx)` of the current batch.
    #[inline]
    fn get<'r, T: FromSql<'r>>(
        &'r self,
        ridx: usize,
        cidx: usize,
    ) -> Result<T, PostgresSourceError> {
        let ty = &self.types[cidx];
        if !self.checked[cidx].get() {
            if !T::accepts(ty) {
                throw!(anyhow!(
                    "error deserializing column {cidx}: {}",
                    WrongType::new::<T>(ty.clone())
                ));
            }
            self.checked[cidx].set(true);
        }
        match self.copy.value(ridx, cidx) {
            Some(raw) => T::from_sql(ty, raw),
            None => T::from_sql_null(ty),
        }
        .map_err(|e| anyhow!("error deserializing column {cidx}: {e}").into())
    }

    /// Decode a NUMERIC value of the current batch; `None` for NULL.
    #[inline]
    fn get_decimal(
        &self,
        ridx: usize,
        cidx: usize,
    ) -> Result<Option<Decimal>, PostgresSourceError> {
        if self.types[cidx] == postgres::types::Type::NUMERIC {
            match self.copy.value(ridx, cidx) {
                None => return Ok(None),
                Some(raw) => {
                    if let Some(v) = copy_binary::decode_numeric(raw) {
                        return Ok(Some(v));
                    }
                }
            }
        }
        self.get(ridx, cidx)
    }

    /// Decode the `numeric(p, s)` value of the current batch into its unscaled `i128`;
    /// `None` for NULL. The column arrives in the binary NUMERIC format, since the query is
    /// not rewritten for it.
    #[inline]
    fn get_scaled_decimal(
        &self,
        ridx: usize,
        cidx: usize,
    ) -> Result<Option<i128>, PostgresSourceError> {
        let params = self.numeric_params[cidx]
            .ok_or_else(|| anyhow!("missing numeric(p, s) declaration for column {cidx}"))?;
        let Some(raw) = self.copy.value(ridx, cidx) else {
            return Ok(None);
        };
        use copy_binary::ScaledNumericError::{Malformed, OutOfRange, Special};
        let cannot = |what: &str| {
            ConnectorXError::cannot_produce::<i128>(Some(format!(
                "{what} in a numeric({}, {}) column",
                params.precision, params.scale
            )))
        };
        Ok(Some(decode_numeric_ps(raw, params).map_err(
            |e| match e {
                Special => cannot("NaN or Infinity"),
                OutOfRange => cannot("a value that does not fit"),
                Malformed => cannot("malformed binary data"),
            },
        )?))
    }
}

impl<'a> PartitionParser<'a> for PostgresBinarySourcePartitionParser<'a> {
    type TypeSystem = PostgresTypeSystem;
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        assert!(self.current_col == 0);
        let remaining_rows = self.nrows - self.current_row;
        if remaining_rows > 0 {
            return (remaining_rows, self.copy.is_finished());
        } else if self.copy.is_finished() {
            return (0, true);
        }

        self.nrows = self.copy.next_batch(DB_BUFFER_SIZE)?;
        self.current_row = 0;
        self.current_col = 0;

        (self.nrows, self.copy.is_finished())
    }
}

macro_rules! impl_produce {
    ($($t: ty,)+) => {
        $(
            impl<'r, 'a> Produce<'r, $t> for PostgresBinarySourcePartitionParser<'a> {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> $t {
                    let (ridx, cidx) = self.next_loc()?;
                    let val = self.get(ridx, cidx)?;
                    val
                }
            }

            impl<'r, 'a> Produce<'r, Option<$t>> for PostgresBinarySourcePartitionParser<'a> {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    let (ridx, cidx) = self.next_loc()?;
                    let val = self.get(ridx, cidx)?;
                    val
                }
            }
        )+
    };
}

impl_produce!(
    i8,
    i16,
    i32,
    i64,
    u32,
    f32,
    f64,
    bool,
    &'r str,
    Vec<u8>,
    NaiveTime,
    Uuid,
    Value,
    IpInet,
    Vector,
    HalfVector,
    Bit,
    SparseVector,
    Wkb,
    PgInterval,
    Vec<Option<bool>>,
    Vec<Option<i16>>,
    Vec<Option<i32>>,
    Vec<Option<i64>>,
    Vec<Option<Decimal>>,
    Vec<Option<f32>>,
    Vec<Option<f64>>,
    Vec<Option<String>>,
    Vec<Option<Value>>,
    Vec<Option<NaiveDate>>,
);

impl<'r> Produce<'r, Decimal> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Decimal {
        let (ridx, cidx) = self.next_loc()?;
        match self.get_decimal(ridx, cidx)? {
            Some(v) => v,
            None => self.get(ridx, cidx)?, // NULL: `FromSql` raises the usual error
        }
    }
}

impl<'r> Produce<'r, Option<Decimal>> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<Decimal> {
        let (ridx, cidx) = self.next_loc()?;
        self.get_decimal(ridx, cidx)?
    }
}

impl<'r> Produce<'r, NaiveDateTime> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> NaiveDateTime {
        let (ridx, cidx) = self.next_loc()?;
        let val = self.get(ridx, cidx)?;
        match val {
            postgres::types::Timestamp::PosInfinity => NaiveDateTime::MAX,
            postgres::types::Timestamp::NegInfinity => NaiveDateTime::MIN,
            postgres::types::Timestamp::Value(t) => t,
        }
    }
}

impl<'r> Produce<'r, Option<NaiveDateTime>> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<NaiveDateTime> {
        let (ridx, cidx) = self.next_loc()?;
        let val = self.get(ridx, cidx)?;
        match val {
            Some(postgres::types::Timestamp::PosInfinity) => Some(NaiveDateTime::MAX),
            Some(postgres::types::Timestamp::NegInfinity) => Some(NaiveDateTime::MIN),
            Some(postgres::types::Timestamp::Value(t)) => t,
            None => None,
        }
    }
}

impl<'r> Produce<'r, DateTime<Utc>> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> DateTime<Utc> {
        let (ridx, cidx) = self.next_loc()?;
        let val = self.get(ridx, cidx)?;
        match val {
            postgres::types::Timestamp::PosInfinity => DateTime::<Utc>::MAX_UTC,
            postgres::types::Timestamp::NegInfinity => DateTime::<Utc>::MIN_UTC,
            postgres::types::Timestamp::Value(t) => t,
        }
    }
}

impl<'r> Produce<'r, Option<DateTime<Utc>>> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<DateTime<Utc>> {
        let (ridx, cidx) = self.next_loc()?;
        let val = self.get(ridx, cidx)?;
        match val {
            Some(postgres::types::Timestamp::PosInfinity) => Some(DateTime::<Utc>::MAX_UTC),
            Some(postgres::types::Timestamp::NegInfinity) => Some(DateTime::<Utc>::MIN_UTC),
            Some(postgres::types::Timestamp::Value(t)) => t,
            None => None,
        }
    }
}

impl<'r> Produce<'r, NaiveDate> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> NaiveDate {
        let (ridx, cidx) = self.next_loc()?;
        let val = self.get(ridx, cidx)?;
        match val {
            postgres::types::Date::PosInfinity => NaiveDate::MAX,
            postgres::types::Date::NegInfinity => NaiveDate::MIN,
            postgres::types::Date::Value(t) => t,
        }
    }
}

impl<'r> Produce<'r, Option<NaiveDate>> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<NaiveDate> {
        let (ridx, cidx) = self.next_loc()?;
        let val = self.get(ridx, cidx)?;
        match val {
            Some(postgres::types::Date::PosInfinity) => Some(NaiveDate::MAX),
            Some(postgres::types::Date::NegInfinity) => Some(NaiveDate::MIN),
            Some(postgres::types::Date::Value(t)) => t,
            None => None,
        }
    }
}

impl Produce<'_, HashMap<String, Option<String>>> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;
    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> HashMap<String, Option<String>> {
        unimplemented!("Please use `cursor` protocol for hstore type");
    }
}

impl Produce<'_, Option<HashMap<String, Option<String>>>>
    for PostgresBinarySourcePartitionParser<'_>
{
    type Error = PostgresSourceError;
    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> Option<HashMap<String, Option<String>>> {
        unimplemented!("Please use `cursor` protocol for hstore type");
    }
}

/// Parser for `COPY ... TO STDOUT (FORMAT csv)` output.
pub struct PostgresCSVSourceParser<'a> {
    iter: StringRecordsIntoIter<CsvRows<CopyOutReader<'a>>>,
    rowbuf: Vec<StringRecord>,
    ncols: usize,
    current_col: usize,
    current_row: usize,
    is_finished: bool,
    /// The scale of each `numeric(p, s)` column, see [`parse_scaled_decimal`].
    numeric_scales: Vec<Option<u8>>,
}

impl<'a> PostgresCSVSourceParser<'a> {
    /// Wrap a CSV copy stream.
    pub fn new(
        iter: StringRecordsIntoIter<CsvRows<CopyOutReader<'a>>>,
        schema: &[PostgresTypeSystem],
    ) -> Self {
        Self {
            iter,
            rowbuf: Vec::with_capacity(DB_BUFFER_SIZE),
            ncols: schema.len(),
            current_row: 0,
            current_col: 0,
            is_finished: false,
            numeric_scales: vec![],
        }
    }

    #[throws(PostgresSourceError)]
    fn next_loc(&mut self) -> (usize, usize) {
        let ret = (self.current_row, self.current_col);
        self.current_row += (self.current_col + 1) / self.ncols;
        self.current_col = (self.current_col + 1) % self.ncols;
        ret
    }
}

impl<'a> PartitionParser<'a> for PostgresCSVSourceParser<'a> {
    type Error = PostgresSourceError;
    type TypeSystem = PostgresTypeSystem;

    #[throws(PostgresSourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        assert!(self.current_col == 0);
        let remaining_rows = self.rowbuf.len() - self.current_row;
        if remaining_rows > 0 {
            return (remaining_rows, self.is_finished);
        } else if self.is_finished {
            return (0, self.is_finished);
        }

        if !self.rowbuf.is_empty() {
            self.rowbuf.drain(..);
        }
        for _ in 0..DB_BUFFER_SIZE {
            if let Some(row) = self.iter.next() {
                self.rowbuf.push(row?);
            } else {
                self.is_finished = true;
                break;
            }
        }
        self.current_row = 0;
        self.current_col = 0;
        (self.rowbuf.len(), self.is_finished)
    }
}

macro_rules! impl_csv_produce {
    ($($t: ty,)+) => {
        $(
            impl<'r, 'a> Produce<'r, $t> for PostgresCSVSourceParser<'a> {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> $t {
                    let (ridx, cidx) = self.next_loc()?;
                    self.rowbuf[ridx][cidx].parse().map_err(|_| {
                        ConnectorXError::cannot_produce::<$t>(Some(self.rowbuf[ridx][cidx].into()))
                    })?
                }
            }

            impl<'r, 'a> Produce<'r, Option<$t>> for PostgresCSVSourceParser<'a> {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    let (ridx, cidx) = self.next_loc()?;
                    match &self.rowbuf[ridx][cidx][..] {
                        "" => None,
                        v => Some(v.parse().map_err(|_| {
                            ConnectorXError::cannot_produce::<$t>(Some(self.rowbuf[ridx][cidx].into()))
                        })?),
                    }
                }
            }
        )+
    };
}

impl_csv_produce!(i8, i16, i32, i64, u32, f32, f64, Uuid, IpInet, Wkb, PgInterval,);

macro_rules! impl_csv_vec_produce {
    ($($t: ty,)+) => {
        $(
            impl<'r, 'a> Produce<'r, Vec<Option<$t>>> for PostgresCSVSourceParser<'a> {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&mut self) -> Vec<Option<$t>> {
                    let (ridx, cidx) = self.next_loc()?;
                    let s = &self.rowbuf[ridx][cidx][..];
                    match s {
                        s => parse_pg_array(s)
                            .ok_or_else(|| ConnectorXError::cannot_produce::<$t>(Some(s.into())))?
                            .into_iter()
                            .map(|v| match v {
                                None => Ok(None),
                                Some(v) => v.parse().map(Some).map_err(|_| ConnectorXError::cannot_produce::<$t>(Some(s.into()))),
                            })
                            .collect::<Result<Vec<Option<$t>>, ConnectorXError>>()?,
                    }
                }
            }

            impl<'r, 'a> Produce<'r, Option<Vec<Option<$t>>>> for PostgresCSVSourceParser<'a> {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&mut self) -> Option<Vec<Option<$t>>> {
                    let (ridx, cidx) = self.next_loc()?;
                    let s = &self.rowbuf[ridx][cidx][..];
                    match s {
                        "" => None,
                        s => Some(
                            parse_pg_array(s)
                                .ok_or_else(|| ConnectorXError::cannot_produce::<$t>(Some(s.into())))?
                                .into_iter()
                                .map(|v| match v {
                                    None => Ok(None),
                                    Some(v) => v.parse().map(Some).map_err(|_| ConnectorXError::cannot_produce::<$t>(Some(s.into()))),
                                })
                                .collect::<Result<Vec<Option<$t>>, ConnectorXError>>()?,
                        ),
                    }
                }
            }
        )+
    };
}

impl_csv_vec_produce!(i8, i16, i32, i64, f32, f64, Decimal, String, Value, NaiveDate,);

impl Produce<'_, bool> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> bool {
        let (ridx, cidx) = self.next_loc()?;
        let ret = match &self.rowbuf[ridx][cidx][..] {
            "t" => true,
            "f" => false,
            _ => throw!(ConnectorXError::cannot_produce::<bool>(Some(
                self.rowbuf[ridx][cidx].into()
            ))),
        };
        ret
    }
}

impl Produce<'_, Option<bool>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> Option<bool> {
        let (ridx, cidx) = self.next_loc()?;
        let ret = match &self.rowbuf[ridx][cidx][..] {
            "" => None,
            "t" => Some(true),
            "f" => Some(false),
            _ => throw!(ConnectorXError::cannot_produce::<bool>(Some(
                self.rowbuf[ridx][cidx].into()
            ))),
        };
        ret
    }
}

impl Produce<'_, Vec<Option<bool>>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> Vec<Option<bool>> {
        let (ridx, cidx) = self.next_loc()?;
        let s = &self.rowbuf[ridx][cidx][..];
        match s {
            "{}" => vec![],
            _ if s.len() < 3 => throw!(ConnectorXError::cannot_produce::<bool>(Some(s.into()))),
            s => s[1..s.len() - 1]
                .split(',')
                .map(|v| match v {
                    "NULL" => Ok(None),
                    "t" => Ok(Some(true)),
                    "f" => Ok(Some(false)),
                    _ => throw!(ConnectorXError::cannot_produce::<bool>(Some(s.into()))),
                })
                .collect::<Result<Vec<Option<bool>>, ConnectorXError>>()?,
        }
    }
}

impl Produce<'_, Option<Vec<Option<bool>>>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> Option<Vec<Option<bool>>> {
        let (ridx, cidx) = self.next_loc()?;
        let s = &self.rowbuf[ridx][cidx][..];
        match s {
            "" => None,
            "{}" => Some(vec![]),
            _ if s.len() < 3 => throw!(ConnectorXError::cannot_produce::<bool>(Some(s.into()))),
            s => Some(
                s[1..s.len() - 1]
                    .split(',')
                    .map(|v| match v {
                        "NULL" => Ok(None),
                        "t" => Ok(Some(true)),
                        "f" => Ok(Some(false)),
                        _ => throw!(ConnectorXError::cannot_produce::<bool>(Some(s.into()))),
                    })
                    .collect::<Result<Vec<Option<bool>>, ConnectorXError>>()?,
            ),
        }
    }
}

impl<'r> Produce<'r, Decimal> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Decimal {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx][..] {
            "Infinity" => Decimal::MAX,
            "-Infinity" => Decimal::MIN,
            v => v
                .parse()
                .map_err(|_| ConnectorXError::cannot_produce::<Decimal>(Some(v.into())))?,
        }
    }
}

impl<'r> Produce<'r, Option<Decimal>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<Decimal> {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx][..] {
            "" => None,
            "Infinity" => Some(Decimal::MAX),
            "-Infinity" => Some(Decimal::MIN),
            v => Some(
                v.parse()
                    .map_err(|_| ConnectorXError::cannot_produce::<Decimal>(Some(v.into())))?,
            ),
        }
    }
}

impl Produce<'_, DateTime<Utc>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> DateTime<Utc> {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx][..] {
            "infinity" => DateTime::<Utc>::MAX_UTC,
            "-infinity" => DateTime::<Utc>::MIN_UTC,
            // postgres csv return example: 1970-01-01 00:00:01+00
            v => format!("{}:00", v)
                .parse()
                .map_err(|_| ConnectorXError::cannot_produce::<DateTime<Utc>>(Some(v.into())))?,
        }
    }
}

impl Produce<'_, Option<DateTime<Utc>>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> Option<DateTime<Utc>> {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx][..] {
            "" => None,
            "infinity" => Some(DateTime::<Utc>::MAX_UTC),
            "-infinity" => Some(DateTime::<Utc>::MIN_UTC),
            v => {
                // postgres csv return example: 1970-01-01 00:00:01+00
                Some(format!("{}:00", v).parse().map_err(|_| {
                    ConnectorXError::cannot_produce::<DateTime<Utc>>(Some(v.into()))
                })?)
            }
        }
    }
}

impl Produce<'_, NaiveDate> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> NaiveDate {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx][..] {
            "infinity" => NaiveDate::MAX,
            "-infinity" => NaiveDate::MIN,
            v => NaiveDate::parse_from_str(v, "%Y-%m-%d")
                .map_err(|_| ConnectorXError::cannot_produce::<NaiveDate>(Some(v.into())))?,
        }
    }
}

impl Produce<'_, Option<NaiveDate>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> Option<NaiveDate> {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx][..] {
            "" => None,
            "infinity" => Some(NaiveDate::MAX),
            "-infinity" => Some(NaiveDate::MIN),
            v => Some(
                NaiveDate::parse_from_str(v, "%Y-%m-%d")
                    .map_err(|_| ConnectorXError::cannot_produce::<NaiveDate>(Some(v.into())))?,
            ),
        }
    }
}

impl Produce<'_, NaiveDateTime> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> NaiveDateTime {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx] {
            "infinity" => NaiveDateTime::MAX,
            "-infinity" => NaiveDateTime::MIN,
            v => NaiveDateTime::parse_from_str(v, "%Y-%m-%d %H:%M:%S%.f")
                .map_err(|_| ConnectorXError::cannot_produce::<NaiveDateTime>(Some(v.into())))?,
        }
    }
}

impl Produce<'_, Option<NaiveDateTime>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> Option<NaiveDateTime> {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx][..] {
            "" => None,
            "infinity" => Some(NaiveDateTime::MAX),
            "-infinity" => Some(NaiveDateTime::MIN),
            v => Some(
                NaiveDateTime::parse_from_str(v, "%Y-%m-%d %H:%M:%S%.f").map_err(|_| {
                    ConnectorXError::cannot_produce::<NaiveDateTime>(Some(v.into()))
                })?,
            ),
        }
    }
}

impl Produce<'_, NaiveTime> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> NaiveTime {
        let (ridx, cidx) = self.next_loc()?;
        NaiveTime::parse_from_str(&self.rowbuf[ridx][cidx], "%H:%M:%S%.f").map_err(|_| {
            ConnectorXError::cannot_produce::<NaiveTime>(Some(self.rowbuf[ridx][cidx].into()))
        })?
    }
}

impl Produce<'_, Option<NaiveTime>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> Option<NaiveTime> {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx][..] {
            "" => None,
            v => Some(
                NaiveTime::parse_from_str(v, "%H:%M:%S%.f")
                    .map_err(|_| ConnectorXError::cannot_produce::<NaiveTime>(Some(v.into())))?,
            ),
        }
    }
}

impl<'r> Produce<'r, &'r str> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> &'r str {
        let (ridx, cidx) = self.next_loc()?;
        &self.rowbuf[ridx][cidx]
    }
}

impl<'r> Produce<'r, Option<&'r str>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<&'r str> {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx][..] {
            "" => None,
            v => Some(v),
        }
    }
}

impl<'r> Produce<'r, Vec<u8>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Vec<u8> {
        let (ridx, cidx) = self.next_loc()?;
        decode(&self.rowbuf[ridx][cidx][2..])? // escape \x in the beginning
    }
}

impl<'r> Produce<'r, Option<Vec<u8>>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<Vec<u8>> {
        let (ridx, cidx) = self.next_loc()?;
        match &self.rowbuf[ridx][cidx] {
            // escape \x in the beginning, empty if None
            "" => None,
            v => Some(decode(&v[2..])?),
        }
    }
}

impl<'r> Produce<'r, Value> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Value {
        let (ridx, cidx) = self.next_loc()?;
        let v = &self.rowbuf[ridx][cidx];
        from_str(v).map_err(|_| ConnectorXError::cannot_produce::<Value>(Some(v.into())))?
    }
}

impl<'r> Produce<'r, Option<Value>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<Value> {
        let (ridx, cidx) = self.next_loc()?;

        match &self.rowbuf[ridx][cidx][..] {
            "" => None,
            v => {
                from_str(v).map_err(|_| ConnectorXError::cannot_produce::<Value>(Some(v.into())))?
            }
        }
    }
}

/// Parser for rows fetched through a cursor.
pub struct PostgresRawSourceParser<'a> {
    iter: RowIter<'a>,
    rowbuf: Vec<Row>,
    ncols: usize,
    current_col: usize,
    current_row: usize,
    is_finished: bool,
    /// The scale of each `numeric(p, s)` column, see [`parse_scaled_decimal`].
    numeric_scales: Vec<Option<u8>>,
}

impl<'a> PostgresRawSourceParser<'a> {
    /// Wrap a row iterator.
    pub fn new(iter: RowIter<'a>, schema: &[PostgresTypeSystem]) -> Self {
        Self {
            iter,
            rowbuf: Vec::with_capacity(DB_BUFFER_SIZE),
            ncols: schema.len(),
            current_row: 0,
            current_col: 0,
            is_finished: false,
            numeric_scales: vec![],
        }
    }

    #[throws(PostgresSourceError)]
    fn next_loc(&mut self) -> (usize, usize) {
        let ret = (self.current_row, self.current_col);
        self.current_row += (self.current_col + 1) / self.ncols;
        self.current_col = (self.current_col + 1) % self.ncols;
        ret
    }
}

impl<'a> PartitionParser<'a> for PostgresRawSourceParser<'a> {
    type TypeSystem = PostgresTypeSystem;
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        assert!(self.current_col == 0);
        let remaining_rows = self.rowbuf.len() - self.current_row;
        if remaining_rows > 0 {
            return (remaining_rows, self.is_finished);
        } else if self.is_finished {
            return (0, self.is_finished);
        }

        if !self.rowbuf.is_empty() {
            self.rowbuf.drain(..);
        }
        for _ in 0..DB_BUFFER_SIZE {
            if let Some(row) = self.iter.next()? {
                self.rowbuf.push(row);
            } else {
                self.is_finished = true;
                break;
            }
        }
        self.current_row = 0;
        self.current_col = 0;
        (self.rowbuf.len(), self.is_finished)
    }
}

macro_rules! impl_produce {
    ($($t: ty,)+) => {
        $(
            impl<'r, 'a> Produce<'r, $t> for PostgresRawSourceParser<'a> {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> $t {
                    let (ridx, cidx) = self.next_loc()?;
                    let row = &self.rowbuf[ridx];
                    let val = row.try_get(cidx)?;
                    val
                }
            }

            impl<'r, 'a> Produce<'r, Option<$t>> for PostgresRawSourceParser<'a> {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    let (ridx, cidx) = self.next_loc()?;
                    let row = &self.rowbuf[ridx];
                    let val = row.try_get(cidx)?;
                    val
                }
            }
        )+
    };
}

impl_produce!(
    i8,
    i16,
    i32,
    i64,
    u32,
    f32,
    f64,
    Decimal,
    bool,
    &'r str,
    Vec<u8>,
    NaiveTime,
    Uuid,
    Value,
    IpInet,
    Vector,
    HalfVector,
    Bit,
    SparseVector,
    Wkb,
    PgInterval,
    HashMap<String, Option<String>>,
    Vec<Option<bool>>,
    Vec<Option<String>>,
    Vec<Option<Value>>,
    Vec<Option<i16>>,
    Vec<Option<i32>>,
    Vec<Option<i64>>,
    Vec<Option<f32>>,
    Vec<Option<f64>>,
    Vec<Option<Decimal>>,
    Vec<Option<NaiveDate>>,
);

impl<'r> Produce<'r, DateTime<Utc>> for PostgresRawSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> DateTime<Utc> {
        let (ridx, cidx) = self.next_loc()?;
        let row = &self.rowbuf[ridx];
        let val: postgres::types::Timestamp<DateTime<Utc>> = row.try_get(cidx)?;
        match val {
            postgres::types::Timestamp::PosInfinity => DateTime::<Utc>::MAX_UTC,
            postgres::types::Timestamp::NegInfinity => DateTime::<Utc>::MIN_UTC,
            postgres::types::Timestamp::Value(t) => t,
        }
    }
}

impl<'r> Produce<'r, Option<DateTime<Utc>>> for PostgresRawSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<DateTime<Utc>> {
        let (ridx, cidx) = self.next_loc()?;
        let row = &self.rowbuf[ridx];
        let val = row.try_get(cidx)?;
        match val {
            Some(postgres::types::Timestamp::PosInfinity) => Some(DateTime::<Utc>::MAX_UTC),
            Some(postgres::types::Timestamp::NegInfinity) => Some(DateTime::<Utc>::MIN_UTC),
            Some(postgres::types::Timestamp::Value(t)) => t,
            None => None,
        }
    }
}

impl<'r> Produce<'r, NaiveDateTime> for PostgresRawSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> NaiveDateTime {
        let (ridx, cidx) = self.next_loc()?;
        let row = &self.rowbuf[ridx];
        let val: postgres::types::Timestamp<NaiveDateTime> = row.try_get(cidx)?;
        match val {
            postgres::types::Timestamp::PosInfinity => NaiveDateTime::MAX,
            postgres::types::Timestamp::NegInfinity => NaiveDateTime::MIN,
            postgres::types::Timestamp::Value(t) => t,
        }
    }
}

impl<'r> Produce<'r, Option<NaiveDateTime>> for PostgresRawSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<NaiveDateTime> {
        let (ridx, cidx) = self.next_loc()?;
        let row = &self.rowbuf[ridx];
        let val = row.try_get(cidx)?;
        match val {
            Some(postgres::types::Timestamp::PosInfinity) => Some(NaiveDateTime::MAX),
            Some(postgres::types::Timestamp::NegInfinity) => Some(NaiveDateTime::MIN),
            Some(postgres::types::Timestamp::Value(t)) => t,
            None => None,
        }
    }
}

impl<'r> Produce<'r, NaiveDate> for PostgresRawSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> NaiveDate {
        let (ridx, cidx) = self.next_loc()?;
        let row = &self.rowbuf[ridx];
        let val: postgres::types::Date<NaiveDate> = row.try_get(cidx)?;
        match val {
            postgres::types::Date::PosInfinity => NaiveDate::MAX,
            postgres::types::Date::NegInfinity => NaiveDate::MIN,
            postgres::types::Date::Value(t) => t,
        }
    }
}

impl<'r> Produce<'r, Option<NaiveDate>> for PostgresRawSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<NaiveDate> {
        let (ridx, cidx) = self.next_loc()?;
        let row = &self.rowbuf[ridx];
        let val = row.try_get(cidx)?;
        match val {
            Some(postgres::types::Date::PosInfinity) => Some(NaiveDate::MAX),
            Some(postgres::types::Date::NegInfinity) => Some(NaiveDate::MIN),
            Some(postgres::types::Date::Value(t)) => t,
            None => None,
        }
    }
}

impl<C> SourcePartition for PostgresSourcePartition<SimpleProtocol, C>
where
    C: MakeTlsConnect<Socket> + Clone + 'static + Sync + Send,
    C::TlsConnect: Send,
    C::Stream: Send,
    <C::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    type TypeSystem = PostgresTypeSystem;
    type Parser<'a> = PostgresSimpleSourceParser;
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn result_rows(&mut self) {
        self.nrows = self.count_rows()?;
    }

    #[throws(PostgresSourceError)]
    fn parser(&mut self) -> Self::Parser<'_> {
        let query = self.query.clone();
        let rows = self.pooled().simple_query(query.as_str())?; // unless reading the data, it seems like issue the query is fast
        let mut parser = PostgresSimpleSourceParser::new(rows, &self.schema);
        parser.numeric_scales = numeric_scales(&self.numeric_params);
        parser
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.ncols
    }
}

/// Parser for rows returned by the simple query protocol.
pub struct PostgresSimpleSourceParser {
    rows: Vec<SimpleQueryMessage>,
    ncols: usize,
    current_col: usize,
    current_row: usize,
    /// The scale of each `numeric(p, s)` column, see [`parse_scaled_decimal`].
    numeric_scales: Vec<Option<u8>>,
}
impl PostgresSimpleSourceParser {
    /// Wrap the messages returned by a simple query.
    pub fn new(rows: Vec<SimpleQueryMessage>, schema: &[PostgresTypeSystem]) -> Self {
        Self {
            rows,
            ncols: schema.len(),
            current_row: 0,
            current_col: 0,
            numeric_scales: vec![],
        }
    }

    #[throws(PostgresSourceError)]
    fn next_loc(&mut self) -> (usize, usize) {
        let ret = (self.current_row, self.current_col);
        self.current_row += (self.current_col + 1) / self.ncols;
        self.current_col = (self.current_col + 1) % self.ncols;
        ret
    }
}

impl PartitionParser<'_> for PostgresSimpleSourceParser {
    type TypeSystem = PostgresTypeSystem;
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        self.current_row = 0;
        self.current_col = 0;
        if !self.rows.is_empty() {
            if let SimpleQueryMessage::RowDescription(_) = &self.rows[0] {
                self.current_row = 1;
            }
        }

        (self.rows.len() - 1 - self.current_row, true) // last message is command complete
    }
}

macro_rules! impl_simple_produce {
    ($($t: ty,)+) => {
        $(
            impl<'r> Produce<'r, $t> for PostgresSimpleSourceParser {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> $t {
                    let (ridx, cidx) = self.next_loc()?;
                    let val = match &self.rows[ridx] {
                        SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                            Some(s) => s
                                .parse()
                                .map_err(|_| ConnectorXError::cannot_produce::<$t>(Some(s.into())))?,
                            None => throw!(anyhow!(
                                "Cannot parse NULL in NOT NULL column."
                            )),
                        },
                        SimpleQueryMessage::CommandComplete(c) => {
                            panic!("get command: {}", c);
                        }
                        _ => {
                            panic!("what?");
                        }
                    };
                    val
                }
            }

            impl<'r, 'a> Produce<'r, Option<$t>> for PostgresSimpleSourceParser {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> Option<$t> {
                    let (ridx, cidx) = self.next_loc()?;
                    let val = match &self.rows[ridx] {
                        SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                            Some(s) => Some(
                                s.parse()
                                    .map_err(|_| ConnectorXError::cannot_produce::<$t>(Some(s.into())))?,
                            ),
                            None => None,
                        },
                        SimpleQueryMessage::CommandComplete(c) => {
                            panic!("get command: {}", c);
                        }
                        _ => {
                            panic!("what?");
                        }
                    };
                    val
                }
            }
        )+
    };
}

impl_simple_produce!(i8, i16, i32, i64, u32, f32, f64, Uuid, IpInet, Wkb, PgInterval,);

impl<'r> Produce<'r, bool> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> bool {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => match s {
                    "t" => true,
                    "f" => false,
                    _ => throw!(ConnectorXError::cannot_produce::<bool>(Some(s.into()))),
                },
                None => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, Option<bool>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<bool> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => match s {
                    "t" => Some(true),
                    "f" => Some(false),
                    _ => throw!(ConnectorXError::cannot_produce::<bool>(Some(s.into()))),
                },
                None => None,
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, Decimal> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Decimal {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some("Infinity") => Decimal::MAX,
                Some("-Infinity") => Decimal::MIN,
                Some(s) => s
                    .parse()
                    .map_err(|_| ConnectorXError::cannot_produce::<Decimal>(Some(s.into())))?,
                None => throw!(anyhow!("Cannot parse NULL in NOT NULL column.")),
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, Option<Decimal>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<Decimal> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some("Infinity") => Some(Decimal::MAX),
                Some("-Infinity") => Some(Decimal::MIN),
                Some(s) => Some(
                    s.parse()
                        .map_err(|_| ConnectorXError::cannot_produce::<Decimal>(Some(s.into())))?,
                ),
                None => None,
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, &'r str> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> &'r str {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => s,
                None => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, Option<&'r str>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<&'r str> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => row.try_get(cidx)?,
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, Vec<u8>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Vec<u8> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => decode_bytea_text(s)?,
                None => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, Option<Vec<u8>>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<Vec<u8>> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => Some(decode_bytea_text(s)?),
                None => None,
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

fn rem_first_and_last(value: &str) -> &str {
    let mut chars = value.chars();
    chars.next();
    chars.next_back();
    chars.as_str()
}

/// Split a one-dimensional Postgres array literal in text output format, e.g.
/// `{a,NULL,"b,c","x\"y"}`, into its elements. Quoted elements are unescaped and
/// an unquoted `NULL` is a NULL element. Returns `None` if `s` is not such a literal
/// (including multi-dimensional arrays).
fn parse_pg_array(s: &str) -> Option<Vec<Option<std::borrow::Cow<'_, str>>>> {
    use std::borrow::Cow;

    let inner = s.strip_prefix('{')?.strip_suffix('}')?;
    let mut elems = vec![];
    if inner.is_empty() {
        return Some(elems);
    }
    let mut rest = inner;
    loop {
        let after;
        if let Some(quoted) = rest.strip_prefix('"') {
            let mut buf = String::new();
            let mut chars = quoted.char_indices();
            let end = loop {
                match chars.next()? {
                    (_, '\\') => buf.push(chars.next()?.1),
                    (i, '"') => break i + 1,
                    (_, c) => buf.push(c),
                }
            };
            elems.push(Some(Cow::Owned(buf)));
            after = &quoted[end..];
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            let elem = &rest[..end];
            if elem.is_empty() || elem.contains(['{', '}', '"', '\\']) {
                return None;
            }
            elems.push(if elem.eq_ignore_ascii_case("NULL") {
                None
            } else {
                Some(Cow::Borrowed(elem))
            });
            after = &rest[end..];
        }
        match after.strip_prefix(',') {
            Some(next) => rest = next,
            None if after.is_empty() => return Some(elems),
            None => return None,
        }
    }
}

#[cfg(test)]
mod pg_array_tests {
    use super::parse_pg_array;

    fn parse(s: &str) -> Option<Vec<Option<String>>> {
        parse_pg_array(s).map(|v| v.into_iter().map(|e| e.map(|e| e.into_owned())).collect())
    }

    #[test]
    fn parses_text_arrays() {
        let some = |s: &str| Some(s.to_string());
        assert_eq!(parse("{}"), Some(vec![]));
        assert_eq!(parse("{NULL}"), Some(vec![None]));
        assert_eq!(
            parse("{1,-2,NULL}"),
            Some(vec![some("1"), some("-2"), None])
        );
        assert_eq!(
            parse(r#"{a,NULL,"b,c","x\"y","back\\slash","{br}ace","NULL",""," sp "}"#),
            Some(vec![
                some("a"),
                None,
                some("b,c"),
                some("x\"y"),
                some("back\\slash"),
                some("{br}ace"),
                some("NULL"),
                some(""),
                some(" sp "),
            ])
        );
        assert_eq!(parse("{ünï,👨‍🍳}"), Some(vec![some("ünï"), some("👨‍🍳")]));
    }

    #[test]
    fn parses_json_array_elements() {
        assert_eq!(
            parse(r#"{"{\"a\": 1}",NULL,"null","\"ünï,{x},\\\"q\\\",\\\\\""}"#),
            Some(vec![
                Some(r#"{"a": 1}"#.into()),
                None,
                Some("null".into()),
                Some(r#""ünï,{x},\"q\",\\""#.into()),
            ])
        );
    }

    #[test]
    fn rejects_malformed_or_nested_arrays() {
        for bad in [
            "",
            "a",
            "{",
            "{a",
            "{a,}",
            "{,a}",
            r#"{"a}"#,
            r#"{"a"b}"#,
            "{{a},{b}}",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }
}

macro_rules! impl_simple_vec_produce {
    ($($t: ty,)+) => {
        $(
            impl<'r> Produce<'r, Vec<Option<$t>>> for PostgresSimpleSourceParser {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> Vec<Option<$t>> {
                    let (ridx, cidx) = self.next_loc()?;
                    let val = match &self.rows[ridx] {
                        SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                            Some(s) => match s{
                                "" => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
                                _ => parse_pg_array(s)
                                    .ok_or_else(|| ConnectorXError::cannot_produce::<Vec<$t>>(Some(s.into())))?
                                    .into_iter()
                                    .map(|v| match v {
                                        None => Ok(None),
                                        Some(v) => v.parse().map(Some).map_err(|_| ConnectorXError::cannot_produce::<Vec<$t>>(Some(s.into()))),
                                    })
                                    .collect::<Result<Vec<Option<$t>>, ConnectorXError>>()?
                            },
                            None => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
                        },
                        SimpleQueryMessage::CommandComplete(c) => {
                            panic!("get command: {}", c);
                        }
                        _ => {
                            panic!("what?");
                        }
                    };
                    val
                }
            }

            impl<'r, 'a> Produce<'r, Option<Vec<Option<$t>>>> for PostgresSimpleSourceParser {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> Option<Vec<Option<$t>>> {
                    let (ridx, cidx) = self.next_loc()?;
                    let val = match &self.rows[ridx] {

                        SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                            Some(s) => match s{
                                "" => None,
                                _ => Some(parse_pg_array(s)
                                    .ok_or_else(|| ConnectorXError::cannot_produce::<Vec<$t>>(Some(s.into())))?
                                    .into_iter()
                                    .map(|v| match v {
                                        None => Ok(None),
                                        Some(v) => v.parse().map(Some).map_err(|_| ConnectorXError::cannot_produce::<Vec<$t>>(Some(s.into()))),
                                    })
                                    .collect::<Result<Vec<Option<$t>>, ConnectorXError>>()?)
                            },
                            None => None,
                        },

                        SimpleQueryMessage::CommandComplete(c) => {
                            panic!("get command: {}", c);
                        }
                        _ => {
                            panic!("what?");
                        }
                    };
                    val
                }
            }
        )+
    };
}
impl_simple_vec_produce!(i16, i32, i64, f32, f64, Decimal, String, Value, NaiveDate,);

impl<'r> Produce<'r, Vec<Option<bool>>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Vec<Option<bool>> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => match s {
                    "" => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
                    "{}" => vec![],
                    _ => rem_first_and_last(s)
                        .split(',')
                        .map(|token| match token {
                            "NULL" => Ok(None),
                            "t" => Ok(Some(true)),
                            "f" => Ok(Some(false)),
                            _ => {
                                throw!(ConnectorXError::cannot_produce::<Vec<bool>>(Some(s.into())))
                            }
                        })
                        .collect::<Result<Vec<Option<bool>>, ConnectorXError>>()?,
                },
                None => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, Option<Vec<Option<bool>>>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<Vec<Option<bool>>> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => match s {
                    "" => None,
                    "{}" => Some(vec![]),
                    _ => Some(
                        rem_first_and_last(s)
                            .split(',')
                            .map(|token| match token {
                                "NULL" => Ok(None),
                                "t" => Ok(Some(true)),
                                "f" => Ok(Some(false)),
                                _ => {
                                    throw!(ConnectorXError::cannot_produce::<Vec<bool>>(Some(
                                        s.into()
                                    )))
                                }
                            })
                            .collect::<Result<Vec<Option<bool>>, ConnectorXError>>()?,
                    ),
                },
                None => None,
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, NaiveDate> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> NaiveDate {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => match s {
                    "infinity" => NaiveDate::MAX,
                    "-infinity" => NaiveDate::MIN,
                    s => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
                        ConnectorXError::cannot_produce::<NaiveDate>(Some(s.into()))
                    })?,
                },
                None => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, Option<NaiveDate>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<NaiveDate> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => match s {
                    "infinity" => Some(NaiveDate::MAX),
                    "-infinity" => Some(NaiveDate::MIN),
                    s => Some(NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
                        ConnectorXError::cannot_produce::<Option<NaiveDate>>(Some(s.into()))
                    })?),
                },
                None => None,
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, NaiveTime> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> NaiveTime {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => NaiveTime::parse_from_str(s, "%H:%M:%S%.f")
                    .map_err(|_| ConnectorXError::cannot_produce::<NaiveTime>(Some(s.into())))?,
                None => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, Option<NaiveTime>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<NaiveTime> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => Some(NaiveTime::parse_from_str(s, "%H:%M:%S%.f").map_err(|_| {
                    ConnectorXError::cannot_produce::<Option<NaiveTime>>(Some(s.into()))
                })?),
                None => None,
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, NaiveDateTime> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> NaiveDateTime {
        let (ridx, cidx) = self.next_loc()?;
        let val =
            match &self.rows[ridx] {
                SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                    Some(s) => match s {
                        "infinity" => NaiveDateTime::MAX,
                        "-infinity" => NaiveDateTime::MIN,
                        s => NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f").map_err(
                            |_| ConnectorXError::cannot_produce::<NaiveDateTime>(Some(s.into())),
                        )?,
                    },
                    None => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
                },
                SimpleQueryMessage::CommandComplete(c) => {
                    panic!("get command: {}", c);
                }
                _ => {
                    panic!("what?");
                }
            };
        val
    }
}

impl<'r> Produce<'r, Option<NaiveDateTime>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<NaiveDateTime> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(s) => match s {
                    "infinity" => Some(NaiveDateTime::MAX),
                    "-infinity" => Some(NaiveDateTime::MIN),
                    s => Some(
                        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f").map_err(|_| {
                            ConnectorXError::cannot_produce::<Option<NaiveDateTime>>(Some(s.into()))
                        })?,
                    ),
                },
                None => None,
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, DateTime<Utc>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> DateTime<Utc> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some("infinity") => DateTime::<Utc>::MAX_UTC,
                Some("-infinity") => DateTime::<Utc>::MIN_UTC,
                Some(s) => {
                    let time_string = format!("{}:00", s).to_owned();
                    let slice: &str = &time_string[..];
                    let time: DateTime<FixedOffset> =
                        DateTime::parse_from_str(slice, "%Y-%m-%d %H:%M:%S%.f%:z").unwrap();

                    time.with_timezone(&Utc)
                }
                None => throw!(anyhow!("Cannot parse NULL in non-NULL column.")),
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

impl<'r> Produce<'r, Option<DateTime<Utc>>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<DateTime<Utc>> {
        let (ridx, cidx) = self.next_loc()?;
        let val = match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some("infinity") => Some(DateTime::<Utc>::MAX_UTC),
                Some("-infinity") => Some(DateTime::<Utc>::MIN_UTC),
                Some(s) => {
                    let time_string = format!("{}:00", s).to_owned();
                    let slice: &str = &time_string[..];
                    let time: DateTime<FixedOffset> =
                        DateTime::parse_from_str(slice, "%Y-%m-%d %H:%M:%S%.f%:z").unwrap();

                    Some(time.with_timezone(&Utc))
                }
                None => None,
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        };
        val
    }
}

/// `numeric(p, s)` values arrive as text on every protocol, see
/// [`maybe_rewrite_text_query`]. They are parsed into the unscaled `i128` at the declared
/// scale, so they never pass through a 28-digit `Decimal`.
macro_rules! impl_produce_scaled_decimal {
    ($($parser:ty),+ $(,)?) => {
        $(
            impl<'r, 'a> Produce<'r, i128> for $parser {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> i128 {
                    let (ridx, cidx) = self.next_loc()?;
                    let scale = numeric_scale(&self.numeric_scales, cidx)?;
                    match self.rowbuf[ridx].try_get(cidx)? {
                        Some(val) => parse_scaled_decimal(val, scale)?,
                        None => throw!(anyhow!("Cannot parse NULL in NOT NULL column.")),
                    }
                }
            }

            impl<'r, 'a> Produce<'r, Option<i128>> for $parser {
                type Error = PostgresSourceError;

                #[throws(PostgresSourceError)]
                fn produce(&'r mut self) -> Option<i128> {
                    let (ridx, cidx) = self.next_loc()?;
                    let scale = numeric_scale(&self.numeric_scales, cidx)?;
                    match self.rowbuf[ridx].try_get(cidx)? {
                        Some(val) => Some(parse_scaled_decimal(val, scale)?),
                        None => None,
                    }
                }
            }
        )+
    };
}

impl_produce_scaled_decimal!(PostgresRawSourceParser<'a>,);

impl<'r> Produce<'r, i128> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> i128 {
        let (ridx, cidx) = self.next_loc()?;
        match self.get_scaled_decimal(ridx, cidx)? {
            Some(val) => val,
            None => throw!(anyhow!("Cannot parse NULL in NOT NULL column.")),
        }
    }
}

impl<'r> Produce<'r, Option<i128>> for PostgresBinarySourcePartitionParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<i128> {
        let (ridx, cidx) = self.next_loc()?;
        self.get_scaled_decimal(ridx, cidx)?
    }
}

impl<'r> Produce<'r, i128> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> i128 {
        let (ridx, cidx) = self.next_loc()?;
        let scale = numeric_scale(&self.numeric_scales, cidx)?;
        let val = &self.rowbuf[ridx][cidx];
        if val.is_empty() {
            throw!(anyhow!("Cannot parse NULL in NOT NULL column."));
        }
        parse_scaled_decimal(val, scale)?
    }
}

impl<'r> Produce<'r, Option<i128>> for PostgresCSVSourceParser<'_> {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&'r mut self) -> Option<i128> {
        let (ridx, cidx) = self.next_loc()?;
        let scale = numeric_scale(&self.numeric_scales, cidx)?;
        match &self.rowbuf[ridx][cidx][..] {
            "" => None,
            val => Some(parse_scaled_decimal(val, scale)?),
        }
    }
}

impl Produce<'_, i128> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> i128 {
        let (ridx, cidx) = self.next_loc()?;
        let scale = numeric_scale(&self.numeric_scales, cidx)?;
        match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(val) => parse_scaled_decimal(val, scale)?,
                None => throw!(anyhow!("Cannot parse NULL in NOT NULL column.")),
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        }
    }
}

impl Produce<'_, Option<i128>> for PostgresSimpleSourceParser {
    type Error = PostgresSourceError;

    #[throws(PostgresSourceError)]
    fn produce(&mut self) -> Option<i128> {
        let (ridx, cidx) = self.next_loc()?;
        let scale = numeric_scale(&self.numeric_scales, cidx)?;
        match &self.rows[ridx] {
            SimpleQueryMessage::Row(row) => match row.try_get(cidx)? {
                Some(val) => Some(parse_scaled_decimal(val, scale)?),
                None => None,
            },
            SimpleQueryMessage::CommandComplete(c) => {
                panic!("get command: {}", c);
            }
            _ => {
                panic!("what?");
            }
        }
    }
}
