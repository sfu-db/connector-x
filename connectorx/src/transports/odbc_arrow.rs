//! The arrow and arrowstream destinations have the same API but distinct types.
macro_rules! impl_odbc_arrow_transport {
    ($module:ident, $destination:ident, $transport:ident, $error:ident) => {
        mod $module {
            use crate::destinations::$destination::{
                typesystem::{NaiveDateTimeWrapperMicro, NaiveTimeWrapperMicro},
                ArrowDestination, ArrowDestinationError, ArrowTypeSystem,
            };
            use crate::sources::odbc::{OdbcSource, OdbcSourceError, OdbcTypeSystem};
            use crate::typesystem::TypeConversion;
            use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
            use thiserror::Error;

            /// Transport from the ODBC source to an Arrow destination.
            pub struct $transport;

            #[derive(Error, Debug)]
            /// Errors from the ODBC to Arrow transport.
            pub enum $error {
                #[error(transparent)]
                /// The ODBC source failed.
                Source(#[from] OdbcSourceError),

                #[error(transparent)]
                /// The Arrow destination failed.
                Destination(#[from] ArrowDestinationError),

                #[error(transparent)]
                /// Dispatch or type conversion failed.
                ConnectorX(#[from] crate::errors::ConnectorXError),
            }

            impl_transport!(
                name = $transport,
                error = $error,
                systems = OdbcTypeSystem => ArrowTypeSystem,
                route = OdbcSource => ArrowDestination,
                mappings = {
                    { BigInt[i64]                  => Int64[i64]            | conversion auto }
                    { UBigInt[u64]                 => UInt64[u64]           | conversion auto }
                    { Real[f32]                    => Float32[f32]          | conversion auto }
                    { Double[f64]                  => Float64[f64]          | conversion auto }
                    { Decimal[i128]                => DecimalPS[i128]       | conversion auto }
                    { Bit[bool]                    => Boolean[bool]         | conversion auto }
                    { Text[String]                 => LargeUtf8[String]     | conversion auto }
                    { Binary[Vec<u8>]              => LargeBinary[Vec<u8>]  | conversion auto }
                    { Date[NaiveDate]              => Date32[NaiveDate]     | conversion auto }
                    { Time[NaiveTime]              => Time64Micro[NaiveTimeWrapperMicro]       | conversion option }
                    { Timestamp[NaiveDateTime]     => Date64Micro[NaiveDateTimeWrapperMicro]   | conversion option }
                }
            );

            impl TypeConversion<NaiveTime, NaiveTimeWrapperMicro> for $transport {
                fn convert(val: NaiveTime) -> NaiveTimeWrapperMicro {
                    NaiveTimeWrapperMicro(val)
                }
            }

            impl TypeConversion<NaiveDateTime, NaiveDateTimeWrapperMicro> for $transport {
                fn convert(val: NaiveDateTime) -> NaiveDateTimeWrapperMicro {
                    NaiveDateTimeWrapperMicro(val)
                }
            }

        }

        pub use $module::{$error, $transport};
    };
}

impl_odbc_arrow_transport!(table, arrow, OdbcArrowTransport, OdbcArrowTransportError);
impl_odbc_arrow_transport!(
    stream,
    arrowstream,
    OdbcArrowStreamTransport,
    OdbcArrowStreamTransportError
);
