use chrono::{DateTime, Utc};
use rust_decimal::Decimal;

/// Column types of the TDengine source. The `bool` is `true` when the column is nullable; every
/// TDengine column is read as nullable, because only the first column of a table is guaranteed
/// non-null and a query can compute anything.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TDengineTypeSystem {
    /// `TIMESTAMP` (any database precision), read as `DateTime<Utc>`.
    Timestamp(bool),
    /// `BOOL`, read as `bool`.
    Bool(bool),
    /// `TINYINT`, read as `i8`.
    TinyInt(bool),
    /// `SMALLINT`, read as `i16`.
    SmallInt(bool),
    /// `INT`, read as `i32`.
    Int(bool),
    /// `BIGINT`, read as `i64`.
    BigInt(bool),
    /// `TINYINT UNSIGNED`, read as `u8`.
    UTinyInt(bool),
    /// `SMALLINT UNSIGNED`, read as `u16`.
    USmallInt(bool),
    /// `INT UNSIGNED`, read as `u32`.
    UInt(bool),
    /// `BIGINT UNSIGNED`, read as `u64`.
    UBigInt(bool),
    /// `FLOAT`, read as `f32`.
    Float(bool),
    /// `DOUBLE`, read as `f64`.
    Double(bool),
    /// `DECIMAL(p, s)`, read as `Decimal`.
    Decimal(bool),
    /// `VARCHAR` (also spelled `BINARY`), read as `String`.
    VarChar(bool),
    /// `NCHAR`, read as `String`.
    NChar(bool),
    /// `JSON` (only allowed as a tag), read as its JSON text.
    Json(bool),
    /// `VARBINARY`, read as `Vec<u8>`.
    VarBinary(bool),
    /// `GEOMETRY`, read as its WKB bytes (`Vec<u8>`).
    Geometry(bool),
    /// Any other type, read as text.
    Other(bool),
}

impl_typesystem! {
    system = TDengineTypeSystem,
    mappings = {
        { Timestamp => DateTime<Utc> }
        { Bool => bool }
        { TinyInt => i8 }
        { SmallInt => i16 }
        { Int => i32 }
        { BigInt => i64 }
        { UTinyInt => u8 }
        { USmallInt => u16 }
        { UInt => u32 }
        { UBigInt => u64 }
        { Float => f32 }
        { Double => f64 }
        { Decimal => Decimal }
        { VarChar | NChar | Json | Other => String }
        { VarBinary | Geometry => Vec<u8> }
    }
}

impl TDengineTypeSystem {
    /// Map a type name from the `column_meta` of a taosAdapter response, such as `INT UNSIGNED`
    /// or `DECIMAL(10,3)`, to a column type.
    pub fn from_type_name(name: &str) -> Self {
        use TDengineTypeSystem::*;
        let upper = name.trim().to_ascii_uppercase();
        let base = upper.split('(').next().unwrap_or("").trim();
        let base = base.split_whitespace().collect::<Vec<_>>().join(" ");
        match base.as_str() {
            "TIMESTAMP" => Timestamp(true),
            "BOOL" => Bool(true),
            "TINYINT" => TinyInt(true),
            "SMALLINT" => SmallInt(true),
            "INT" => Int(true),
            "BIGINT" => BigInt(true),
            "TINYINT UNSIGNED" => UTinyInt(true),
            "SMALLINT UNSIGNED" => USmallInt(true),
            "INT UNSIGNED" => UInt(true),
            "BIGINT UNSIGNED" => UBigInt(true),
            "FLOAT" => Float(true),
            "DOUBLE" => Double(true),
            "DECIMAL" => Decimal(true),
            "VARCHAR" | "BINARY" => VarChar(true),
            "NCHAR" => NChar(true),
            "JSON" => Json(true),
            "VARBINARY" => VarBinary(true),
            "GEOMETRY" => Geometry(true),
            _ => Other(true),
        }
    }

    /// Whether ConnectorX can split a query on a column of this type: the integer types and
    /// `TIMESTAMP` (as its integer value in the database precision). Floating-point columns are
    /// supported too; their range is widened to whole numbers.
    pub fn is_partitionable(&self) -> bool {
        use TDengineTypeSystem::*;
        matches!(
            self,
            Timestamp(_)
                | TinyInt(_)
                | SmallInt(_)
                | Int(_)
                | BigInt(_)
                | UTinyInt(_)
                | USmallInt(_)
                | UInt(_)
                | UBigInt(_)
                | Float(_)
                | Double(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::TDengineTypeSystem::{self, *};

    #[test]
    fn maps_every_type_name() {
        for (name, expected) in [
            ("TIMESTAMP", Timestamp(true)),
            ("BOOL", Bool(true)),
            ("TINYINT", TinyInt(true)),
            ("SMALLINT", SmallInt(true)),
            ("INT", Int(true)),
            ("BIGINT", BigInt(true)),
            ("TINYINT UNSIGNED", UTinyInt(true)),
            ("SMALLINT UNSIGNED", USmallInt(true)),
            ("INT UNSIGNED", UInt(true)),
            ("BIGINT UNSIGNED", UBigInt(true)),
            ("FLOAT", Float(true)),
            ("DOUBLE", Double(true)),
            ("DECIMAL(10,3)", Decimal(true)),
            ("DECIMAL(38, 10)", Decimal(true)),
            ("VARCHAR", VarChar(true)),
            ("BINARY", VarChar(true)),
            ("NCHAR", NChar(true)),
            ("JSON", Json(true)),
            ("VARBINARY", VarBinary(true)),
            ("GEOMETRY", Geometry(true)),
            ("BLOB", Other(true)),
            ("SOMETHING NEW", Other(true)),
            // Case and spacing are not significant.
            ("  int   unsigned ", UInt(true)),
            ("decimal(5,2)", Decimal(true)),
        ] {
            assert_eq!(TDengineTypeSystem::from_type_name(name), expected, "{name}");
        }
    }

    #[test]
    fn only_numbers_and_timestamps_are_partitionable() {
        for name in ["TIMESTAMP", "INT", "BIGINT UNSIGNED", "DOUBLE"] {
            assert!(TDengineTypeSystem::from_type_name(name).is_partitionable());
        }
        for name in [
            "BOOL",
            "VARCHAR",
            "NCHAR",
            "JSON",
            "DECIMAL(10,2)",
            "GEOMETRY",
        ] {
            assert!(!TDengineTypeSystem::from_type_name(name).is_partitionable());
        }
    }
}
