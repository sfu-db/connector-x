use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use rust_decimal::Decimal;
#[cfg(feature = "src_mssql_tiberius")]
use tiberius::{ColumnData, ColumnType, FromSql};
use uuid_old::Uuid;

/// Maximum valid `datetimeoffset` offset from UTC, in minutes (±14:00).
pub(crate) const DATETIMEOFFSET_MAX_OFFSET_MINUTES: i16 = 14 * 60;

// https://docs.microsoft.com/en-us/openspecs/windows_protocols/ms-tds/ce3183a6-9d89-47e8-a02f-de5a1a1303de
/// Column types of the SQL Server source. The `bool` is `true` when the column is nullable.
#[derive(Copy, Clone, Debug)]
pub enum MsSQLTypeSystem {
    /// SQL Server `tinyint` (unsigned 8-bit).
    Tinyint(bool),
    /// SQL Server `smallint`.
    Smallint(bool),
    /// SQL Server `int`.
    Int(bool),
    /// SQL Server `bigint`.
    Bigint(bool),
    /// Nullable SQL Server integer of any width, read as `i64`.
    Intn(bool),
    /// SQL Server `real` (`float(24)`).
    Float24(bool),
    /// SQL Server `float` (`float(53)`).
    Float53(bool),
    /// Nullable SQL Server float of either width, read as `f64`.
    Floatn(bool),
    /// SQL Server `bit`.
    Bit(bool),
    /// SQL Server `nvarchar`.
    Nvarchar(bool),
    /// SQL Server `varchar`.
    Varchar(bool),
    /// SQL Server `nchar`.
    Nchar(bool),
    /// SQL Server `char`.
    Char(bool),
    /// SQL Server `ntext`.
    Ntext(bool),
    /// SQL Server `text`.
    Text(bool),
    /// SQL Server `binary`.
    Binary(bool),
    /// SQL Server `varbinary`.
    Varbinary(bool),
    /// SQL Server `image`.
    Image(bool),
    /// SQL Server `uniqueidentifier`.
    Uniqueidentifier(bool),
    /// SQL Server `numeric`.
    Numeric(bool),
    /// SQL Server `decimal`.
    Decimal(bool),
    /// SQL Server `datetime`.
    Datetime(bool),
    /// SQL Server `datetime2`.
    Datetime2(bool),
    /// SQL Server `smalldatetime`.
    Smalldatetime(bool),
    /// SQL Server `date`.
    Date(bool),
    /// SQL Server `time`.
    Time(bool),
    /// SQL Server `datetimeoffset`, read as UTC.
    Datetimeoffset(bool),
    /// SQL Server `money`, read as `f64`.
    Money(bool),
    /// SQL Server `smallmoney`, read as `f32`.
    SmallMoney(bool),
}

impl_typesystem! {
    system = MsSQLTypeSystem,
    mappings = {
        { Tinyint  => u8 }
        { Smallint => i16 }
        { Int => i32 }
        { Bigint => i64 }
        { Intn => IntN }
        { Float24 | SmallMoney => f32 }
        { Float53 | Money => f64 }
        { Floatn => FloatN }
        { Bit => bool }
        { Nvarchar | Varchar | Nchar | Char | Text | Ntext => &'r str }
        { Binary | Varbinary | Image => &'r [u8] }
        { Uniqueidentifier => Uuid }
        { Numeric | Decimal => Decimal }
        { Datetime | Datetime2 | Smalldatetime => NaiveDateTime }
        { Date => NaiveDate }
        { Time => NaiveTime }
        { Datetimeoffset => DateTime<Utc> }
    }
}

impl MsSQLTypeSystem {
    /// `ty` for a column ConnectorX can read; otherwise an error that names the column
    /// and how to read it anyway, instead of a panic. `sql_type` is the driver's name
    /// for the column's type.
    pub(crate) fn for_column(
        column: &str,
        sql_type: &str,
        ty: Option<MsSQLTypeSystem>,
    ) -> Result<MsSQLTypeSystem, crate::errors::ConnectorXError> {
        ty.ok_or_else(|| {
            let quoted = format!("[{}]", column.replace(']', "]]"));
            let (name, how) = match sql_type.to_ascii_lowercase().as_str() {
                "xml" => ("xml", format!("`CAST({quoted} AS nvarchar(max))`")),
                "udt" => (
                    "a CLR type (geography, geometry, hierarchyid or user-defined)",
                    format!(
                        "`{quoted}.ToString()` for its text, or \
                         `CAST({quoted} AS varbinary(max))` for its bytes"
                    ),
                ),
                "ssvariant" => ("sql_variant", format!("`CAST({quoted} AS nvarchar(4000))`")),
                "json" => ("json", format!("`CAST({quoted} AS nvarchar(max))`")),
                "vector" => ("vector", format!("`CAST({quoted} AS nvarchar(max))`")),
                _ => (sql_type, format!("`CAST({quoted} AS nvarchar(max))`")),
            };
            let name = if name.starts_with("a CLR") {
                name.to_string()
            } else {
                format!("SQL Server type `{name}`")
            };
            crate::errors::ConnectorXError::Other(anyhow::anyhow!(
                "column `{column}` has {name}, which ConnectorX cannot read; \
                 convert it in the query, e.g. {how}"
            ))
        })
    }
}

#[cfg(feature = "src_mssql_tiberius")]
impl MsSQLTypeSystem {
    /// The type of a Tiberius column, or `None` for one ConnectorX cannot read.
    pub fn from_tiberius_type(ty: &ColumnType) -> Option<MsSQLTypeSystem> {
        use MsSQLTypeSystem::*;

        Some(match ty {
            ColumnType::Int1 => Tinyint(false),
            ColumnType::Int2 => Smallint(false),
            ColumnType::Int4 => Int(false),
            ColumnType::Int8 => Bigint(false),
            ColumnType::Intn => Intn(true),
            ColumnType::Float4 => Float24(false),
            ColumnType::Float8 => Float53(false),
            ColumnType::Floatn => Floatn(true),
            ColumnType::Bit => Bit(false),
            ColumnType::Bitn => Bit(true), // nullable int, var-length
            ColumnType::NVarchar => Nvarchar(true),
            ColumnType::BigVarChar => Varchar(true),
            ColumnType::NChar => Nchar(true),
            ColumnType::BigChar => Char(true),
            ColumnType::NText => Ntext(true),
            ColumnType::Text => Text(true),
            ColumnType::BigBinary => Binary(true),
            ColumnType::BigVarBin => Varbinary(true),
            ColumnType::Image => Image(true),
            ColumnType::Guid => Uniqueidentifier(true),
            ColumnType::Decimaln => Decimal(true),
            ColumnType::Numericn => Numeric(true),
            ColumnType::Datetime => Datetime(false),
            ColumnType::Datetime2 => Datetime2(true),
            ColumnType::Datetimen => Datetime(true),
            ColumnType::Datetime4 => Datetime(false),
            ColumnType::Daten => Date(true),
            ColumnType::Timen => Time(true),
            ColumnType::DatetimeOffsetn => Datetimeoffset(true),
            ColumnType::Money => Money(true),
            ColumnType::Money4 => SmallMoney(true),
            _ => return None,
        })
    }
}

/// Panics on a type ConnectorX cannot read; [`MsSQLTypeSystem::from_tiberius_type`]
/// returns `None` instead.
#[cfg(feature = "src_mssql_tiberius")]
impl<'a> From<&'a ColumnType> for MsSQLTypeSystem {
    fn from(ty: &'a ColumnType) -> MsSQLTypeSystem {
        MsSQLTypeSystem::from_tiberius_type(ty).unwrap_or_else(|| unimplemented!("{:?}", ty))
    }
}

/// `mssql-tds`'s wire-level metadata is coarser than Tiberius's: nullable
/// int/float columns are all reported as a single `IntN`/`FltN` variant
/// regardless of byte width (the actual width is only known once a row is
/// decoded into a [`mssql_tds::datatypes::column_values::ColumnValues`]).
/// This mirrors how `MsSQLTypeSystem::Intn`/`Floatn` already behave on the
/// Tiberius path today, so no new type-system variants are needed.
#[cfg(feature = "src_mssql_tds")]
impl MsSQLTypeSystem {
    /// The type of an `mssql-tds` column, or `None` for one ConnectorX cannot read.
    pub fn from_tds_metadata(
        meta: &mssql_tds::query::metadata::ColumnMetadata,
    ) -> Option<MsSQLTypeSystem> {
        use mssql_tds::datatypes::sqldatatypes::TdsDataType;
        use MsSQLTypeSystem::*;

        let nullable = meta.is_nullable();
        Some(match meta.data_type {
            TdsDataType::Int1 => Tinyint(nullable),
            TdsDataType::Int2 => Smallint(nullable),
            TdsDataType::Int4 => Int(nullable),
            TdsDataType::Int8 => Bigint(nullable),
            TdsDataType::IntN => Intn(true),
            TdsDataType::Flt4 => Float24(nullable),
            TdsDataType::Flt8 => Float53(nullable),
            TdsDataType::FltN => Floatn(true),
            TdsDataType::Bit | TdsDataType::BitN => Bit(nullable),
            TdsDataType::NVarChar => Nvarchar(true),
            TdsDataType::BigVarChar => Varchar(true),
            TdsDataType::NChar => Nchar(true),
            TdsDataType::BigChar => Char(true),
            TdsDataType::NText => Ntext(true),
            TdsDataType::Text => Text(true),
            TdsDataType::BigBinary => Binary(true),
            TdsDataType::BigVarBinary => Varbinary(true),
            TdsDataType::Image => Image(true),
            TdsDataType::Guid => Uniqueidentifier(true),
            TdsDataType::DecimalN | TdsDataType::Decimal => Decimal(true),
            TdsDataType::NumericN | TdsDataType::Numeric => Numeric(true),
            TdsDataType::DateTime | TdsDataType::DateTim4 => Datetime(nullable),
            TdsDataType::DateTimeN => Datetime(true),
            TdsDataType::DateTime2N => Datetime2(true),
            TdsDataType::DateN => Date(true),
            TdsDataType::TimeN => Time(true),
            TdsDataType::DateTimeOffsetN => Datetimeoffset(true),
            // Only a fixed-width `Money4` wire type (non-nullable smallmoney)
            // is treated as SmallMoney/f32. A nullable smallmoney column is
            // sent as the generic `MoneyN` wire type with a per-row length
            // (4 or 8 bytes) that isn't known statically from metadata alone
            // - matching Tiberius, which always maps its nullable `MONEYN`
            // wire type to F64 regardless of the per-row byte length (see
            // tiberius's `money::decode`), so parity requires treating
            // `MoneyN` as `Money` (f64) here too, never `SmallMoney`.
            TdsDataType::Money => Money(nullable),
            TdsDataType::MoneyN => Money(true),
            TdsDataType::Money4 => SmallMoney(nullable),
            _ => return None,
        })
    }
}

/// Panics on a type ConnectorX cannot read; [`MsSQLTypeSystem::from_tds_metadata`]
/// returns `None` instead.
#[cfg(feature = "src_mssql_tds")]
impl<'a> From<&'a mssql_tds::query::metadata::ColumnMetadata> for MsSQLTypeSystem {
    fn from(meta: &'a mssql_tds::query::metadata::ColumnMetadata) -> MsSQLTypeSystem {
        MsSQLTypeSystem::from_tds_metadata(meta)
            .unwrap_or_else(|| unimplemented!("{:?}", meta.data_type))
    }
}

/// Value of a nullable integer column of any width, widened to `i64`.
pub struct IntN(pub i64);
#[cfg(feature = "src_mssql_tiberius")]
impl<'a> FromSql<'a> for IntN {
    fn from_sql(value: &'a ColumnData<'static>) -> Result<Option<Self>, tiberius::error::Error> {
        match value {
            ColumnData::U8(None)
            | ColumnData::I16(None)
            | ColumnData::I32(None)
            | ColumnData::I64(None) => Ok(None),
            ColumnData::U8(Some(d)) => Ok(Some(IntN(*d as i64))),
            ColumnData::I16(Some(d)) => Ok(Some(IntN(*d as i64))),
            ColumnData::I32(Some(d)) => Ok(Some(IntN(*d as i64))),
            ColumnData::I64(Some(d)) => Ok(Some(IntN(*d))),
            v => Err(tiberius::error::Error::Conversion(
                format!("cannot interpret {:?} as a intn value", v).into(),
            )),
        }
    }
}

/// Value of a nullable float column of either width, widened to `f64`.
pub struct FloatN(pub f64);
#[cfg(feature = "src_mssql_tiberius")]
impl<'a> FromSql<'a> for FloatN {
    fn from_sql(value: &'a ColumnData<'static>) -> Result<Option<Self>, tiberius::error::Error> {
        match value {
            ColumnData::F32(None) | ColumnData::F64(None) => Ok(None),
            ColumnData::F32(Some(d)) => Ok(Some(FloatN(*d as f64))),
            ColumnData::F64(Some(d)) => Ok(Some(FloatN(*d))),
            v => Err(tiberius::error::Error::Conversion(
                format!("cannot interpret {:?} as a floatn value", v).into(),
            )),
        }
    }
}

/// Tiberius `datetimeoffset` decoded as a UTC instant.
///
/// tiberius 0.7.3's `FromSql` implementations for `DateTime<Utc>` and
/// `DateTime<FixedOffset>` subtract the wire offset from the already-UTC
/// `datetime2` component a second time. Decode `ColumnData::DateTimeOffset`
/// directly and keep the wire `datetime2` value as UTC so the Tiberius backend
/// returns the same instant as mssql-tds.
#[cfg(feature = "src_mssql_tiberius")]
pub(crate) struct TiberiusDateTimeUtc(pub DateTime<Utc>);

#[cfg(feature = "src_mssql_tiberius")]
impl<'a> FromSql<'a> for TiberiusDateTimeUtc {
    fn from_sql(value: &'a ColumnData<'static>) -> Result<Option<Self>, tiberius::error::Error> {
        match value {
            ColumnData::DateTimeOffset(None) => Ok(None),
            ColumnData::DateTimeOffset(Some(dto)) => {
                let offset = dto.offset();
                if !(-DATETIMEOFFSET_MAX_OFFSET_MINUTES..=DATETIMEOFFSET_MAX_OFFSET_MINUTES)
                    .contains(&offset)
                {
                    return Err(tiberius::error::Error::Conversion(
                        format!("datetimeoffset offset out of range: {offset} minutes").into(),
                    ));
                }
                let datetime2 = dto.datetime2();
                let date = NaiveDate::from_ymd_opt(1, 1, 1)
                    .and_then(|base| {
                        base.checked_add_signed(chrono::Duration::days(i64::from(
                            datetime2.date().days(),
                        )))
                    })
                    .ok_or_else(|| {
                        tiberius::error::Error::Conversion(
                            format!(
                                "datetimeoffset date out of range: {} days since 0001-01-01",
                                datetime2.date().days()
                            )
                            .into(),
                        )
                    })?;
                let time = datetime2.time();
                let scale = time.scale();
                if scale > 9 {
                    return Err(tiberius::error::Error::Conversion(
                        format!("datetimeoffset time scale out of range: {scale}").into(),
                    ));
                }
                let nanos = u128::from(time.increments())
                    .checked_mul(10u128.pow(u32::from(9 - scale)))
                    .filter(|&nanos| nanos < 86_400_000_000_000)
                    .ok_or_else(|| {
                        tiberius::error::Error::Conversion(
                            format!(
                                "datetimeoffset time out of range: {} increments",
                                time.increments()
                            )
                            .into(),
                        )
                    })?;
                let secs = (nanos / 1_000_000_000) as u32;
                let subsec_nanos = (nanos % 1_000_000_000) as u32;
                let naive_time = NaiveTime::from_num_seconds_from_midnight_opt(secs, subsec_nanos)
                    .ok_or_else(|| {
                        tiberius::error::Error::Conversion(
                            "datetimeoffset time out of range".into(),
                        )
                    })?;
                Ok(Some(TiberiusDateTimeUtc(
                    DateTime::<Utc>::from_naive_utc_and_offset(date.and_time(naive_time), Utc),
                )))
            }
            other => Err(tiberius::error::Error::Conversion(
                format!("cannot interpret {:?} as a datetimeoffset value", other).into(),
            )),
        }
    }
}

#[cfg(all(test, feature = "src_mssql_tiberius"))]
mod tests {
    use super::{FloatN, IntN, MsSQLTypeSystem, TiberiusDateTimeUtc};
    use chrono::{DateTime, Utc};
    use tiberius::time::{Date, DateTime2, DateTimeOffset, Time};
    use tiberius::{ColumnData, ColumnType, FromSql};

    #[test]
    fn unsupported_types_are_errors_that_name_the_column() {
        for (ty, name, how) in [
            (
                ColumnType::Xml,
                "SQL Server type `xml`",
                "CAST([doc] AS nvarchar(max))",
            ),
            (
                ColumnType::Udt,
                "a CLR type (geography",
                "[doc].ToString()` for its text, or `CAST([doc] AS varbinary(max))",
            ),
            (
                ColumnType::SSVariant,
                "SQL Server type `sql_variant`",
                "CAST([doc] AS nvarchar(4000))",
            ),
        ] {
            assert!(MsSQLTypeSystem::from_tiberius_type(&ty).is_none(), "{ty:?}");
            let err = MsSQLTypeSystem::for_column(
                "doc",
                &format!("{ty:?}"),
                MsSQLTypeSystem::from_tiberius_type(&ty),
            )
            .unwrap_err()
            .to_string();
            assert!(
                err.starts_with(&format!("column `doc` has {name}")),
                "{err}"
            );
            assert!(err.contains(how), "{err}");
        }
    }

    #[test]
    fn unsupported_type_hint_escapes_the_column_name() {
        let err = MsSQLTypeSystem::for_column("a]b", "Xml", None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("CAST([a]]b] AS nvarchar(max))"), "{err}");
    }

    #[test]
    fn maps_column_types() {
        let cases = [
            (ColumnType::Int1, "Tinyint(false)"),
            (ColumnType::Int2, "Smallint(false)"),
            (ColumnType::Int4, "Int(false)"),
            (ColumnType::Int8, "Bigint(false)"),
            (ColumnType::Intn, "Intn"),
            (ColumnType::Float4, "Float24(false)"),
            (ColumnType::Float8, "Float53(false)"),
            (ColumnType::Floatn, "Floatn"),
            (ColumnType::Bit, "Bit(false)"),
            (ColumnType::Bitn, "Bit"),
            (ColumnType::NVarchar, "Nvarchar"),
            (ColumnType::BigVarChar, "Varchar"),
            (ColumnType::NChar, "Nchar"),
            (ColumnType::BigChar, "Char"),
            (ColumnType::NText, "Ntext"),
            (ColumnType::Text, "Text"),
            (ColumnType::BigBinary, "Binary"),
            (ColumnType::BigVarBin, "Varbinary"),
            (ColumnType::Image, "Image"),
            (ColumnType::Guid, "Uniqueidentifier"),
            (ColumnType::Decimaln, "Decimal"),
            (ColumnType::Numericn, "Numeric"),
            (ColumnType::Datetime, "Datetime(false)"),
            (ColumnType::Datetime2, "Datetime2"),
            (ColumnType::Datetimen, "Datetime"),
            (ColumnType::Datetime4, "Datetime(false)"),
            (ColumnType::Daten, "Date"),
            (ColumnType::Timen, "Time"),
            (ColumnType::DatetimeOffsetn, "Datetimeoffset"),
            (ColumnType::Money, "Money"),
            (ColumnType::Money4, "SmallMoney"),
        ];

        for (ty, expected) in cases {
            assert_eq!(
                format!("{:?}", MsSQLTypeSystem::from(&ty)),
                if expected.contains('(') {
                    expected.to_owned()
                } else {
                    format!("{expected}(true)")
                }
            );
        }
        assert!(matches!(
            MsSQLTypeSystem::from(&ColumnType::Int1),
            MsSQLTypeSystem::Tinyint(false)
        ));
        assert!(matches!(
            MsSQLTypeSystem::from(&ColumnType::Datetime),
            MsSQLTypeSystem::Datetime(false)
        ));
        assert!(matches!(
            MsSQLTypeSystem::from(&ColumnType::Datetime4),
            MsSQLTypeSystem::Datetime(false)
        ));
    }

    #[test]
    fn parses_nullable_integer_and_float_values() {
        let integer_values = [
            ColumnData::U8(Some(1)),
            ColumnData::I16(Some(2)),
            ColumnData::I32(Some(3)),
            ColumnData::I64(Some(4)),
        ];
        for (value, expected) in integer_values.iter().zip(1..=4) {
            assert_eq!(IntN::from_sql(value).unwrap().unwrap().0, expected);
        }
        for value in [
            ColumnData::U8(None),
            ColumnData::I16(None),
            ColumnData::I32(None),
            ColumnData::I64(None),
        ] {
            assert!(IntN::from_sql(&value).unwrap().is_none());
        }
        assert!(IntN::from_sql(&ColumnData::Bit(Some(true))).is_err());

        let float_values = [ColumnData::F32(Some(1.5)), ColumnData::F64(Some(2.5))];
        assert_eq!(FloatN::from_sql(&float_values[0]).unwrap().unwrap().0, 1.5);
        assert_eq!(FloatN::from_sql(&float_values[1]).unwrap().unwrap().0, 2.5);
        assert!(FloatN::from_sql(&ColumnData::F32(None)).unwrap().is_none());
        assert!(FloatN::from_sql(&ColumnData::F64(None)).unwrap().is_none());
        assert!(FloatN::from_sql(&ColumnData::Bit(Some(true))).is_err());
    }

    fn expected_utc(
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
        nanos: u32,
    ) -> DateTime<Utc> {
        DateTime::<Utc>::from_naive_utc_and_offset(
            chrono::NaiveDate::from_ymd_opt(year, month, day)
                .unwrap()
                .and_hms_nano_opt(hour, minute, second, nanos)
                .unwrap(),
            Utc,
        )
    }

    fn days_since_year_one(year: i32, month: u32, day: u32) -> u32 {
        chrono::NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .signed_duration_since(chrono::NaiveDate::from_ymd_opt(1, 1, 1).unwrap())
            .num_days() as u32
    }

    fn tiberius_dto(days: u32, ticks_100ns: u64, offset: i16) -> ColumnData<'static> {
        ColumnData::DateTimeOffset(Some(DateTimeOffset::new(
            DateTime2::new(Date::new(days), Time::new(ticks_100ns, 7)),
            offset,
        )))
    }

    fn ticks_scale7(hour: u64, minute: u64, second: u64, fraction_100ns: u64) -> u64 {
        (hour * 3600 + minute * 60 + second) * 10_000_000 + fraction_100ns
    }

    #[test]
    fn datetimeoffset_from_sql_keeps_wire_utc_instant() {
        let day = days_since_year_one(2026, 10, 16);
        let cases = [
            (
                tiberius_dto(day, ticks_scale7(9, 34, 56, 1_234_567), 180),
                expected_utc(2026, 10, 16, 9, 34, 56, 123_456_700),
            ),
            (
                tiberius_dto(day, ticks_scale7(16, 34, 56, 1_234_567), -240),
                expected_utc(2026, 10, 16, 16, 34, 56, 123_456_700),
            ),
            (
                tiberius_dto(day, ticks_scale7(7, 4, 56, 1_234_567), 330),
                expected_utc(2026, 10, 16, 7, 4, 56, 123_456_700),
            ),
            (
                tiberius_dto(day, ticks_scale7(9, 34, 56, 1_234_567), 0),
                expected_utc(2026, 10, 16, 9, 34, 56, 123_456_700),
            ),
        ];
        for (wire, expected) in cases {
            let decoded = TiberiusDateTimeUtc::from_sql(&wire).unwrap().unwrap();
            assert_eq!(decoded.0, expected);
        }
        let null = TiberiusDateTimeUtc::from_sql(&ColumnData::DateTimeOffset(None)).unwrap();
        assert!(null.is_none());
        for offset in [-14 * 60, 14 * 60] {
            let decoded = TiberiusDateTimeUtc::from_sql(&tiberius_dto(0, 0, offset))
                .unwrap()
                .unwrap();
            assert_eq!(decoded.0, expected_utc(1, 1, 1, 0, 0, 0, 0));
        }
        for offset in [-841, 841] {
            assert!(TiberiusDateTimeUtc::from_sql(&tiberius_dto(0, 0, offset)).is_err());
        }
        assert!(TiberiusDateTimeUtc::from_sql(&ColumnData::I32(Some(1))).is_err());
    }
}

#[cfg(all(test, feature = "src_mssql_tds"))]
mod tds_tests {
    use super::MsSQLTypeSystem;
    use mssql_tds::datatypes::sqldatatypes::TdsDataType;
    use mssql_tds::query::metadata::ColumnMetadata;
    use mssql_tds::test_client_support::udt_column;

    fn column(data_type: TdsDataType) -> ColumnMetadata {
        let mut meta = udt_column(16);
        meta.data_type = data_type;
        meta.flags = 0;
        meta
    }

    #[test]
    fn maps_supported_metadata() {
        let ty = MsSQLTypeSystem::from(&column(TdsDataType::Int4));
        assert_eq!(format!("{ty:?}"), "Int(false)");
    }

    #[test]
    #[should_panic(expected = "Udt")]
    fn from_still_panics_on_unsupported_metadata() {
        let _ = MsSQLTypeSystem::from(&column(TdsDataType::Udt));
    }

    #[test]
    fn unsupported_metadata_is_none_and_an_error_that_names_the_column() {
        for (ty, name) in [
            (TdsDataType::Xml, "SQL Server type `xml`"),
            (TdsDataType::Udt, "a CLR type (geography"),
            (TdsDataType::SsVariant, "SQL Server type `sql_variant`"),
            (TdsDataType::Json, "SQL Server type `json`"),
            (TdsDataType::Vector, "SQL Server type `vector`"),
        ] {
            let meta = column(ty);
            assert!(
                MsSQLTypeSystem::from_tds_metadata(&meta).is_none(),
                "{ty:?}"
            );
            let err = MsSQLTypeSystem::for_column("doc", &format!("{ty:?}"), None)
                .unwrap_err()
                .to_string();
            assert!(
                err.starts_with(&format!("column `doc` has {name}")),
                "{err}"
            );
        }
    }

    #[test]
    fn other_unsupported_types_suggest_nvarchar() {
        let err = MsSQLTypeSystem::for_column("doc", "Tvp", None)
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with("column `doc` has SQL Server type `Tvp`")
                && err.contains("CAST([doc] AS nvarchar(max))"),
            "{err}"
        );
    }
}
