//! Transport from TDengine Source to the streaming Arrow Destination.

use crate::{
    destinations::arrowstream::{
        typesystem::ArrowTypeSystem, ArrowDestination, ArrowDestinationError,
    },
    sources::tdengine::{TDengineSource, TDengineSourceError, TDengineTypeSystem},
    typesystem::TypeConversion,
};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use thiserror::Error;

/// Errors raised while moving data from the TDengine source to the streaming Arrow destination.
#[derive(Error, Debug)]
pub enum TDengineArrowTransportError {
    /// Error from the TDengine source.
    #[error(transparent)]
    Source(#[from] TDengineSourceError),

    /// Error from the streaming Arrow destination.
    #[error(transparent)]
    Destination(#[from] ArrowDestinationError),

    /// Generic ConnectorX error.
    #[error(transparent)]
    ConnectorX(#[from] crate::errors::ConnectorXError),
}

/// Convert TDengine data types to Arrow data types.
pub struct TDengineArrowTransport;

impl_transport!(
    name = TDengineArrowTransport,
    error = TDengineArrowTransportError,
    systems = TDengineTypeSystem => ArrowTypeSystem,
    route = TDengineSource => ArrowDestination,
    mappings = {
        { Timestamp[DateTime<Utc>]   => DateTimeTz[DateTime<Utc>]   | conversion auto }
        { Bool[bool]                 => Boolean[bool]               | conversion auto }
        { TinyInt[i8]                => Int8[i8]                    | conversion auto }
        { SmallInt[i16]              => Int16[i16]                  | conversion auto }
        { Int[i32]                   => Int32[i32]                  | conversion auto }
        { BigInt[i64]                => Int64[i64]                  | conversion auto }
        { UTinyInt[u8]               => UInt8[u8]                   | conversion auto }
        { USmallInt[u16]             => UInt16[u16]                 | conversion auto }
        { UInt[u32]                  => UInt32[u32]                 | conversion auto }
        { UBigInt[u64]               => UInt64[u64]                 | conversion auto }
        { Float[f32]                 => Float32[f32]                | conversion auto }
        { Double[f64]                => Float64[f64]                | conversion auto }
        { Decimal[Decimal]           => Decimal[Decimal]            | conversion auto }
        { VarChar[String]            => LargeUtf8[String]           | conversion auto }
        { NChar[String]              => LargeUtf8[String]           | conversion none }
        { Json[String]               => LargeUtf8[String]           | conversion none }
        { Other[String]              => LargeUtf8[String]           | conversion none }
        { VarBinary[Vec<u8>]         => LargeBinary[Vec<u8>]        | conversion auto }
        { Geometry[Vec<u8>]          => LargeBinary[Vec<u8>]        | conversion none }
    }
);
