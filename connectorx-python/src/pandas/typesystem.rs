// Unfortunately, due to the orphan rule, typesystem implementation should be in this crate.
use chrono::{DateTime, Utc};
use connectorx::impl_typesystem;

#[derive(Debug, Clone, Copy)]
pub struct DateTimeWrapperMicro(pub DateTime<Utc>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PandasTypeSystem {
    F64(bool),
    I64(bool),
    U64(bool),
    F64Array(bool),
    I64Array(bool),
    StrArray(bool),
    Bool(bool),
    BoolArray(bool),
    Char(bool),
    Str(bool),
    BoxStr(bool),
    String(bool),
    Bytes(bool),
    ByteSlice(bool),
    DateTime(bool),
    DateTimeMicro(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PandasBlockType {
    Boolean(bool), // bool indicates nullablity
    Int64(bool),
    UInt64(bool),
    Float64,
    BooleanArray,
    Int64Array,
    Float64Array,
    StrArray,
    String,
    DateTime,
    DateTimeMicro,
    Bytes,
}

pub enum PandasArrayType {
    NumpyArray,
    IntegerArray,
    BooleanArray,
    DatetimeArray,
    DatetimeArrayMicro,
    // An object block of Python `str` (or `None`). Python decides whether to keep it as is
    // or convert it to pandas' default string dtype (pandas >= 3).
    StringArray,
}

impl From<PandasBlockType> for PandasArrayType {
    fn from(ty: PandasBlockType) -> PandasArrayType {
        match ty {
            PandasBlockType::Boolean(true) => PandasArrayType::BooleanArray,
            PandasBlockType::Int64(true) => PandasArrayType::IntegerArray,
            PandasBlockType::UInt64(true) => PandasArrayType::IntegerArray,
            PandasBlockType::DateTime => PandasArrayType::DatetimeArray,
            PandasBlockType::DateTimeMicro => PandasArrayType::DatetimeArrayMicro,
            PandasBlockType::String => PandasArrayType::StringArray,
            _ => PandasArrayType::NumpyArray,
        }
    }
}

impl From<PandasTypeSystem> for PandasBlockType {
    fn from(ty: PandasTypeSystem) -> PandasBlockType {
        match ty {
            PandasTypeSystem::Bool(nullable) => PandasBlockType::Boolean(nullable),
            PandasTypeSystem::I64(nullable) => PandasBlockType::Int64(nullable),
            PandasTypeSystem::U64(nullable) => PandasBlockType::UInt64(nullable),
            PandasTypeSystem::F64(_) => PandasBlockType::Float64,
            PandasTypeSystem::BoolArray(_) => PandasBlockType::BooleanArray,
            PandasTypeSystem::F64Array(_) => PandasBlockType::Float64Array,
            PandasTypeSystem::I64Array(_) => PandasBlockType::Int64Array,
            PandasTypeSystem::StrArray(_) => PandasBlockType::StrArray,
            PandasTypeSystem::String(_)
            | PandasTypeSystem::BoxStr(_)
            | PandasTypeSystem::Str(_)
            | PandasTypeSystem::Char(_) => PandasBlockType::String,
            PandasTypeSystem::Bytes(_) | PandasTypeSystem::ByteSlice(_) => PandasBlockType::Bytes,
            PandasTypeSystem::DateTime(_) => PandasBlockType::DateTime,
            PandasTypeSystem::DateTimeMicro(_) => PandasBlockType::DateTimeMicro,
        }
    }
}

impl_typesystem! {
    system = PandasTypeSystem,
    mappings = {
        { F64 => f64 }
        { I64 => i64 }
        { U64 => u64 }
        { F64Array => Vec<Option<f64>> }
        { I64Array => Vec<Option<i64>> }
        { StrArray => Vec<Option<String>> }
        { Bool => bool }
        { BoolArray => Vec<Option<bool>> }
        { Char => char }
        { Str => &'r str }
        { BoxStr => Box<str> }
        { String => String }
        { Bytes => Vec<u8> }
        { ByteSlice => &'r [u8] }
        { DateTime => DateTime<Utc> }
        { DateTimeMicro => DateTimeWrapperMicro }
    }
}

pub trait PandasDType: Sized {
    // For initialize a pandas array when creating the pandas dataframe
    fn is_masked(&self) -> bool;
    fn array_name(&self) -> &'static str;
}

impl PandasDType for PandasBlockType {
    fn is_masked(&self) -> bool {
        matches!(
            *self,
            PandasBlockType::Boolean(true)
                | PandasBlockType::Int64(true)
                | PandasBlockType::UInt64(true)
        )
    }

    fn array_name(&self) -> &'static str {
        match *self {
            PandasBlockType::Boolean(true) => "BooleanArray",
            PandasBlockType::Int64(true) | PandasBlockType::UInt64(true) => "IntegerArray",
            PandasBlockType::DateTime | PandasBlockType::DateTimeMicro => "DatetimeArray",
            _ => "",
        }
    }
}
