use std::net::IpAddr;

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use chrono_tz::Tz;
use regex::Regex;
use rust_decimal::Decimal;
use rustc_hash::FxHashMap;
use std::sync::LazyLock;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub enum DataType {
    Int8(i8),
    Int16(i16),
    Int32(i32),
    Int64(i64),
    UInt8(u8),
    UInt16(u16),
    UInt32(u32),
    UInt64(u64),
    Float32(f32),
    Float64(f64),
    Decimal(Decimal),
    String(String),
    FixedString(Vec<u8>),
    Date(NaiveDate),
    Date32(NaiveDate),
    Time(NaiveTime),
    Time64(NaiveTime),
    DateTime(DateTime<Utc>),
    DateTime64(DateTime<Utc>),
    Enum8(String),
    Enum16(String),
    UUID(Uuid),
    IPv4(IpAddr),
    IPv6(IpAddr),
    Bool(bool),
    Null,
    ArrayBool(Vec<Option<bool>>),
    ArrayString(Vec<Option<String>>),
    ArrayInt8(Vec<Option<i8>>),
    ArrayInt16(Vec<Option<i16>>),
    ArrayInt32(Vec<Option<i32>>),
    ArrayInt64(Vec<Option<i64>>),
    ArrayUInt8(Vec<Option<u8>>),
    ArrayUInt16(Vec<Option<u16>>),
    ArrayUInt32(Vec<Option<u32>>),
    ArrayUInt64(Vec<Option<u64>>),
    ArrayFloat32(Vec<Option<f32>>),
    ArrayFloat64(Vec<Option<f64>>),
    ArrayDecimal(Vec<Option<Decimal>>),
}

/// Column types of the ClickHouse source. The `bool` is `true` when the column is nullable.
#[derive(Clone, Copy, Debug)]
pub enum ClickHouseTypeSystem {
    /// ClickHouse `Int8`, read as `i8`.
    Int8(bool),
    /// ClickHouse `Int16`, read as `i16`.
    Int16(bool),
    /// ClickHouse `Int32`, read as `i32`.
    Int32(bool),
    /// ClickHouse `Int64`, read as `i64`.
    Int64(bool),
    /// ClickHouse `UInt8`, read as `u8`.
    UInt8(bool),
    /// ClickHouse `UInt16`, read as `u16`.
    UInt16(bool),
    /// ClickHouse `UInt32`, read as `u32`.
    UInt32(bool),
    /// ClickHouse `UInt64`, read as `u64`.
    UInt64(bool),
    /// ClickHouse `Float32`, read as `f32`.
    Float32(bool),
    /// ClickHouse `Float64`, read as `f64`.
    Float64(bool),
    /// ClickHouse `Decimal(P, S)`, read as `Decimal`.
    Decimal(bool),
    /// ClickHouse `String`, read as `String`. Also the fallback for types not listed here.
    String(bool),
    /// ClickHouse `FixedString(N)`, read as `Vec<u8>`.
    FixedString(bool),
    /// ClickHouse `Date`, read as `NaiveDate`.
    Date(bool),
    /// ClickHouse `Date32`, read as `NaiveDate`.
    Date32(bool),
    /// ClickHouse `Time`, read as `NaiveTime`.
    Time(bool),
    /// ClickHouse `Time64(P)`, read as `NaiveTime`.
    Time64(bool),
    /// ClickHouse `DateTime`, read as `DateTime<Utc>`.
    DateTime(bool),
    /// ClickHouse `DateTime64(P)`, read as `DateTime<Utc>`.
    DateTime64(bool),
    /// ClickHouse `Enum8`, read as the variant name (`String`).
    Enum8(bool),
    /// ClickHouse `Enum16`, read as the variant name (`String`).
    Enum16(bool),
    /// ClickHouse `UUID`, read as `Uuid`.
    UUID(bool),
    /// ClickHouse `IPv4`, read as `IpAddr`.
    IPv4(bool),
    /// ClickHouse `IPv6`, read as `IpAddr`.
    IPv6(bool),
    /// ClickHouse `Bool`, read as `bool`.
    Bool(bool),
    // ClickHouse supports arrays of any type,
    // but for simplicity we only define arrays of primitive types here.
    /// ClickHouse `Array(Bool)`, read as `Vec<Option<bool>>`.
    ArrayBool(bool),
    /// ClickHouse `Array(String)`, read as `Vec<Option<String>>`.
    ArrayString(bool),
    /// ClickHouse `Array(Int8)`, read as `Vec<Option<i8>>`.
    ArrayInt8(bool),
    /// ClickHouse `Array(Int16)`, read as `Vec<Option<i16>>`.
    ArrayInt16(bool),
    /// ClickHouse `Array(Int32)`, read as `Vec<Option<i32>>`.
    ArrayInt32(bool),
    /// ClickHouse `Array(Int64)`, read as `Vec<Option<i64>>`.
    ArrayInt64(bool),
    /// ClickHouse `Array(UInt8)`, read as `Vec<Option<u8>>`.
    ArrayUInt8(bool),
    /// ClickHouse `Array(UInt16)`, read as `Vec<Option<u16>>`.
    ArrayUInt16(bool),
    /// ClickHouse `Array(UInt32)`, read as `Vec<Option<u32>>`.
    ArrayUInt32(bool),
    /// ClickHouse `Array(UInt64)`, read as `Vec<Option<u64>>`.
    ArrayUInt64(bool),
    /// ClickHouse `Array(Float32)`, read as `Vec<Option<f32>>`.
    ArrayFloat32(bool),
    /// ClickHouse `Array(Float64)`, read as `Vec<Option<f64>>`.
    ArrayFloat64(bool),
    /// ClickHouse `Array(Decimal)`, read as `Vec<Option<Decimal>>`.
    ArrayDecimal(bool),
}

/// Extra information parsed from a ClickHouse type string that the type itself does not carry.
#[derive(Clone, Debug, Default)]
pub struct TypeMetadata {
    /// Decimal
    pub scale: u8,
    /// Decimal, Time64, DateTime64
    pub precision: u8,
    /// DateTime, DateTime64
    pub timezone: Option<Tz>,
    /// Enum8, Enum16
    pub named_values: Option<FxHashMap<i16, String>>,
    /// FixedString
    pub length: usize,
}

impl_typesystem! {
    system = ClickHouseTypeSystem,
    mappings = {
        { Int8 => i8 }
        { Int16 => i16 }
        { Int32 => i32 }
        { Int64 => i64 }
        { UInt8 => u8 }
        { UInt16 => u16 }
        { UInt32 => u32 }
        { UInt64 => u64 }
        { Float32 => f32 }
        { Float64 => f64 }
        { Decimal => Decimal }
        { String | Enum8 | Enum16 => String }
        { FixedString => Vec<u8> }
        { Date | Date32 => NaiveDate }
        { Time | Time64 => NaiveTime }
        { DateTime | DateTime64 => DateTime<Utc> }
        { UUID => Uuid }
        { IPv4 | IPv6 => IpAddr }
        { Bool => bool }
        { ArrayBool => Vec<Option<bool>> }
        { ArrayString => Vec<Option<String>> }
        { ArrayInt8 => Vec<Option<i8>> }
        { ArrayInt16 => Vec<Option<i16>> }
        { ArrayInt32 => Vec<Option<i32>> }
        { ArrayInt64 => Vec<Option<i64>> }
        { ArrayUInt8 => Vec<Option<u8>> }
        { ArrayUInt16 => Vec<Option<u16>> }
        { ArrayUInt32 => Vec<Option<u32>> }
        { ArrayUInt64 => Vec<Option<u64>> }
        { ArrayFloat32 => Vec<Option<f32>> }
        { ArrayFloat64 => Vec<Option<f64>> }
        { ArrayDecimal => Vec<Option<Decimal>> }
    }
}

impl ClickHouseTypeSystem {
    /// Parse a ClickHouse type string such as `Nullable(Decimal(18, 4))` into a type and its metadata.
    pub fn from_type_str_with_metadata(type_str: &str) -> (Self, TypeMetadata) {
        use ClickHouseTypeSystem::*;

        let type_str = type_str.trim();
        let mut metadata = TypeMetadata::default();

        let (type_str, nullable) = Self::unwrap_nullable(type_str);

        if let Some(inner) = Self::unwrap_wrapper(type_str, "LowCardinality") {
            return Self::from_type_str_with_metadata(inner);
        }

        if let Some(inner) = Self::unwrap_wrapper(type_str, "Array") {
            if let Some(array_type) = Self::parse_array_type(inner, nullable) {
                return (array_type, metadata);
            }
            return (String(nullable), metadata);
        }

        if let Some(params) = Self::unwrap_wrapper(type_str, "Enum8") {
            metadata.named_values = Self::parse_enum_definition(params);
            return (Enum8(nullable), metadata);
        }
        if let Some(params) = Self::unwrap_wrapper(type_str, "Enum16") {
            metadata.named_values = Self::parse_enum_definition(params);
            return (Enum16(nullable), metadata);
        }

        let (base_type, params) = Self::split_type_params(type_str);

        let ts = match base_type {
            "Int8" => Int8(nullable),
            "Int16" => Int16(nullable),
            "Int32" => Int32(nullable),
            "Int64" => Int64(nullable),
            "UInt8" => UInt8(nullable),
            "UInt16" => UInt16(nullable),
            "UInt32" => UInt32(nullable),
            "UInt64" => UInt64(nullable),
            "Float32" => Float32(nullable),
            "Float64" => Float64(nullable),
            "Decimal" => {
                let (precision, scale) = Self::parse_decimal_precision_scale(params);
                metadata.precision = precision;
                metadata.scale = scale;
                Decimal(nullable)
            }
            "String" => String(nullable),
            "FixedString" => {
                metadata.length = Self::parse_length(params);
                FixedString(nullable)
            }
            "Date" => Date(nullable),
            "Date32" => Date32(nullable),
            "Time" => Time(nullable),
            "Time64" => {
                metadata.precision = Self::parse_time64_precision(params);
                Time64(nullable)
            }
            "DateTime" => {
                metadata.timezone = Self::parse_datetime_params(params).1;
                DateTime(nullable)
            }
            "DateTime64" => {
                let (precision, tz) = Self::parse_datetime_params(params);
                metadata.precision = precision.unwrap_or(3);
                metadata.timezone = tz;
                DateTime64(nullable)
            }
            "UUID" => UUID(nullable),
            "Bool" => Bool(nullable),
            "IPv4" => IPv4(nullable),
            "IPv6" => IPv6(nullable),
            "Enum8" => {
                if let Some(params) = params {
                    metadata.named_values = Self::parse_enum_definition(params);
                }
                Enum8(nullable)
            }
            "Enum16" => {
                if let Some(params) = params {
                    metadata.named_values = Self::parse_enum_definition(params);
                }
                Enum16(nullable)
            }
            _ => String(nullable),
        };

        (ts, metadata)
    }

    /// Parse a ClickHouse type string, discarding the metadata.
    pub fn from_type_str(type_str: &str) -> Self {
        Self::from_type_str_with_metadata(type_str).0
    }

    fn unwrap_nullable(s: &str) -> (&str, bool) {
        if let Some(inner) = Self::unwrap_wrapper(s, "Nullable") {
            (inner, true)
        } else {
            (s, false)
        }
    }

    /// Unwrap "Wrapper(inner)" -> Some(inner), or None if not matching
    fn unwrap_wrapper<'a>(s: &'a str, wrapper: &str) -> Option<&'a str> {
        let prefix = format!("{}(", wrapper);
        if s.starts_with(&prefix) && s.ends_with(')') {
            Some(&s[prefix.len()..s.len() - 1])
        } else {
            None
        }
    }

    fn split_type_params(s: &str) -> (&str, Option<&str>) {
        if let Some(idx) = s.find('(') {
            if s.ends_with(')') {
                let base = &s[..idx];
                let params_str = &s[idx + 1..s.len() - 1];
                return (base, Some(params_str));
            }
        }
        (s, None)
    }

    /// Parse FixedString(N)
    fn parse_length(params: Option<&str>) -> usize {
        let params = params.and_then(|p| p.split(',').map(|i| i.trim()).collect::<Vec<_>>().into());
        params
            .and_then(|p| p.first().and_then(|s| s.parse::<usize>().ok()))
            .unwrap_or(1)
    }

    /// Parse DateTime(precision, 'Timezone') or DateTime('Timezone')
    fn parse_datetime_params(params: Option<&str>) -> (Option<u8>, Option<Tz>) {
        let params = params.and_then(|p| p.split(',').map(|i| i.trim()).collect::<Vec<_>>().into());
        match params {
            None => (None, None),
            Some(p) => {
                if let Some(precision) = p.first().and_then(|s| s.parse::<u8>().ok()) {
                    let timezone = p.get(1).and_then(|s| Self::parse_timezone(s));
                    (Some(precision), timezone)
                } else {
                    (None, p.first().and_then(|s| Self::parse_timezone(s)))
                }
            }
        }
    }

    /// Parse Time64(precision)
    fn parse_time64_precision(params: Option<&str>) -> u8 {
        let params = params.and_then(|p| p.split(',').map(|i| i.trim()).collect::<Vec<_>>().into());
        params
            .and_then(|p| p.first().and_then(|s| s.parse::<u8>().ok()))
            .unwrap_or(3)
    }

    /// Parse Decimal(precision, scale)
    fn parse_decimal_precision_scale(params: Option<&str>) -> (u8, u8) {
        let params = params.and_then(|p| p.split(',').map(|i| i.trim()).collect::<Vec<_>>().into());
        params
            .map(|p| {
                let precision = p.first().and_then(|s| s.parse::<u8>().ok());
                let scale = p.get(1).and_then(|s| s.parse::<u8>().ok());
                (precision.unwrap_or(0), scale.unwrap_or(0))
            })
            .unwrap_or((0, 0))
    }

    fn parse_timezone(s: &str) -> Option<Tz> {
        s.trim_matches('\'').parse::<Tz>().ok()
    }

    /// Parse Array(InnerType) and return the corresponding ArrayXxx variant
    fn parse_array_type(inner_type: &str, nullable: bool) -> Option<Self> {
        use ClickHouseTypeSystem::*;

        let inner = inner_type.trim();

        let inner = if let Some(unwrapped) = Self::unwrap_wrapper(inner, "Nullable") {
            unwrapped
        } else {
            inner
        };

        let (base, _) = Self::split_type_params(inner);

        match base {
            "Bool" => Some(ArrayBool(nullable)),
            "String" => Some(ArrayString(nullable)),
            "Int8" => Some(ArrayInt8(nullable)),
            "Int16" => Some(ArrayInt16(nullable)),
            "Int32" => Some(ArrayInt32(nullable)),
            "Int64" => Some(ArrayInt64(nullable)),
            "UInt8" => Some(ArrayUInt8(nullable)),
            "UInt16" => Some(ArrayUInt16(nullable)),
            "UInt32" => Some(ArrayUInt32(nullable)),
            "UInt64" => Some(ArrayUInt64(nullable)),
            "Float32" => Some(ArrayFloat32(nullable)),
            "Float64" => Some(ArrayFloat64(nullable)),
            "Decimal" => Some(ArrayDecimal(nullable)),
            _ => None,
        }
    }

    /// Parse Enum8/Enum16 definitions like "'a' = 1, 'b' = 2, 'c' = 3"
    fn parse_enum_definition(params: &str) -> Option<FxHashMap<i16, String>> {
        static ENUM_ENTRY_RE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"'((?:\\'|[^'])*)'\s*=\s*(-?\d+)").unwrap());

        ENUM_ENTRY_RE
            .captures_iter(params)
            .map(|cap| {
                let key = cap[1].replace("\\'", "'");
                let value = cap[2].parse().unwrap();
                (value, key)
            })
            .collect::<FxHashMap<_, _>>()
            .into()
    }

    /// Whether the column is nullable.
    pub fn is_nullable(&self) -> bool {
        match self {
            ClickHouseTypeSystem::Int8(nullable)
            | ClickHouseTypeSystem::Int16(nullable)
            | ClickHouseTypeSystem::Int32(nullable)
            | ClickHouseTypeSystem::Int64(nullable)
            | ClickHouseTypeSystem::UInt8(nullable)
            | ClickHouseTypeSystem::UInt16(nullable)
            | ClickHouseTypeSystem::UInt32(nullable)
            | ClickHouseTypeSystem::UInt64(nullable)
            | ClickHouseTypeSystem::Float32(nullable)
            | ClickHouseTypeSystem::Float64(nullable)
            | ClickHouseTypeSystem::Decimal(nullable)
            | ClickHouseTypeSystem::String(nullable)
            | ClickHouseTypeSystem::FixedString(nullable)
            | ClickHouseTypeSystem::Date(nullable)
            | ClickHouseTypeSystem::Date32(nullable)
            | ClickHouseTypeSystem::Time(nullable)
            | ClickHouseTypeSystem::Time64(nullable)
            | ClickHouseTypeSystem::DateTime(nullable)
            | ClickHouseTypeSystem::DateTime64(nullable)
            | ClickHouseTypeSystem::Enum8(nullable)
            | ClickHouseTypeSystem::Enum16(nullable)
            | ClickHouseTypeSystem::UUID(nullable)
            | ClickHouseTypeSystem::IPv4(nullable)
            | ClickHouseTypeSystem::IPv6(nullable)
            | ClickHouseTypeSystem::Bool(nullable)
            // It's not possible to have nullable arrays in ClickHouse,
            // but we keep the nullable flag for consistency with other types.
            | ClickHouseTypeSystem::ArrayBool(nullable)
            | ClickHouseTypeSystem::ArrayString(nullable)
            | ClickHouseTypeSystem::ArrayInt8(nullable)
            | ClickHouseTypeSystem::ArrayInt16(nullable)
            | ClickHouseTypeSystem::ArrayInt32(nullable)
            | ClickHouseTypeSystem::ArrayInt64(nullable)
            | ClickHouseTypeSystem::ArrayUInt8(nullable)
            | ClickHouseTypeSystem::ArrayUInt16(nullable)
            | ClickHouseTypeSystem::ArrayUInt32(nullable)
            | ClickHouseTypeSystem::ArrayUInt64(nullable)
            | ClickHouseTypeSystem::ArrayFloat32(nullable)
            | ClickHouseTypeSystem::ArrayFloat64(nullable)
            | ClickHouseTypeSystem::ArrayDecimal(nullable) => *nullable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ClickHouseTypeSystem;

    #[test]
    fn parses_nullable_and_low_cardinality_types() {
        assert!(ClickHouseTypeSystem::from_type_str("Nullable(Int64)").is_nullable());
        assert!(!ClickHouseTypeSystem::from_type_str("LowCardinality(String)").is_nullable());
    }

    #[test]
    fn parses_type_metadata() {
        let (decimal, metadata) =
            ClickHouseTypeSystem::from_type_str_with_metadata("Decimal(18, 4)");
        assert!(matches!(decimal, ClickHouseTypeSystem::Decimal(false)));
        assert_eq!(metadata.precision, 18);
        assert_eq!(metadata.scale, 4);

        let (fixed, metadata) =
            ClickHouseTypeSystem::from_type_str_with_metadata("FixedString(32)");
        assert!(matches!(fixed, ClickHouseTypeSystem::FixedString(false)));
        assert_eq!(metadata.length, 32);

        let (datetime, metadata) =
            ClickHouseTypeSystem::from_type_str_with_metadata("DateTime64(6, 'UTC')");
        assert!(matches!(datetime, ClickHouseTypeSystem::DateTime64(false)));
        assert_eq!(metadata.precision, 6);
        assert_eq!(metadata.timezone.unwrap().name(), "UTC");
    }

    #[test]
    fn parses_arrays_enums_and_unknown_types() {
        assert!(matches!(
            ClickHouseTypeSystem::from_type_str("Array(Nullable(Int32))"),
            ClickHouseTypeSystem::ArrayInt32(false)
        ));
        let (enum_type, metadata) =
            ClickHouseTypeSystem::from_type_str_with_metadata("Enum8('ok' = 1, 'error' = -1)");
        assert!(matches!(enum_type, ClickHouseTypeSystem::Enum8(false)));
        let values = metadata.named_values.unwrap();
        assert_eq!(values.get(&1).map(String::as_str), Some("ok"));
        assert_eq!(values.get(&-1).map(String::as_str), Some("error"));
        assert!(matches!(
            ClickHouseTypeSystem::from_type_str("UnsupportedType"),
            ClickHouseTypeSystem::String(false)
        ));
    }

    /// Every scalar and array type name, bare and wrapped in `Nullable`.
    #[test]
    fn maps_every_type_name_and_its_nullability() {
        use ClickHouseTypeSystem::*;
        let dbg = |t: ClickHouseTypeSystem| format!("{t:?}");
        type Variant = fn(bool) -> ClickHouseTypeSystem;
        let cases: [(&str, Variant); 38] = [
            ("Int8", Int8),
            ("Int16", Int16),
            ("Int32", Int32),
            ("Int64", Int64),
            ("UInt8", UInt8),
            ("UInt16", UInt16),
            ("UInt32", UInt32),
            ("UInt64", UInt64),
            ("Float32", Float32),
            ("Float64", Float64),
            ("Decimal(9, 2)", Decimal),
            ("String", String),
            ("FixedString(4)", FixedString),
            ("Date", Date),
            ("Date32", Date32),
            ("Time", Time),
            ("Time64(6)", Time64),
            ("DateTime", DateTime),
            ("DateTime64(3)", DateTime64),
            ("UUID", UUID),
            ("Bool", Bool),
            ("IPv4", IPv4),
            ("IPv6", IPv6),
            ("Enum8('a' = 1)", Enum8),
            ("Enum16('a' = 1000)", Enum16),
            ("Array(Bool)", ArrayBool),
            ("Array(String)", ArrayString),
            ("Array(Int8)", ArrayInt8),
            ("Array(Int16)", ArrayInt16),
            ("Array(Int32)", ArrayInt32),
            ("Array(Int64)", ArrayInt64),
            ("Array(UInt8)", ArrayUInt8),
            ("Array(UInt16)", ArrayUInt16),
            ("Array(UInt32)", ArrayUInt32),
            ("Array(UInt64)", ArrayUInt64),
            ("Array(Float32)", ArrayFloat32),
            ("Array(Float64)", ArrayFloat64),
            ("Array(Decimal(10, 2))", ArrayDecimal),
        ];
        for (name, variant) in cases {
            let ty = ClickHouseTypeSystem::from_type_str(name);
            assert_eq!(dbg(ty), dbg(variant(false)), "{name}");
            assert!(!ty.is_nullable(), "{name}");
            let nullable = format!("Nullable({name})");
            let ty = ClickHouseTypeSystem::from_type_str(&nullable);
            assert_eq!(dbg(ty), dbg(variant(true)), "{nullable}");
            assert!(ty.is_nullable(), "{nullable}");
        }
        // Surrounding whitespace is ignored; LowCardinality keeps the
        // nullability of what it wraps.
        for (name, expected) in [
            ("  UInt8 ", UInt8(false)),
            ("LowCardinality(Nullable(String))", String(true)),
            // Arrays of types without an array variant fall back to strings.
            ("Array(Date)", String(false)),
            ("Array(Array(Int8))", String(false)),
        ] {
            let ty = ClickHouseTypeSystem::from_type_str(name);
            assert_eq!(dbg(ty), dbg(expected), "{name}");
        }
    }

    #[test]
    fn parses_parameters_and_their_defaults() {
        let meta = |s| ClickHouseTypeSystem::from_type_str_with_metadata(s).1;

        // DateTime takes an optional timezone, DateTime64 a precision
        // (default 3) and an optional timezone; unknown zones are dropped.
        assert_eq!(
            meta("DateTime('Europe/Berlin')").timezone.unwrap().name(),
            "Europe/Berlin"
        );
        assert!(meta("DateTime").timezone.is_none());
        assert!(meta("DateTime('Not/AZone')").timezone.is_none());
        let m = meta("DateTime64(9)");
        assert_eq!((m.precision, m.timezone), (9, None));
        let m = meta("DateTime64");
        assert_eq!(m.precision, 3);
        let m = meta("DateTime64('Asia/Tokyo')");
        assert_eq!((m.precision, m.timezone.unwrap().name()), (3, "Asia/Tokyo"));

        // Time64 precision defaults to 3, FixedString length to 1, Decimal
        // precision and scale to 0.
        assert_eq!(meta("Time64(9)").precision, 9);
        assert_eq!(meta("Time64").precision, 3);
        assert_eq!(meta("FixedString").length, 1);
        assert_eq!(meta("FixedString(x)").length, 1);
        let m = meta("Decimal");
        assert_eq!((m.precision, m.scale), (0, 0));
        let m = meta("Decimal(38)");
        assert_eq!((m.precision, m.scale), (38, 0));

        // Enum labels may contain escaped quotes and negative values.
        let values = meta("Enum16('it\\'s' = -300, 'b' = 2)")
            .named_values
            .unwrap();
        assert_eq!(
            values.get(&-300).map(std::string::String::as_str),
            Some("it's")
        );
        assert_eq!(values.get(&2).map(std::string::String::as_str), Some("b"));
        assert!(meta("Nullable(Enum8('x' = 1))").named_values.is_some());
    }
}
