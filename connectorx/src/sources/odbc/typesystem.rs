use super::OdbcSourceError;
use crate::typesystem::DecimalParams;
use anyhow::anyhow;
use fehler::{throw, throws};
use odbc_api::{buffers::BufferDesc, DataType};

/// Column types of the ODBC source.
///
/// The `bool` is `true` when the column is nullable. It always is: drivers often report the
/// nullability of the base table, which is wrong for the outer side of a join.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OdbcTypeSystem {
    /// Integers, except unsigned 64-bit ones.
    BigInt(bool),
    /// Unsigned 64-bit integer.
    UBigInt(bool),
    /// Single-precision floating point.
    Real(bool),
    /// Double-precision floating point.
    Double(bool),
    /// Exact number, scaled by the scale of its column.
    Decimal(bool),
    /// Boolean.
    Bit(bool),
    /// Character data.
    Text(bool),
    /// Binary data.
    Binary(bool),
    /// Calendar date.
    Date(bool),
    /// Time of day, up to microseconds.
    Time(bool),
    /// Date and time without time zone, up to microseconds.
    Timestamp(bool),
}

/// How to read one result column.
#[derive(Debug)]
pub(super) struct Column {
    pub name: String,
    pub ty: OdbcTypeSystem,
    /// Precision and scale of a decimal column.
    pub decimal: Option<DecimalParams>,
    /// C type and size of the buffer. The size of an `unbounded` column is meaningless.
    pub desc: BufferDesc,
    /// The driver gave no length that can be relied on.
    pub unbounded: bool,
}

impl Column {
    /// Decimal precision and scale must agree across partitions too.
    pub fn signature(&self) -> (OdbcTypeSystem, Option<DecimalParams>) {
        (self.ty, self.decimal)
    }

    /// Choose the type of a column. Unknown types are an error unless `unknown_as_text` is set.
    #[throws(OdbcSourceError)]
    pub fn new(
        name: String,
        data_type: DataType,
        is_unsigned: impl FnOnce() -> Result<bool, odbc_api::Error>,
        unknown_as_text: bool,
    ) -> Self {
        use OdbcTypeSystem::*;

        // Use the normal VARCHAR binding. ANSI drivers may reject SQL_C_WCHAR.
        let data_type = match data_type {
            DataType::Unknown | DataType::Other { .. } if unknown_as_text => {
                DataType::Varchar { length: None }
            }
            ty => ty,
        };
        let nullable = true;
        let mut unbounded = false;
        let mut decimal = None;
        // SQLULEN can contain a sentinel as large as usize::MAX. The driver's character
        // count needs up to four UTF-8 bytes or two UTF-16 code units per character.
        let mut length = |units: usize, long: bool| {
            let length = data_type
                .column_size()
                .and_then(|n| n.get().checked_mul(units));
            unbounded = long || length.is_none();
            length.unwrap_or(0)
        };
        let (ty, desc) = match data_type {
            // Always as 64 bits. Drivers differ in whether TINYINT is signed, and SQLite describes
            // 64-bit integers as INTEGER; both would otherwise wrap around silently.
            DataType::BigInt if is_unsigned()? => (UBigInt(nullable), BufferDesc::Text { max_str_len: 20 }),
            DataType::TinyInt | DataType::SmallInt | DataType::Integer | DataType::BigInt => {
                (BigInt(nullable), BufferDesc::I64 { nullable })
            }
            DataType::Real => (Real(nullable), BufferDesc::F32 { nullable }),
            // The precision of SQL_FLOAT counts bits for some drivers and decimal digits for
            // others (15 or 17 for a PostgreSQL float8), so it cannot tell a single apart.
            DataType::Float { .. } | DataType::Double => {
                (Double(nullable), BufferDesc::F64 { nullable })
            }
            DataType::Numeric { precision, scale } | DataType::Decimal { precision, scale } => {
                if !(1..=38).contains(&precision) || scale < 0 || scale as usize > precision {
                    throw!(anyhow!(
                        "ODBC column {name:?} has unsupported decimal precision {precision} and scale {scale}. CAST it to a DECIMAL of at most 38 digits"
                    ));
                }
                decimal = Some(DecimalParams {
                    precision: precision as u8,
                    scale: scale as i8,
                });
                (
                    Decimal(nullable),
                    // Sign, leading zero and decimal point.
                    BufferDesc::Text {
                        max_str_len: precision + 3,
                    },
                )
            }
            DataType::Bit => (Bit(nullable), BufferDesc::Bit { nullable }),
            DataType::Date => (Date(nullable), BufferDesc::Date { nullable }),
            DataType::Time { precision } | DataType::Timestamp { precision }
                if !(0..=6).contains(&precision) =>
            {
                throw!(anyhow!(
                    "ODBC column {name:?} has {precision} fractional digits of a second. CAST it to at most 6"
                ))
            }
            // The C struct for a time has no fraction.
            DataType::Time { .. } => (Time(nullable), BufferDesc::Text { max_str_len: 32 }),
            DataType::Timestamp { .. } => (Timestamp(nullable), BufferDesc::Timestamp { nullable }),
            DataType::Char { .. } | DataType::Varchar { .. } | DataType::LongVarchar { .. } => {
                let long = matches!(data_type, DataType::LongVarchar { .. });
                // The narrow encoding on Windows is the ANSI code page, not UTF-8.
                let desc = if cfg!(windows) {
                    BufferDesc::WText {
                        max_str_len: length(2, long),
                    }
                } else {
                    BufferDesc::Text {
                        max_str_len: length(4, long),
                    }
                };
                (Text(nullable), desc)
            }
            DataType::WChar { .. } | DataType::WVarchar { .. } | DataType::WLongVarchar { .. } => {
                let long = matches!(data_type, DataType::WLongVarchar { .. });
                let max_str_len = length(2, long);
                (Text(nullable), BufferDesc::WText { max_str_len })
            }
            DataType::Binary { .. }
            | DataType::Varbinary { .. }
            | DataType::LongVarbinary { .. } => {
                let long = matches!(data_type, DataType::LongVarbinary { .. });
                let max_bytes = length(1, long);
                (Binary(nullable), BufferDesc::Binary { max_bytes })
            }
            DataType::Unknown | DataType::Other { .. } => throw!(anyhow!(
                "ODBC column {name:?} has unsupported type code {}. CAST it to a supported type, or set type_fallback_to_varchar=true to read such columns as text",
                data_type.data_type().0
            )),
        };
        Self {
            name,
            ty,
            decimal,
            desc,
            unbounded,
        }
    }

    /// Bytes that one row of this column takes in a bound buffer, including its length indicator.
    pub fn row_bytes(&self) -> usize {
        let value = match self.desc {
            BufferDesc::Text { max_str_len } => max_str_len.saturating_add(1),
            BufferDesc::WText { max_str_len } => max_str_len.saturating_add(1).saturating_mul(2),
            BufferDesc::Binary { max_bytes } => max_bytes,
            _ => 16,
        };
        value.saturating_add(std::mem::size_of::<isize>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use odbc_api::sys::SqlDataType;
    use std::num::NonZeroUsize;

    fn column(data_type: DataType, unsigned: bool) -> Result<Column, OdbcSourceError> {
        Column::new("c".into(), data_type, || Ok(unsigned), false)
    }

    #[test]
    fn integers_are_read_as_64_bits() {
        // SQLite, for example, describes 64-bit integers as INTEGER.
        for unsigned in [false, true] {
            for data_type in [DataType::TinyInt, DataType::SmallInt, DataType::Integer] {
                let column = column(data_type, unsigned).unwrap();
                assert_eq!(column.ty, OdbcTypeSystem::BigInt(true));
                assert_eq!(column.desc, BufferDesc::I64 { nullable: true });
            }
        }
        let signed = column(DataType::BigInt, false).unwrap();
        assert_eq!(signed.ty, OdbcTypeSystem::BigInt(true));
        let unsigned = column(DataType::BigInt, true).unwrap();
        assert_eq!(unsigned.ty, OdbcTypeSystem::UBigInt(true));
    }

    #[test]
    fn only_bigint_needs_the_drivers_signedness() {
        let describe = |ty| {
            Column::new(
                "c".into(),
                ty,
                || {
                    Err(odbc_api::Error::NoDiagnostics {
                        function: "SQLColAttribute",
                    })
                },
                false,
            )
        };
        assert!(matches!(
            describe(DataType::BigInt),
            Err(OdbcSourceError::OdbcError(_))
        ));
        assert!(describe(DataType::Integer).is_ok());
        assert!(describe(DataType::Varchar { length: None }).is_ok());
    }

    #[test]
    fn float_precision_does_not_select_single_precision() {
        for precision in [15, 17, 24, 53] {
            let column = column(DataType::Float { precision }, false).unwrap();
            assert_eq!(column.ty, OdbcTypeSystem::Double(true));
        }
        assert_eq!(
            column(DataType::Real, false).unwrap().ty,
            OdbcTypeSystem::Real(true)
        );
    }

    #[test]
    fn long_and_unsized_columns_are_unbounded() {
        let length = NonZeroUsize::new(8);
        for (data_type, unbounded) in [
            (DataType::Varchar { length }, false),
            (DataType::WVarchar { length }, false),
            (DataType::Varbinary { length }, false),
            (DataType::Varchar { length: None }, true),
            (DataType::Varbinary { length: None }, true),
            (DataType::LongVarchar { length }, true),
            (DataType::WLongVarchar { length }, true),
            (DataType::LongVarbinary { length }, true),
        ] {
            assert_eq!(
                column(data_type, false).unwrap().unbounded,
                unbounded,
                "{data_type:?}"
            );
        }
    }

    #[test]
    fn oversized_driver_widths_use_the_unbound_path() {
        let length = NonZeroUsize::new(usize::MAX);
        for data_type in [
            DataType::Varchar { length },
            DataType::WVarchar { length },
            DataType::LongVarchar { length },
            DataType::WLongVarchar { length },
        ] {
            assert!(column(data_type, false).unwrap().unbounded);
        }
    }

    #[test]
    fn unsupported_types_are_errors_that_name_the_column() {
        let other = DataType::Other {
            data_type: SqlDataType(-9999),
            column_size: None,
            decimal_digits: 0,
        };
        for data_type in [
            DataType::Unknown,
            other,
            DataType::Decimal {
                precision: 39,
                scale: 0,
            },
            DataType::Decimal {
                precision: 5,
                scale: -1,
            },
            DataType::Numeric {
                precision: 5,
                scale: 6,
            },
            DataType::Timestamp { precision: 7 },
            DataType::Time { precision: 9 },
        ] {
            let error = column(data_type, false).unwrap_err().to_string();
            assert!(error.contains("\"c\"") && error.contains("CAST"), "{error}");
        }
        let varchar = column(DataType::Varchar { length: None }, false).unwrap();
        for data_type in [DataType::Unknown, other] {
            let text = Column::new("c".into(), data_type, || Ok(false), true).unwrap();
            assert_eq!(text.ty, varchar.ty);
            assert_eq!(text.desc, varchar.desc);
            assert!(text.unbounded);
        }
    }
}
