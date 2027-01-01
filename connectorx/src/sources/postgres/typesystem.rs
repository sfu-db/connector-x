use crate::sources::postgres::{IpInet, PgInterval};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use postgres::types::Type;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

use pgvector::{Bit, HalfVector, SparseVector, Vector};

/// Column types of the Postgres source. The `bool` is `true` when the column is nullable.
#[derive(Copy, Clone, Debug)]
pub enum PostgresTypeSystem {
    /// Postgres `bool`.
    Bool(bool),
    /// Postgres `float4` (32-bit float).
    Float4(bool),
    /// Postgres `float8` (64-bit float).
    Float8(bool),
    /// Postgres `numeric`, read as a `Decimal`.
    Numeric(bool),
    /// Postgres `numeric(p, s)` with a declared precision and scale, read as an `i128`
    /// scaled by `10^s`. Unlike [`Decimal`], it holds up to 38 significant digits.
    /// Only produced when the destination asks for exact decimals.
    NumericPS(bool),
    /// Postgres `int2` (16-bit integer).
    Int2(bool),
    /// Postgres `int4` (32-bit integer).
    Int4(bool),
    /// Postgres `int8` (64-bit integer).
    Int8(bool),
    /// Postgres `oid` (unsigned 32-bit integer).
    UInt4(bool),
    /// Postgres `float4[]`.
    Float4Array(bool),
    /// Postgres `float8[]`.
    Float8Array(bool),
    /// Postgres `numeric[]`.
    NumericArray(bool),
    /// Postgres `bool[]`.
    BoolArray(bool),
    /// Postgres `int2[]`.
    Int2Array(bool),
    /// Postgres `int4[]`.
    Int4Array(bool),
    /// Postgres `int8[]`.
    Int8Array(bool),
    /// Postgres `varchar[]`.
    VarcharArray(bool),
    /// Postgres `text[]`.
    TextArray(bool),
    /// Postgres `json[]`.
    JSONArray(bool),
    /// Postgres `jsonb[]`.
    JSONBArray(bool),
    /// Postgres `date[]`.
    DateArray(bool),
    /// Postgres `date`.
    Date(bool),
    /// Postgres `"char"` (single byte), read as `i8`.
    Char(bool),
    /// Postgres `bpchar` (`char(n)`).
    BpChar(bool),
    /// Postgres `varchar`.
    VarChar(bool),
    /// Postgres `text`, also used for `citext`, `ltree`, `lquery`, `ltxtquery` and `name`.
    Text(bool),
    /// Postgres `bytea`.
    ByteA(bool),
    /// Postgres `time`.
    Time(bool),
    /// Postgres `interval`.
    Interval(bool),
    /// Postgres `timestamp` (without time zone).
    Timestamp(bool),
    /// Postgres `timestamptz`, read as UTC.
    TimestampTz(bool),
    /// Postgres `uuid`.
    UUID(bool),
    /// Postgres `json`.
    JSON(bool),
    /// Postgres `jsonb`.
    JSONB(bool),
    /// Postgres enum type, read as text.
    Enum(bool),
    /// Postgres `hstore`, read as a string map.
    HSTORE(bool),
    /// Postgres `name`, read as text. Not produced by type detection, which maps `name` to `Text`.
    Name(bool),
    /// Postgres `inet`.
    Inet(bool),
    /// Postgres range types (`int4range`, `numrange`, `tsrange`, ...), read as text.
    Range(bool),
    /// Postgres `tsvector`, read as text.
    TsVector(bool),
    /// pgvector `vector`.
    Vector(bool),
    /// pgvector `halfvec`.
    HalfVec(bool),
    /// Postgres `bit`, read as a pgvector `Bit`.
    Bit(bool),
    /// pgvector `sparsevec`.
    SparseVec(bool),
    /// PostGIS `geometry` or `geography`, read as EWKB bytes.
    Geometry(bool),
}

/// A PostGIS `geometry` or `geography` value as (E)WKB bytes: the format of PostGIS's binary
/// output (`geometry_send`), and, hex-encoded, of its text output. EWKB is WKB that may carry an
/// SRID; `shapely.from_wkb` and `geopandas.GeoSeries.from_wkb` read both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wkb(pub Vec<u8>);

impl<'a> postgres::types::FromSql<'a> for Wkb {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Wkb(raw.to_vec()))
    }

    /// PostGIS is an extension, so its types have no fixed OID; match them by name.
    fn accepts(ty: &Type) -> bool {
        matches!(ty.name(), "geometry" | "geography")
    }
}

/// Parses PostGIS's text output, hex-encoded EWKB (no `\x` prefix, unlike `bytea`).
impl std::str::FromStr for Wkb {
    type Err = hex::FromHexError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        hex::decode(s).map(Wkb)
    }
}

impl_typesystem! {
    system = PostgresTypeSystem,
    mappings = {
        { Int2 => i16 }
        { Int4 => i32 }
        { Int8 => i64 }
        { UInt4 => u32 }
        { Float4 => f32 }
        { Float8 => f64 }
        { Numeric => Decimal }
        { NumericPS => i128 }
        { BoolArray => Vec<Option<bool>> }
        { Int2Array => Vec<Option<i16>> }
        { Int4Array => Vec<Option<i32>> }
        { Int8Array => Vec<Option<i64>> }
        { Float4Array => Vec<Option<f32>> }
        { Float8Array => Vec<Option<f64>> }
        { NumericArray => Vec<Option<Decimal>> }
        { VarcharArray | TextArray => Vec<Option<String>>}
        { JSONArray | JSONBArray => Vec<Option<Value>> }
        { DateArray => Vec<Option<NaiveDate>> }
        { Bool => bool }
        { Char => i8 }
        { Text | BpChar | VarChar | Enum | Name | Range | TsVector => &'r str }
        { ByteA => Vec<u8> }
        { Time => NaiveTime }
        { Interval => PgInterval }
        { Timestamp => NaiveDateTime }
        { TimestampTz => DateTime<Utc> }
        { Date => NaiveDate }
        { UUID => Uuid }
        { JSON | JSONB => Value }
        { HSTORE => HashMap<String, Option<String>> }
        { Inet => IpInet }
        { Vector => Vector }
        { HalfVec => HalfVector }
        { Bit => Bit }
        { SparseVec => SparseVector }
        { Geometry => Wkb }
    }
}

impl PostgresTypeSystem {
    /// The ConnectorX type for a Postgres column type, or `None` when ConnectorX
    /// has no mapping for it (e.g. `money`, `xml`, Redshift's `SUPER`, #492).
    pub fn from_pg_type(ty: &Type) -> Option<PostgresTypeSystem> {
        use PostgresTypeSystem::*;
        Some(match ty.name() {
            "int2" => Int2(true),
            "int4" => Int4(true),
            "int8" => Int8(true),
            "oid" => UInt4(true),
            "float4" => Float4(true),
            "float8" => Float8(true),
            "numeric" => Numeric(true),
            "_bool" => BoolArray(true),
            "_int2" => Int2Array(true),
            "_int4" => Int4Array(true),
            "_int8" => Int8Array(true),
            "_float4" => Float4Array(true),
            "_float8" => Float8Array(true),
            "_numeric" => NumericArray(true),
            "_varchar" => VarcharArray(true),
            "_text" => TextArray(true),
            "_json" => JSONArray(true),
            "_jsonb" => JSONBArray(true),
            "_date" => DateArray(true),
            "bool" => Bool(true),
            "char" => Char(true),
            // `unknown` is the type of an untyped literal such as `SELECT 'x'` on
            // Greenplum and older Postgres; its wire format is plain text.
            "text" | "citext" | "ltree" | "lquery" | "ltxtquery" | "name" | "unknown" => Text(true),
            "bpchar" => BpChar(true),
            "varchar" => VarChar(true),
            "bytea" => ByteA(true),
            "time" => Time(true),
            "interval" => Interval(true),
            "timestamp" => Timestamp(true),
            "timestamptz" => TimestampTz(true),
            "date" => Date(true),
            "uuid" => UUID(true),
            "json" => JSON(true),
            "jsonb" => JSONB(true),
            "hstore" => HSTORE(true),
            "inet" => Inet(true),
            "tsvector" => TsVector(true),
            "int4range" | "int8range" | "numrange" | "tsrange" | "tstzrange" | "daterange" => {
                Range(true)
            }
            "vector" => Vector(true),
            "halfvec" => HalfVec(true),
            "bit" => Bit(true),
            "sparsevec" => SparseVec(true),
            "geometry" | "geography" => Geometry(true),
            _ => match ty.kind() {
                postgres::types::Kind::Enum(_) => Enum(true),
                _ => return None,
            },
        })
    }

    /// Like [`Self::from_pg_type`], but an unsupported type is an error that names
    /// the column and how to read it anyway, instead of a panic (#492).
    pub(crate) fn for_column(
        column: &str,
        ty: &Type,
    ) -> Result<PostgresTypeSystem, crate::errors::ConnectorXError> {
        Self::from_pg_type(ty).ok_or_else(|| {
            crate::errors::ConnectorXError::Other(anyhow::anyhow!(
                "column `{column}` has Postgres type `{}`, which ConnectorX cannot read; \
                 cast it in the query, e.g. `{column}::text`",
                ty.name()
            ))
        })
    }
}

/// Panics on a type ConnectorX cannot read; [`PostgresTypeSystem::from_pg_type`]
/// returns `None` instead.
impl<'a> From<&'a Type> for PostgresTypeSystem {
    fn from(ty: &'a Type) -> PostgresTypeSystem {
        PostgresTypeSystem::from_pg_type(ty).unwrap_or_else(|| unimplemented!("{}", ty.name()))
    }
}

/// Precision and scale declared by a Postgres `numeric(p, s)` typmod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NumericParams {
    /// Number of significant digits, `1..=38`.
    pub precision: u8,
    /// Number of fractional digits, `0..=precision`.
    pub scale: u8,
}

/// Size of the header that Postgres adds to every typmod (`VARHDRSZ`).
const VARHDRSZ: i32 = 4;

/// Precision and scale of a `numeric` column's typmod. Returns `None` when the column is
/// unconstrained (`-1`), or when the declaration is not an exact `Decimal128(p, s)`:
/// a precision above 38, a scale above the precision or a negative scale.
pub fn numeric_typmod(typmod: i32) -> Option<NumericParams> {
    if typmod < VARHDRSZ {
        return None;
    }
    let typmod = typmod - VARHDRSZ;
    let precision = (typmod >> 16) as u16;
    let scale = (typmod & 0xffff) as u16;
    if (1..=38).contains(&precision) && scale <= precision {
        Some(NumericParams {
            precision: precision as u8,
            scale: scale as u8,
        })
    } else {
        None
    }
}

/// A Postgres column type paired with the ConnectorX type chosen for it; converts back to the `Type` to request on the wire.
pub struct PostgresTypePairs<'a>(pub &'a Type, pub &'a PostgresTypeSystem);

// Link (postgres::Type, connectorx::PostgresTypes) back to the one defined by the postgres crate.
impl From<PostgresTypePairs<'_>> for Type {
    fn from(ty: PostgresTypePairs) -> Type {
        use PostgresTypeSystem::*;
        match ty.1 {
            Enum(_) => Type::TEXT,
            HSTORE(_) => Type::TEXT, // hstore is not supported in binary protocol (since no corresponding inner TYPE)
            Range(_) | TsVector(_) => Type::TEXT,
            // numeric(p, s) travels as text on the CSV, cursor and simple protocols, so the
            // value never passes through a 28-digit Decimal; the binary protocol decodes it
            // from the COPY stream instead and never asks for it through `FromSql`.
            NumericPS(_) => Type::TEXT,
            _ => ty.0.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PostgresTypePairs, PostgresTypeSystem};
    use postgres::types::Type;

    #[test]
    fn unsupported_types_are_errors_not_panics() {
        // A type ConnectorX has no mapping for, like Redshift's SUPER (#492).
        let sup = Type::new(
            "super".into(),
            4000,
            postgres::types::Kind::Simple,
            "pg_catalog".into(),
        );
        for ty in [Type::INTERVAL_ARRAY, Type::XML, sup] {
            assert!(PostgresTypeSystem::from_pg_type(&ty).is_none(), "{ty}");
            let err = PostgresTypeSystem::for_column("c", &ty)
                .unwrap_err()
                .to_string();
            assert!(err.contains(&format!("`{}`", ty.name())), "{err}");
            assert!(err.contains("`c::text`"), "{err}");
        }
        assert!(matches!(
            PostgresTypeSystem::for_column("c", &Type::INT4),
            Ok(PostgresTypeSystem::Int4(true))
        ));
    }

    #[test]
    fn unknown_maps_to_text() {
        assert!(matches!(
            PostgresTypeSystem::from(&Type::UNKNOWN),
            PostgresTypeSystem::Text(true)
        ));
    }

    #[test]
    fn tsvector_uses_text_wire_type() {
        let schema = PostgresTypeSystem::from(&Type::TS_VECTOR);
        assert!(matches!(schema, PostgresTypeSystem::TsVector(true)));
        for nullable in [false, true] {
            assert_eq!(
                Type::from(PostgresTypePairs(
                    &Type::TS_VECTOR,
                    &PostgresTypeSystem::TsVector(nullable),
                )),
                Type::TEXT
            );
        }
    }

    /// Every variant realizes to the Rust type named in `impl_typesystem!`.
    #[test]
    fn every_variant_realizes_to_its_rust_type() {
        use crate::typesystem::testing::assert_maps;
        use PostgresTypeSystem as P;
        type Variant = fn(bool) -> PostgresTypeSystem;
        let cases: &[(Variant, &str)] = &[
            (P::Int2, "i16"),
            (P::Int4, "i32"),
            (P::Int8, "i64"),
            (P::UInt4, "u32"),
            (P::Float4, "f32"),
            (P::Float8, "f64"),
            (P::Numeric, "::Decimal"),
            (P::NumericPS, "i128"),
            (P::BoolArray, "Vec<core::option::Option<bool>>"),
            (P::Int2Array, "Vec<core::option::Option<i16>>"),
            (P::Int4Array, "Vec<core::option::Option<i32>>"),
            (P::Int8Array, "Vec<core::option::Option<i64>>"),
            (P::Float4Array, "Vec<core::option::Option<f32>>"),
            (P::Float8Array, "Vec<core::option::Option<f64>>"),
            (P::NumericArray, "::Decimal>>"),
            (
                P::VarcharArray,
                "Vec<core::option::Option<alloc::string::String>>",
            ),
            (
                P::TextArray,
                "Vec<core::option::Option<alloc::string::String>>",
            ),
            (P::JSONArray, "::Value>>"),
            (P::JSONBArray, "::Value>>"),
            (
                P::DateArray,
                "Vec<core::option::Option<chrono::naive::date::NaiveDate>>",
            ),
            (P::Bool, "bool"),
            (P::Char, "i8"),
            (P::Text, "&str"),
            (P::BpChar, "&str"),
            (P::VarChar, "&str"),
            (P::Enum, "&str"),
            (P::Name, "&str"),
            (P::Range, "&str"),
            (P::TsVector, "&str"),
            (P::ByteA, "Vec<u8>"),
            (P::Time, "::NaiveTime"),
            (P::Interval, "::PgInterval"),
            (P::Timestamp, "::NaiveDateTime"),
            (P::TimestampTz, "DateTime<chrono::offset::utc::Utc>"),
            (P::Date, "::NaiveDate"),
            (P::UUID, "::Uuid"),
            (P::JSON, "::Value"),
            (P::JSONB, "::Value"),
            (
                P::HSTORE,
                "HashMap<alloc::string::String, core::option::Option<alloc::string::String>>",
            ),
            (P::Inet, "::IpInet"),
            (P::Vector, "::Vector"),
            (P::HalfVec, "::HalfVector"),
            (P::Bit, "::Bit"),
            (P::SparseVec, "::SparseVector"),
            (P::Geometry, "::Wkb"),
        ];
        for (ts, rust_type) in cases {
            assert_maps(*ts, rust_type);
        }
    }

    /// Built-in and extension types map by name; every column is nullable.
    /// A typmod packs the precision in its high 16 bits and the scale in its low
    /// 16 bits, on top of the 4-byte header.
    #[test]
    fn decodes_numeric_typmod() {
        use super::numeric_typmod;
        let cases = [
            ((38 << 16) | (18 + 4), Some((38, 18))),
            ((10 << 16) | (2 + 4), Some((10, 2))),
            ((4 << 16) | 4, Some((4, 0))),
            ((1 << 16) | (1 + 4), Some((1, 1))),
        ];
        for (typmod, expected) in cases {
            let expected =
                expected.map(|(precision, scale)| super::NumericParams { precision, scale });
            assert_eq!(numeric_typmod(typmod), expected, "typmod {typmod}");
        }
    }

    /// Unconstrained columns and declarations that `Decimal128(p, s)` cannot
    /// express exactly stay on the unconstrained `numeric` path.
    #[test]
    fn rejects_numeric_typmod_without_an_exact_decimal128() {
        use super::numeric_typmod;
        for typmod in [
            -1, // unconstrained
            0,
            (4 << 16) | (5 + 4),      // scale above precision
            (1000 << 16) | (500 + 4), // precision above 38
            (5 << 16) | 0xfffe,       // negative scale
        ] {
            assert_eq!(numeric_typmod(typmod), None, "typmod {typmod}");
        }
    }

    #[test]
    fn maps_postgres_types_by_name() {
        use postgres::types::Kind;
        use PostgresTypeSystem as P;
        let ext = |name: &str| Type::new(name.into(), 900_000, Kind::Simple, "public".into());
        let cases: Vec<(Type, PostgresTypeSystem)> = vec![
            (Type::INT2, P::Int2(true)),
            (Type::INT4, P::Int4(true)),
            (Type::INT8, P::Int8(true)),
            (Type::OID, P::UInt4(true)),
            (Type::FLOAT4, P::Float4(true)),
            (Type::FLOAT8, P::Float8(true)),
            (Type::NUMERIC, P::Numeric(true)),
            (Type::BOOL_ARRAY, P::BoolArray(true)),
            (Type::INT2_ARRAY, P::Int2Array(true)),
            (Type::INT4_ARRAY, P::Int4Array(true)),
            (Type::INT8_ARRAY, P::Int8Array(true)),
            (Type::FLOAT4_ARRAY, P::Float4Array(true)),
            (Type::FLOAT8_ARRAY, P::Float8Array(true)),
            (Type::NUMERIC_ARRAY, P::NumericArray(true)),
            (Type::VARCHAR_ARRAY, P::VarcharArray(true)),
            (Type::TEXT_ARRAY, P::TextArray(true)),
            (Type::JSON_ARRAY, P::JSONArray(true)),
            (Type::JSONB_ARRAY, P::JSONBArray(true)),
            (Type::DATE_ARRAY, P::DateArray(true)),
            (Type::BOOL, P::Bool(true)),
            (Type::CHAR, P::Char(true)),
            (Type::TEXT, P::Text(true)),
            (Type::NAME, P::Text(true)),
            (ext("citext"), P::Text(true)),
            (ext("ltree"), P::Text(true)),
            (ext("lquery"), P::Text(true)),
            (ext("ltxtquery"), P::Text(true)),
            (Type::BPCHAR, P::BpChar(true)),
            (Type::VARCHAR, P::VarChar(true)),
            (Type::BYTEA, P::ByteA(true)),
            (Type::TIME, P::Time(true)),
            (Type::INTERVAL, P::Interval(true)),
            (Type::TIMESTAMP, P::Timestamp(true)),
            (Type::TIMESTAMPTZ, P::TimestampTz(true)),
            (Type::DATE, P::Date(true)),
            (Type::UUID, P::UUID(true)),
            (Type::JSON, P::JSON(true)),
            (Type::JSONB, P::JSONB(true)),
            (ext("hstore"), P::HSTORE(true)),
            (Type::INET, P::Inet(true)),
            (Type::INT4_RANGE, P::Range(true)),
            (Type::INT8_RANGE, P::Range(true)),
            (Type::NUM_RANGE, P::Range(true)),
            (Type::TS_RANGE, P::Range(true)),
            (Type::TSTZ_RANGE, P::Range(true)),
            (Type::DATE_RANGE, P::Range(true)),
            (ext("vector"), P::Vector(true)),
            (ext("halfvec"), P::HalfVec(true)),
            (Type::BIT, P::Bit(true)),
            (ext("sparsevec"), P::SparseVec(true)),
            (ext("geometry"), P::Geometry(true)),
            (ext("geography"), P::Geometry(true)),
            (
                Type::new(
                    "mood".into(),
                    900_001,
                    Kind::Enum(vec!["ok".into()]),
                    "public".into(),
                ),
                P::Enum(true),
            ),
        ];
        for (ty, expected) in cases {
            let got = PostgresTypeSystem::from(&ty);
            assert_eq!(format!("{got:?}"), format!("{expected:?}"), "{}", ty.name());
        }
    }

    /// PostGIS values are EWKB: as is in binary results, hex-encoded in text ones (#723).
    #[test]
    fn wkb_reads_binary_and_hex_text() {
        use super::Wkb;
        use postgres::types::{FromSql, Kind};
        let ext = |name: &str| Type::new(name.into(), 900_000, Kind::Simple, "public".into());
        // SRID=4326;POINT(1 2)
        let hex = "0101000020E6100000000000000000F03F0000000000000040";
        let bytes = hex::decode(hex).unwrap();
        for name in ["geometry", "geography"] {
            assert!(Wkb::accepts(&ext(name)), "{name}");
            assert_eq!(
                Wkb::from_sql(&ext(name), &bytes).unwrap(),
                Wkb(bytes.clone())
            );
        }
        assert!(!Wkb::accepts(&Type::BYTEA));
        assert_eq!(hex.parse::<Wkb>().unwrap(), Wkb(bytes.clone()));
        assert_eq!(hex.to_lowercase().parse::<Wkb>().unwrap(), Wkb(bytes));
        assert!("\\x01".parse::<Wkb>().is_err());
    }

    /// Enum, hstore, range, tsvector and `numeric(p, s)` columns are requested as
    /// text on the wire; every other type keeps its own.
    #[test]
    fn requests_text_for_types_without_a_binary_decoder() {
        use PostgresTypeSystem as P;
        for ts in [
            P::Enum(true),
            P::HSTORE(false),
            P::Range(true),
            P::TsVector(false),
            P::NumericPS(true),
            P::NumericPS(false),
        ] {
            assert_eq!(
                Type::from(PostgresTypePairs(&Type::INT4, &ts)),
                Type::TEXT,
                "{ts:?}"
            );
        }
        for (ty, ts) in [(Type::INT4, P::Int4(true)), (Type::JSONB, P::JSONB(false))] {
            assert_eq!(Type::from(PostgresTypePairs(&ty, &ts)), ty, "{ts:?}");
        }
    }
}
