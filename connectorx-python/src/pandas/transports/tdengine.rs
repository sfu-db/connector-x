use crate::errors::ConnectorXPythonError;
use crate::pandas::destination::PandasDestination;
use crate::pandas::typesystem::PandasTypeSystem;
use chrono::{DateTime, Utc};
use connectorx::{
    impl_transport,
    sources::tdengine::{TDengineSource, TDengineTypeSystem},
    typesystem::TypeConversion,
};
use rust_decimal::prelude::*;

#[allow(dead_code)]
pub struct TDenginePandasTransport<'py>(&'py ());

impl_transport!(
    name = TDenginePandasTransport<'tp>,
    error = ConnectorXPythonError,
    systems = TDengineTypeSystem => PandasTypeSystem,
    route = TDengineSource => PandasDestination<'tp>,
    mappings = {
        { Timestamp[DateTime<Utc>]   => DateTime[DateTime<Utc>]   | conversion auto }
        { Bool[bool]                 => Bool[bool]                | conversion auto }
        { TinyInt[i8]                => I64[i64]                  | conversion auto }
        { SmallInt[i16]              => I64[i64]                  | conversion auto }
        { Int[i32]                   => I64[i64]                  | conversion auto }
        { BigInt[i64]                => I64[i64]                  | conversion auto }
        { UTinyInt[u8]               => I64[i64]                  | conversion auto }
        { USmallInt[u16]             => I64[i64]                  | conversion auto }
        { UInt[u32]                  => I64[i64]                  | conversion auto }
        { UBigInt[u64]               => U64[u64]                  | conversion auto }
        { Float[f32]                 => F64[f64]                  | conversion auto }
        { Double[f64]                => F64[f64]                  | conversion auto }
        { Decimal[Decimal]           => F64[f64]                  | conversion option }
        { VarChar[String]            => String[String]            | conversion auto }
        { NChar[String]              => String[String]            | conversion none }
        { Json[String]               => String[String]            | conversion none }
        { Other[String]              => String[String]            | conversion none }
        { VarBinary[Vec<u8>]         => Bytes[Vec<u8>]            | conversion auto }
        { Geometry[Vec<u8>]          => Bytes[Vec<u8>]            | conversion none }
    }
);

impl<'py> TypeConversion<Decimal, f64> for TDenginePandasTransport<'py> {
    fn convert(val: Decimal) -> f64 {
        val.to_f64()
            .unwrap_or_else(|| panic!("cannot convert decimal {:?} to float64", val))
    }
}
