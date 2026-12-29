use super::errors::BigQuerySourceError;
use anyhow::anyhow;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use gcp_bigquery_client::model::{field_type::FieldType, table_field_schema::TableFieldSchema};

/// Column types of the BigQuery source. The `bool` is `true` when the column is nullable.
#[derive(Copy, Clone, Debug)]
pub enum BigQueryTypeSystem {
    /// BigQuery `BOOL`, read as `bool`.
    Bool(bool),
    /// BigQuery `BOOLEAN` (legacy name for `BOOL`), read as `bool`.
    Boolean(bool),
    /// BigQuery `INT64`, read as `i64`.
    Int64(bool),
    /// BigQuery `INTEGER` (legacy name for `INT64`), read as `i64`.
    Integer(bool),
    /// BigQuery `FLOAT` (legacy name for `FLOAT64`), read as `f64`.
    Float(bool),
    /// BigQuery `FLOAT64`, read as `f64`.
    Float64(bool),
    /// BigQuery `NUMERIC`, read as `f64`, so precision beyond `f64` is lost.
    Numeric(bool),
    /// BigQuery `BIGNUMERIC`, read as `f64`, so precision beyond `f64` is lost.
    Bignumeric(bool),
    /// BigQuery `STRING`, read as `String`.
    String(bool),
    /// BigQuery `BYTES`, read as `String` (the base64 text BigQuery returns).
    Bytes(bool),
    /// BigQuery `DATE`, read as `NaiveDate`.
    Date(bool),
    /// BigQuery `DATETIME`, read as `NaiveDateTime`.
    Datetime(bool),
    /// BigQuery `TIME`, read as `NaiveTime`.
    Time(bool),
    /// BigQuery `TIMESTAMP`, read as `DateTime<Utc>`.
    Timestamp(bool),
    /// BigQuery `ARRAY<BOOL>` (a `REPEATED` field), read as `Vec<Option<bool>>`.
    BoolArray(bool),
    /// BigQuery `ARRAY<INT64>`, read as `Vec<Option<i64>>`.
    Int64Array(bool),
    /// BigQuery `ARRAY<FLOAT64>`, `ARRAY<NUMERIC>` or `ARRAY<BIGNUMERIC>`, read as
    /// `Vec<Option<f64>>` like the scalar types.
    Float64Array(bool),
    /// BigQuery `ARRAY<STRING>` or `ARRAY<BYTES>`, read as `Vec<Option<String>>`.
    StringArray(bool),
}

impl_typesystem! {
    system = BigQueryTypeSystem,
    mappings = {
        { Bool | Boolean => bool }
        { Int64 | Integer  =>  i64 }
        { Float64 | Float | Numeric | Bignumeric  =>  f64 }
        { String | Bytes  =>  String }
        { Date => NaiveDate }
        { Datetime => NaiveDateTime }
        { Time => NaiveTime }
        { Timestamp => DateTime<Utc> }
        { BoolArray => Vec<Option<bool>> }
        { Int64Array => Vec<Option<i64>> }
        { Float64Array => Vec<Option<f64>> }
        { StringArray => Vec<Option<String>> }
    }
}

impl BigQueryTypeSystem {
    /// The type of a result column, from its schema field: the field type, and its mode for
    /// arrays (`REPEATED`, #818). Types ConnectorX can't read are an error naming the column,
    /// instead of a panic.
    pub fn from_field(field: &TableFieldSchema) -> Result<Self, BigQuerySourceError> {
        use BigQueryTypeSystem::*;
        let repeated = field
            .mode
            .as_deref()
            .is_some_and(|mode| mode.eq_ignore_ascii_case("REPEATED"));
        let ty = &field.r#type;
        if repeated {
            return Ok(match ty {
                FieldType::Bool | FieldType::Boolean => BoolArray(true),
                FieldType::Int64 | FieldType::Integer => Int64Array(true),
                FieldType::Float64
                | FieldType::Float
                | FieldType::Numeric
                | FieldType::Bignumeric => Float64Array(true),
                FieldType::String | FieldType::Bytes => StringArray(true),
                _ => {
                    return Err(anyhow!(
                    "column `{}`: BigQuery ARRAY<{:?}> is not supported; arrays of BOOL, INT64, \
                         FLOAT64, NUMERIC, BIGNUMERIC, STRING and BYTES are",
                    field.name,
                    ty
                )
                    .into())
                }
            });
        }
        Ok(match ty {
            FieldType::Record
            | FieldType::Struct
            | FieldType::Geography
            | FieldType::Json
            | FieldType::Interval => {
                return Err(anyhow!(
                    "column `{}`: BigQuery {:?} is not supported",
                    field.name,
                    ty
                )
                .into())
            }
            ty => BigQueryTypeSystem::from(ty),
        })
    }
}

impl<'a> From<&'a FieldType> for BigQueryTypeSystem {
    fn from(ty: &'a FieldType) -> BigQueryTypeSystem {
        use BigQueryTypeSystem::*;
        match ty {
            FieldType::Bool => Bool(true),
            FieldType::Boolean => Boolean(true),
            FieldType::Int64 => Int64(true),
            FieldType::Integer => Integer(true),
            FieldType::Float => Float(true),
            FieldType::Float64 => Float64(true),
            FieldType::Numeric => Numeric(true),
            FieldType::Bignumeric => Bignumeric(true),
            FieldType::String => String(true),
            FieldType::Bytes => Bytes(true),
            FieldType::Date => Date(true),
            FieldType::Datetime => Datetime(true),
            FieldType::Time => Time(true),
            FieldType::Timestamp => Timestamp(true),
            _ => unimplemented!("{}", format!("{:?}", ty)),
        }
    }
}

impl From<BigQueryTypeSystem> for FieldType {
    fn from(ty: BigQueryTypeSystem) -> FieldType {
        use BigQueryTypeSystem::*;
        match ty {
            Bool(_) => FieldType::Bool,
            Boolean(_) => FieldType::Boolean,
            Int64(_) => FieldType::Int64,
            Integer(_) => FieldType::Integer,
            Float64(_) => FieldType::Float64,
            Float(_) => FieldType::Float,
            Numeric(_) => FieldType::Numeric,
            Bignumeric(_) => FieldType::Bignumeric,
            String(_) => FieldType::String,
            Bytes(_) => FieldType::Bytes,
            Date(_) => FieldType::Date,
            Datetime(_) => FieldType::Datetime,
            Time(_) => FieldType::Time,
            Timestamp(_) => FieldType::Timestamp,
            // The element type; the array itself is the field's REPEATED mode.
            BoolArray(_) => FieldType::Bool,
            Int64Array(_) => FieldType::Int64,
            Float64Array(_) => FieldType::Float64,
            StringArray(_) => FieldType::String,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::BigQueryTypeSystem;
    use gcp_bigquery_client::model::{field_type::FieldType, table_field_schema::TableFieldSchema};

    fn field(ty: FieldType, mode: Option<&str>) -> TableFieldSchema {
        let mut field = TableFieldSchema::new("c", ty);
        field.mode = mode.map(str::to_string);
        field
    }

    /// REPEATED fields become array types (#818); other modes keep the scalar type.
    #[test]
    fn repeated_fields_are_arrays() {
        let cases = [
            (FieldType::Bool, "BoolArray(true)"),
            (FieldType::Boolean, "BoolArray(true)"),
            (FieldType::Int64, "Int64Array(true)"),
            (FieldType::Integer, "Int64Array(true)"),
            (FieldType::Float64, "Float64Array(true)"),
            (FieldType::Float, "Float64Array(true)"),
            (FieldType::Numeric, "Float64Array(true)"),
            (FieldType::Bignumeric, "Float64Array(true)"),
            (FieldType::String, "StringArray(true)"),
            (FieldType::Bytes, "StringArray(true)"),
        ];
        for (ty, expected) in cases {
            for mode in ["REPEATED", "repeated"] {
                let got = BigQueryTypeSystem::from_field(&field(ty.clone(), Some(mode))).unwrap();
                assert_eq!(format!("{got:?}"), expected, "{ty:?} {mode}");
            }
        }
        for mode in [None, Some("NULLABLE"), Some("REQUIRED")] {
            let got = BigQueryTypeSystem::from_field(&field(FieldType::Int64, mode)).unwrap();
            assert_eq!(format!("{got:?}"), "Int64(true)");
        }
    }

    /// Unsupported types are an error that names the column, not a panic.
    #[test]
    fn unsupported_fields_are_errors() {
        for (ty, mode) in [
            (FieldType::Date, Some("REPEATED")),
            (FieldType::Timestamp, Some("REPEATED")),
            (FieldType::Record, Some("REPEATED")),
            (FieldType::Struct, None),
            (FieldType::Json, None),
            (FieldType::Geography, None),
            (FieldType::Interval, None),
        ] {
            let err = BigQueryTypeSystem::from_field(&field(ty.clone(), mode)).unwrap_err();
            let msg = err.to_string();
            assert!(
                msg.contains("column `c`") && msg.contains("not supported"),
                "{msg}"
            );
        }
    }

    #[test]
    fn maps_bigquery_field_types_in_both_directions() {
        let fields = [
            (FieldType::Bool, "Bool"),
            (FieldType::Boolean, "Boolean"),
            (FieldType::Int64, "Int64"),
            (FieldType::Integer, "Integer"),
            (FieldType::Float, "Float"),
            (FieldType::Float64, "Float64"),
            (FieldType::Numeric, "Numeric"),
            (FieldType::Bignumeric, "Bignumeric"),
            (FieldType::String, "String"),
            (FieldType::Bytes, "Bytes"),
            (FieldType::Date, "Date"),
            (FieldType::Datetime, "Datetime"),
            (FieldType::Time, "Time"),
            (FieldType::Timestamp, "Timestamp"),
        ];
        for (field, expected) in fields {
            assert_eq!(
                format!("{:?}", BigQueryTypeSystem::from(&field)),
                format!("{expected}(true)")
            );
            let system = BigQueryTypeSystem::from(&field);
            assert_eq!(
                format!("{:?}", FieldType::from(system)),
                format!("{field:?}")
            );
        }
    }
}
