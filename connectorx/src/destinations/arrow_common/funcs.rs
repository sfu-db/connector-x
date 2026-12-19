use super::arrow_assoc::ArrowAssoc;
use super::errors::Result as DestinationResult;
use super::typesystem::ArrowTypeSystem;
use super::Builder;
use crate::errors::Result;
use crate::typesystem::{DecimalParams, ParameterizedFunc, ParameterizedOn, Realize};
use anyhow::anyhow;
use arrow::array::{ArrayBuilder, ArrayRef, Decimal128Builder};
use arrow::datatypes::DataType as ArrowDataType;
use arrow::datatypes::Field;

/// Field of the column with type `dt`. A [`DecimalPS`](ArrowTypeSystem::DecimalPS) column
/// needs the precision and scale the source declared for it, `params`.
pub fn new_field(
    dt: ArrowTypeSystem,
    header: &str,
    params: Option<DecimalParams>,
) -> DestinationResult<Field> {
    match dt {
        ArrowTypeSystem::DecimalPS(nullable) => {
            let params = params.ok_or_else(|| {
                anyhow!("missing precision and scale for decimal column {header:?}")
            })?;
            Ok(Field::new(
                header,
                ArrowDataType::Decimal128(params.precision, params.scale),
                nullable,
            ))
        }
        _ => Ok(Realize::<FNewField>::realize(dt)?(header)),
    }
}

/// Builder for the `col`-th column with type `dt`. A [`DecimalPS`](ArrowTypeSystem::DecimalPS)
/// column builds `Decimal128(p, s)` arrays from the values scaled by `10^s`, so they are
/// appended as they are.
pub fn new_builder(
    dt: ArrowTypeSystem,
    nrows: usize,
    col: usize,
    decimal_params: &[Option<DecimalParams>],
) -> DestinationResult<Builder> {
    match dt {
        ArrowTypeSystem::DecimalPS(_) => {
            let params =
                decimal_params.get(col).copied().flatten().ok_or_else(|| {
                    anyhow!("missing precision and scale for decimal column {col}")
                })?;
            Ok(Box::new(
                Decimal128Builder::with_capacity(nrows)
                    .with_data_type(ArrowDataType::Decimal128(params.precision, params.scale)),
            ) as Builder)
        }
        _ => Ok(Realize::<FNewBuilder>::realize(dt)?(nrows)),
    }
}

pub struct FNewBuilder;

impl ParameterizedFunc for FNewBuilder {
    type Function = fn(nrows: usize) -> Builder;
}

impl<T> ParameterizedOn<T> for FNewBuilder
where
    T: ArrowAssoc,
{
    fn parameterize() -> Self::Function {
        fn imp<T>(nrows: usize) -> Builder
        where
            T: ArrowAssoc,
        {
            Box::new(T::builder(nrows)) as Builder
        }
        imp::<T>
    }
}

pub struct FFinishBuilder;

impl ParameterizedFunc for FFinishBuilder {
    type Function = fn(Builder) -> Result<ArrayRef>;
}

impl<T> ParameterizedOn<T> for FFinishBuilder
where
    T: ArrowAssoc,
{
    fn parameterize() -> Self::Function {
        fn imp<T>(mut builder: Builder) -> Result<ArrayRef>
        where
            T: ArrowAssoc,
        {
            let t = builder
                .downcast_mut::<T::Builder>()
                .ok_or_else(|| anyhow!("cannot cast arrow builder for finish"))?;
            let a = ArrayBuilder::finish(t);
            Ok(a)
        }
        imp::<T>
    }
}

pub struct FNewField;

impl ParameterizedFunc for FNewField {
    type Function = fn(header: &str) -> Field;
}

impl<T> ParameterizedOn<T> for FNewField
where
    T: ArrowAssoc,
{
    fn parameterize() -> Self::Function {
        fn imp<T>(header: &str) -> Field
        where
            T: ArrowAssoc,
        {
            T::field(header)
        }
        imp::<T>
    }
}
