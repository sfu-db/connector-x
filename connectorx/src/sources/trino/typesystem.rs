use super::errors::TrinoSourceError;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use fehler::{throw, throws};
use std::convert::TryFrom;
use trino_rust_client::{TrinoFloat, TrinoInt, TrinoTy};

// TODO: implement Tuple, Row, Array and Map
/// Column types of the Trino source. The `bool` is `true` when the column is nullable.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum TrinoTypeSystem {
    /// Trino `DATE`, read as `NaiveDate`.
    Date(bool),
    /// Trino `TIME`, read as `NaiveTime`.
    Time(bool),
    /// Trino `TIMESTAMP`, read as `NaiveDateTime`.
    Timestamp(bool),
    /// Trino `BOOLEAN`, read as `bool`.
    Boolean(bool),
    /// Trino `BIGINT`, read as `i64`.
    Bigint(bool),
    /// Trino `INTEGER`, read as `i32`.
    Integer(bool),
    /// Trino `SMALLINT`, read as `i16`.
    Smallint(bool),
    /// Trino `TINYINT`, read as `i8`.
    Tinyint(bool),
    /// Trino `DOUBLE`, read as `f64`. `DECIMAL` is read this way too.
    Double(bool),
    /// Trino `REAL`, read as `f32`.
    Real(bool),
    /// Trino `VARCHAR`, read as `String`. `VARBINARY`, `JSON`, `UUID`, `IPADDRESS`, and the `ROW`, `ARRAY` and `MAP` types are read this way too.
    Varchar(bool),
    /// Trino `CHAR`, read as `char`.
    Char(bool),
}

impl_typesystem! {
    system = TrinoTypeSystem,
    mappings = {
        { Date => NaiveDate }
        { Time => NaiveTime }
        { Timestamp => NaiveDateTime }
        { Boolean => bool }
        { Bigint => i64 }
        { Integer => i32 }
        { Smallint => i16 }
        { Tinyint => i8 }
        { Double => f64 }
        { Real => f32 }
        { Varchar => String }
        { Char => char }
    }
}

impl TryFrom<TrinoTy> for TrinoTypeSystem {
    type Error = TrinoSourceError;

    #[throws(TrinoSourceError)]
    fn try_from(ty: TrinoTy) -> Self {
        use TrinoTypeSystem::*;
        match ty {
            TrinoTy::Date => Date(true),
            TrinoTy::Time => Time(true),
            TrinoTy::Timestamp => Timestamp(true),
            TrinoTy::Boolean => Boolean(true),
            TrinoTy::TrinoInt(TrinoInt::I64) => Bigint(true),
            TrinoTy::TrinoInt(TrinoInt::I32) => Integer(true),
            TrinoTy::TrinoInt(TrinoInt::I16) => Smallint(true),
            TrinoTy::TrinoInt(TrinoInt::I8) => Tinyint(true),
            TrinoTy::TrinoFloat(TrinoFloat::F64) => Double(true),
            TrinoTy::TrinoFloat(TrinoFloat::F32) => Real(true),
            TrinoTy::Varchar => Varchar(true),
            TrinoTy::Char(_) => Char(true),
            TrinoTy::Tuple(_) => Varchar(true),
            TrinoTy::Row(_) => Varchar(true),
            TrinoTy::Array(_) => Varchar(true),
            TrinoTy::Map(_, _) => Varchar(true),
            TrinoTy::Decimal(_, _) => Double(true),
            TrinoTy::IpAddress => Varchar(true),
            TrinoTy::Uuid => Varchar(true),
            _ => throw!(TrinoSourceError::InferTypeFromNull),
        }
    }
}

impl TryFrom<(Option<&str>, TrinoTy)> for TrinoTypeSystem {
    type Error = TrinoSourceError;

    #[throws(TrinoSourceError)]
    fn try_from(types: (Option<&str>, TrinoTy)) -> Self {
        use TrinoTypeSystem::*;
        match types {
            (Some(decl_type), ty) => {
                let decl_type = decl_type.to_lowercase();
                match decl_type.as_str() {
                    "date" => Date(true),
                    "time" => Time(true),
                    "timestamp" => Timestamp(true),
                    "boolean" => Boolean(true),
                    "bigint" => Bigint(true),
                    "int" | "integer" => Integer(true),
                    "smallint" => Smallint(true),
                    "tinyint" => Tinyint(true),
                    "double" => Double(true),
                    "real" | "float" => Real(true),
                    "varchar" | "varbinary" | "json" => Varchar(true),
                    "char" => Char(true),
                    "tuple" => Varchar(true),
                    "row" => Varchar(true),
                    "array" => Varchar(true),
                    "map" => Varchar(true),
                    "decimal" => Double(true),
                    "ipaddress" => Varchar(true),
                    "uuid" => Varchar(true),
                    _ => TrinoTypeSystem::try_from(ty)?,
                }
            }

            // derive from value type directly if no declare type available
            (None, ty) => TrinoTypeSystem::try_from(ty)?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TrinoTypeSystem;
    use std::convert::TryFrom;
    use trino_rust_client::{TrinoFloat, TrinoInt, TrinoTy};

    #[test]
    fn maps_presto_types() {
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Date).unwrap(),
            TrinoTypeSystem::Date(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Time).unwrap(),
            TrinoTypeSystem::Time(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Timestamp).unwrap(),
            TrinoTypeSystem::Timestamp(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Boolean).unwrap(),
            TrinoTypeSystem::Boolean(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::TrinoInt(TrinoInt::I64)).unwrap(),
            TrinoTypeSystem::Bigint(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::TrinoInt(TrinoInt::I32)).unwrap(),
            TrinoTypeSystem::Integer(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::TrinoInt(TrinoInt::I16)).unwrap(),
            TrinoTypeSystem::Smallint(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::TrinoInt(TrinoInt::I8)).unwrap(),
            TrinoTypeSystem::Tinyint(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::TrinoFloat(TrinoFloat::F64)).unwrap(),
            TrinoTypeSystem::Double(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::TrinoFloat(TrinoFloat::F32)).unwrap(),
            TrinoTypeSystem::Real(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Varchar).unwrap(),
            TrinoTypeSystem::Varchar(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Char(10)).unwrap(),
            TrinoTypeSystem::Char(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Tuple(vec![])).unwrap(),
            TrinoTypeSystem::Varchar(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Row(vec![])).unwrap(),
            TrinoTypeSystem::Varchar(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Array(Box::new(TrinoTy::Boolean))).unwrap(),
            TrinoTypeSystem::Varchar(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Map(
                Box::new(TrinoTy::Varchar),
                Box::new(TrinoTy::Boolean),
            ))
            .unwrap(),
            TrinoTypeSystem::Varchar(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Decimal(10, 2)).unwrap(),
            TrinoTypeSystem::Double(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::IpAddress).unwrap(),
            TrinoTypeSystem::Varchar(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from(TrinoTy::Uuid).unwrap(),
            TrinoTypeSystem::Varchar(true)
        ));
        assert!(TrinoTypeSystem::try_from(TrinoTy::Unknown).is_err());
    }

    #[test]
    fn maps_declared_type_names_and_falls_back_to_value_types() {
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("DATE"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Date(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("time"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Time(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("timestamp"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Timestamp(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("boolean"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Boolean(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("bigint"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Bigint(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("int"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Integer(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("integer"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Integer(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("smallint"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Smallint(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("tinyint"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Tinyint(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("double"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Double(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("float"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Real(true)
        ));
        for declared in [
            "varchar",
            "varbinary",
            "json",
            "tuple",
            "row",
            "array",
            "map",
            "ipaddress",
            "uuid",
        ] {
            assert!(matches!(
                TrinoTypeSystem::try_from((Some(declared), TrinoTy::Boolean)).unwrap(),
                TrinoTypeSystem::Varchar(true)
            ));
        }
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("char"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Char(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("decimal"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Double(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((Some("unknown"), TrinoTy::Boolean)).unwrap(),
            TrinoTypeSystem::Boolean(true)
        ));
        assert!(matches!(
            TrinoTypeSystem::try_from((None, TrinoTy::TrinoInt(TrinoInt::I16))).unwrap(),
            TrinoTypeSystem::Smallint(true)
        ));
    }
}
