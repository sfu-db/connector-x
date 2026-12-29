use crate::errors::ConnectorXPythonError;
use crate::pandas::destination::PandasDestination;
use crate::pandas::typesystem::{DateTimeWrapperMicro, PandasTypeSystem};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use connectorx::{
    impl_transport,
    sources::bigquery::{BigQuerySource, BigQueryTypeSystem},
    typesystem::TypeConversion,
};

#[allow(dead_code)]
pub struct BigQueryPandasTransport<'py>(&'py ());

impl_transport!(
    name = BigQueryPandasTransport<'tp>,
    error = ConnectorXPythonError,
    systems = BigQueryTypeSystem => PandasTypeSystem,
    route = BigQuerySource => PandasDestination<'tp>,
    mappings = {
        { Bool[bool]                 => Bool[bool]              | conversion auto }
        { Boolean[bool]              => Bool[bool]              | conversion none }
        { Int64[i64]                 => I64[i64]                | conversion auto }
        { Integer[i64]               => I64[i64]                | conversion none }
        { Float64[f64]               => F64[f64]                | conversion auto }
        { Float[f64]                 => F64[f64]                | conversion none }
        { Numeric[f64]               => F64[f64]                | conversion none }
        { Bignumeric[f64]            => F64[f64]                | conversion none }
        { String[String]             => String[String]          | conversion auto }
        { Bytes[String]              => String[String]          | conversion none }
        { Date[NaiveDate]            => DateTimeMicro[DateTimeWrapperMicro] | conversion option }
        { Datetime[NaiveDateTime]    => DateTimeMicro[DateTimeWrapperMicro] | conversion option }
        { Time[NaiveTime]            => String[String]          | conversion option }
        { Timestamp[DateTime<Utc>]   => DateTimeMicro[DateTimeWrapperMicro] | conversion option }
        { BoolArray[Vec<Option<bool>>]   => BoolArray[Vec<bool>]   | conversion option }
        { Int64Array[Vec<Option<i64>>]   => I64Array[Vec<i64>]     | conversion option }
        { Float64Array[Vec<Option<f64>>] => F64Array[Vec<f64>]     | conversion option }
    }
);

impl<'py> TypeConversion<NaiveDate, DateTimeWrapperMicro> for BigQueryPandasTransport<'py> {
    fn convert(val: NaiveDate) -> DateTimeWrapperMicro {
        DateTimeWrapperMicro(DateTime::from_naive_utc_and_offset(
            val.and_hms_opt(0, 0, 0)
                .unwrap_or_else(|| panic!("and_hms_opt got None from {:?}", val)),
            Utc,
        ))
    }
}

impl<'py> TypeConversion<NaiveDateTime, DateTimeWrapperMicro> for BigQueryPandasTransport<'py> {
    fn convert(val: NaiveDateTime) -> DateTimeWrapperMicro {
        DateTimeWrapperMicro(DateTime::from_naive_utc_and_offset(val, Utc))
    }
}

impl<'py> TypeConversion<DateTime<Utc>, DateTimeWrapperMicro> for BigQueryPandasTransport<'py> {
    fn convert(val: DateTime<Utc>) -> DateTimeWrapperMicro {
        DateTimeWrapperMicro(val)
    }
}

impl<'py> TypeConversion<NaiveTime, String> for BigQueryPandasTransport<'py> {
    fn convert(val: NaiveTime) -> String {
        val.to_string()
    }
}

// BigQuery arrays can't contain NULL elements (a query that returns one fails), so dropping
// `None` loses nothing; floats keep the position as NaN anyway (#818).
impl<'py> TypeConversion<Vec<Option<bool>>, Vec<bool>> for BigQueryPandasTransport<'py> {
    fn convert(val: Vec<Option<bool>>) -> Vec<bool> {
        val.into_iter().flatten().collect()
    }
}

impl<'py> TypeConversion<Vec<Option<i64>>, Vec<i64>> for BigQueryPandasTransport<'py> {
    fn convert(val: Vec<Option<i64>>) -> Vec<i64> {
        val.into_iter().flatten().collect()
    }
}

impl<'py> TypeConversion<Vec<Option<f64>>, Vec<f64>> for BigQueryPandasTransport<'py> {
    fn convert(val: Vec<Option<f64>>) -> Vec<f64> {
        val.into_iter().map(|v| v.unwrap_or(f64::NAN)).collect()
    }
}
