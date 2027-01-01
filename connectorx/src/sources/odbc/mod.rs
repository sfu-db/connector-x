//! Source implementation for databases with an ODBC driver.

mod connection;
mod convert;
mod errors;
mod rowset;
pub(crate) mod sql;
mod typesystem;
mod value;

pub use self::connection::odbc_conn_string;
#[cfg(feature = "dst_arrow")]
pub(crate) use self::connection::Limit as OdbcLimit;
pub use self::errors::OdbcSourceError;
pub use self::typesystem::OdbcTypeSystem;

use self::connection::{Connector, OdbcCursor, OpenConnection, Opened, Permit};
use self::rowset::{quietly, Quiet, RowSet};
use self::typesystem::Column;
use crate::{
    data_order::DataOrder,
    errors::ConnectorXError,
    sources::{PartitionParser, Produce, Source, SourcePartition},
    sql::CXQuery,
    typesystem::DecimalParams,
};
use anyhow::anyhow;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use fehler::{throw, throws};
use itertools::Itertools;
use odbc_api::{
    buffers::{AnySlice, BufferDesc},
    handles::{AsStatementRef, StatementRef},
    parameter::{Binary, Text, WideText},
    sys::{Date, Timestamp},
    Bit, BlockCursor, Cursor, Error, ResultSetMetadata, RowSetBuffer,
};
use std::{
    ops::{Index, Range},
    sync::Arc,
};
use url::Url;

/// Memory for the rows that one partition fetches at a time.
const MAX_FETCH_BYTES: usize = 64 * 1024 * 1024;

/// Source for any database with an ODBC driver.
pub struct OdbcSource {
    connector: Arc<Connector>,
    pre_execution_queries: Arc<[String]>,
    origin_query: Option<String>,
    queries: Vec<CXQuery<String>>,
    /// The cursor that supplied the schema also supplies the rows of the first partition, so that
    /// every query runs only once.
    first: Option<(Opened, Permit)>,
}

impl OdbcSource {
    #[cfg(feature = "dst_arrow")]
    pub(crate) fn stream_limit(&self) -> Option<Arc<OdbcLimit>> {
        self.connector.limit.clone()
    }

    /// Create a source from an `odbc://` URL or a driver-manager connection string.
    ///
    /// Use the URL option `max_connections` to limit concurrent partition connections.
    pub fn new(conn: &str) -> Result<Self, OdbcSourceError> {
        Ok(Self::from_connector(Connector::new(conn)?))
    }

    #[cfg(feature = "dst_arrow")]
    pub(crate) fn from_url(url: &Url) -> Result<Self, OdbcSourceError> {
        Ok(Self::from_connector(Connector::from_url(url)?))
    }

    fn from_connector(connector: Connector) -> Self {
        Self {
            connector: Arc::new(connector),
            pre_execution_queries: Arc::new([]),
            origin_query: None,
            queries: vec![],
            first: None,
        }
    }

    fn columns(&self) -> &[Column] {
        self.first.as_ref().map_or(&[], |(first, _)| &first.columns)
    }
}

impl Source for OdbcSource {
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::RowMajor];
    type Partition = OdbcSourcePartition;
    type TypeSystem = OdbcTypeSystem;
    type Error = OdbcSourceError;

    #[throws(OdbcSourceError)]
    fn set_data_order(&mut self, data_order: DataOrder) {
        if !matches!(data_order, DataOrder::RowMajor) {
            throw!(ConnectorXError::UnsupportedDataOrder(data_order));
        }
    }

    fn set_queries<Q: ToString>(&mut self, queries: &[CXQuery<Q>]) {
        self.first = None;
        self.queries = queries.iter().map(|q| q.map(Q::to_string)).collect();
    }

    fn set_origin_query(&mut self, query: Option<String>) {
        self.origin_query = query;
    }

    fn set_pre_execution_queries(&mut self, queries: Option<&[String]>) {
        self.first = None;
        self.pre_execution_queries = queries.unwrap_or_default().into();
    }

    #[throws(OdbcSourceError)]
    fn fetch_metadata(&mut self) {
        let query = self
            .queries
            .first()
            .ok_or_else(|| anyhow!("ODBC needs at least one query"))?;
        connection::validate_statements(
            self.queries.iter().map(CXQuery::as_str),
            &self.pre_execution_queries,
        )?;
        // An earlier cursor may hold the only connection that `max_connections` allows.
        self.first = None;
        let permit = self.connector.acquire()?;
        let opened = self
            .connector
            .open(query.as_str(), &self.pre_execution_queries)?;
        self.first = Some((opened, permit));
    }

    #[throws(OdbcSourceError)]
    fn result_rows(&mut self) -> Option<usize> {
        match &self.origin_query {
            Some(query) => Some(count(
                &self.connector,
                &CXQuery::naked(query),
                &self.pre_execution_queries,
            )?),
            None => None,
        }
    }

    fn names(&self) -> Vec<String> {
        self.columns().iter().map(|c| c.name.clone()).collect()
    }

    fn schema(&self) -> Vec<Self::TypeSystem> {
        self.columns().iter().map(|c| c.ty).collect()
    }

    fn decimal_params(&self) -> Vec<Option<DecimalParams>> {
        self.columns().iter().map(|c| c.decimal).collect()
    }

    #[throws(OdbcSourceError)]
    fn partition(self) -> Vec<Self::Partition> {
        let mut first = self.first;
        let (opened, _) = first
            .as_ref()
            .ok_or_else(|| anyhow!("fetch ODBC metadata before partitioning"))?;
        let types: Arc<[_]> = opened.columns.iter().map(Column::signature).collect();
        self.queries
            .into_iter()
            .map(|query| OdbcSourcePartition {
                connector: Arc::clone(&self.connector),
                pre_execution_queries: Arc::clone(&self.pre_execution_queries),
                query,
                types: Arc::clone(&types),
                opened: first.take(),
                nrows: 0,
            })
            .collect()
    }
}

#[throws(OdbcSourceError)]
fn count(connector: &Connector, query: &CXQuery<String>, pre_execution: &[String]) -> usize {
    let [rows] = connector.integers(sql::count_query(query)?.as_str(), pre_execution)?;
    rows.and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| anyhow!("ODBC count query returned no row count"))?
}

/// Smallest and largest value of `col`, or zeros if it has none.
#[throws(OdbcSourceError)]
pub(crate) fn partition_range(
    conn: &Url,
    query: &str,
    col: &str,
    pre_execution_queries: Option<&[String]>,
) -> (i64, i64) {
    let [min, max] = Connector::from_url(conn)?.integers(
        &sql::get_partition_range_query(query, col)?,
        pre_execution_queries.unwrap_or_default(),
    )?;
    (min.unwrap_or(0), max.unwrap_or(0))
}

/// One query of an [`OdbcSource`].
pub struct OdbcSourcePartition {
    connector: Arc<Connector>,
    pre_execution_queries: Arc<[String]>,
    query: CXQuery<String>,
    /// Column types of the first query, with the precision and scale of decimals.
    types: Arc<[(OdbcTypeSystem, Option<DecimalParams>)]>,
    opened: Option<(Opened, Permit)>,
    nrows: usize,
}

impl SourcePartition for OdbcSourcePartition {
    type TypeSystem = OdbcTypeSystem;
    type Parser<'a> = OdbcSourceParser;
    type Error = OdbcSourceError;

    #[throws(OdbcSourceError)]
    fn result_rows(&mut self) {
        self.nrows = count(&self.connector, &self.query, &self.pre_execution_queries)?;
    }

    #[throws(OdbcSourceError)]
    fn parser(&mut self) -> OdbcSourceParser {
        let (first, permit) = match self.opened.take() {
            Some((opened, permit)) => (Some(opened), permit),
            None => (None, self.connector.acquire()?),
        };
        // Keep the permit until every fallible setup step has reported its outcome.
        let (connection, rows, columns) = self.start(first).inspect_err(|e| permit.cancel(e))?;
        OdbcSourceParser {
            rows: Quiet::new(rows),
            _connection: connection,
            permit,
            cells: columns.iter().map(|c| Cells::new(c.ty)).collect(),
            columns,
            row: 0,
            col: 0,
            last_row: None,
            fetch_size: self.connector.fetch_size,
            lossy: self.connector.replace_invalid_text,
        }
    }

    fn nrows(&self) -> usize {
        self.nrows
    }

    fn ncols(&self) -> usize {
        self.types.len()
    }
}

impl OdbcSourcePartition {
    #[throws(OdbcSourceError)]
    fn start(&self, first: Option<Opened>) -> (OpenConnection, Rows, Vec<Column>) {
        // Variables are dropped in reverse order, and the cursor must go first.
        let Opened {
            connection,
            cursor,
            columns,
        } = match first {
            Some(opened) => opened,
            None => self
                .connector
                .open(self.query.as_str(), &self.pre_execution_queries)?,
        };
        // The destination has the types of the first query. Reading others into them could change
        // values, for example by cutting off a fraction.
        let types = columns.iter().map(Column::signature);
        if types.clone().ne(self.types.iter().copied()) {
            throw!(OdbcSourceError::SchemaMismatch {
                expected: self.types.iter().copied().map(type_name).join(", "),
                found: types.map(type_name).join(", "),
            });
        }
        let rows = Rows::new(cursor, &columns, self.connector.fetch_size)?;
        (connection, rows, columns)
    }
}

/// A column type for an error message.
fn type_name((ty, decimal): (OdbcTypeSystem, Option<DecimalParams>)) -> String {
    match decimal {
        Some(d) => format!("Decimal({}, {})", d.precision, d.scale),
        None => format!("{ty:?}"),
    }
}

/// How rows are read from the driver.
enum Rows {
    /// Many rows at a time, into buffers as large as the longest possible value.
    Block(BlockCursor<OdbcCursor, RowSet>),
    /// Value by value with `SQLGetData`, for columns without a useful maximum length.
    Single(OdbcCursor, ValueBuffers),
    /// Every row was read.
    Done,
}

#[derive(Default)]
struct ValueBuffers {
    narrow: Vec<u8>,
    wide: Vec<u16>,
}

/// Parser of an [`OdbcSourcePartition`].
pub struct OdbcSourceParser {
    rows: Quiet<Rows>,
    // Declared after `rows`, which share the connection, and before `permit`, which allows another.
    _connection: OpenConnection,
    permit: Permit,
    columns: Vec<Column>,
    cells: Vec<Cells>,
    row: usize,
    col: usize,
    /// Number of rows in the final fetch, once the driver has reported EOF.
    last_row: Option<usize>,
    fetch_size: usize,
    lossy: bool,
}

impl Rows {
    #[throws(OdbcSourceError)]
    fn new(cursor: Quiet<OdbcCursor>, columns: &[Column], fetch_size: usize) -> Self {
        // RowSet also binds one SQLUSMALLINT row status per row.
        let row_bytes = columns.iter().fold(std::mem::size_of::<u16>(), |sum, c| {
            sum.saturating_add(c.row_bytes())
        });
        if fetch_size == 1
            // Fetching rows in bulk does not pay off for fewer rows than this.
            || row_bytes > MAX_FETCH_BYTES / 64
            || columns.iter().any(|c| c.unbounded)
        {
            Rows::Single(cursor.into_inner(), ValueBuffers::default())
        } else {
            let capacity = fetch_size.min(MAX_FETCH_BYTES / row_bytes);
            let buffer = RowSet::new(capacity, columns.iter().map(|c| c.desc))?;
            Rows::Block(cursor.into_inner().bind_buffer(buffer)?)
        }
    }
}

impl Drop for OdbcSourceParser {
    fn drop(&mut self) {
        if self.last_row != Some(self.row) {
            self.permit
                .cancel("ODBC read stopped before the partition finished");
        }
        if let Rows::Block(cursor) = std::mem::replace(&mut *self.rows, Rows::Done) {
            // Dropping it would panic with the message of the driver if this fails.
            quietly(|| drop(cursor.unbind()));
        }
    }
}

impl PartitionParser<'_> for OdbcSourceParser {
    type TypeSystem = OdbcTypeSystem;
    type Error = OdbcSourceError;

    #[throws(OdbcSourceError)]
    fn fetch_next(&mut self) -> (usize, bool) {
        let (rows, last) = self
            .fetch()
            .and_then(|(rows, last)| {
                if last {
                    self.finish()?;
                }
                Ok((rows, last))
            })
            .inspect_err(|e| self.permit.cancel(e))?;
        self.last_row = last.then_some(rows);
        (rows, last)
    }
}

impl OdbcSourceParser {
    fn next_position(&mut self) -> (usize, usize) {
        let position = (self.row, self.col);
        self.col += 1;
        if self.col == self.columns.len() {
            self.col = 0;
            self.row += 1;
        }
        position
    }

    /// Check for results after the first, which would otherwise be lost, and for errors of
    /// statements that follow it.
    fn finish(&mut self) -> Result<(), OdbcSourceError> {
        let mut cursor = match std::mem::replace(&mut *self.rows, Rows::Done) {
            Rows::Block(cursor) => cursor.unbind()?.0,
            Rows::Single(cursor, _) => cursor,
            Rows::Done => return Ok(()),
        };
        loop {
            cursor = match cursor.more_results() {
                Ok(Some(cursor)) => cursor,
                Ok(None) => return Ok(()),
                // The driver does not support more than one result.
                Err(Error::Diagnostics { record, .. })
                    if matches!(&record.state.0, b"IM001" | b"HYC00") =>
                {
                    return Ok(())
                }
                Err(e) => return Err(e.into()),
            };
            // A row count has no columns.
            if cursor.num_result_cols()? != 0 {
                return Err(anyhow!("ODBC query returned more than one result set").into());
            }
        }
    }

    #[throws(OdbcSourceError)]
    fn fetch(&mut self) -> (usize, bool) {
        self.row = 0;
        self.col = 0;
        self.cells.iter_mut().for_each(Cells::clear);
        let lossy = self.lossy;

        match &mut *self.rows {
            Rows::Block(cursor) => match cursor.fetch()? {
                Some(batch) => {
                    // Drivers need not report this in another way.
                    if let Some(truncated) = batch.find_truncation() {
                        throw!(invalid_value(
                            &self.columns[truncated.buffer_index],
                            "the driver reported an invalid length or a value longer than declared. CAST it to a longer type or set fetch_size=1"
                        ));
                    }
                    if batch.has_failed_row() {
                        throw!(anyhow!(
                            "the ODBC driver reported a failed row or a warning. Set fetch_size=1 to check individual values"
                        ));
                    }
                    for (i, (column, cells)) in self.columns.iter().zip(&mut self.cells).enumerate()
                    {
                        cells
                            .extend(batch.column(i), column, lossy)
                            .map_err(|reason| invalid_value(column, reason))?;
                    }
                    (batch.num_rows(), false)
                }
                None => (0, true),
            },
            Rows::Single(cursor, scratch) => {
                let (mut n, mut bytes) = (0, 0usize);
                while n < self.fetch_size && bytes < MAX_FETCH_BYTES {
                    if cursor.next_row()?.is_none() {
                        return (n, true);
                    }
                    let mut row = cursor.as_stmt_ref();
                    for (i, (column, cells)) in self.columns.iter().zip(&mut self.cells).enumerate()
                    {
                        bytes = bytes.saturating_add(cells.push(
                            &mut row,
                            i as u16 + 1,
                            column,
                            lossy,
                            scratch,
                        )?);
                    }
                    n += 1;
                }
                (n, false)
            }
            Rows::Done => (0, true),
        }
    }
}

fn invalid_value(column: &Column, reason: &'static str) -> OdbcSourceError {
    OdbcSourceError::InvalidValue {
        column: column.name.clone(),
        ty: type_name(column.signature()),
        reason,
    }
}

/// Text or binary values of one column. They share a buffer that later fetches reuse, so that a value
/// does not need an allocation of its own.
#[derive(Default)]
struct Values<B> {
    data: B,
    ranges: Vec<Option<Range<usize>>>,
}

impl<B: Index<Range<usize>>> Values<B> {
    fn get(&self, row: usize) -> Option<&B::Output> {
        self.ranges[row].clone().map(|range| &self.data[range])
    }
}

impl Values<String> {
    fn push(&mut self, text: Option<&str>) {
        self.ranges.push(text.map(|text| {
            let start = self.data.len();
            self.data.push_str(text);
            start..self.data.len()
        }));
    }
}

impl Values<Vec<u8>> {
    fn push(&mut self, bytes: Option<&[u8]>) {
        self.ranges.push(bytes.map(|bytes| {
            let start = self.data.len();
            self.data.extend_from_slice(bytes);
            start..self.data.len()
        }));
    }
}

macro_rules! impl_odbc_types {
    (
        owned = { $($V:ident($T:ty)),+ $(,)? },
        borrowed = { $($R:ident($B:ty => $U:ty)),+ $(,)? } $(,)?
    ) => {
        impl_typesystem! {
            system = OdbcTypeSystem,
            mappings = { $({ $V => $T })+ $({ $R => &'r $U })+ }
        }

        /// Fetched values of one column.
        enum Cells {
            $($V(Vec<Option<$T>>),)+
            $($R(Values<$B>),)+
        }

        impl Cells {
            fn new(ty: OdbcTypeSystem) -> Self {
                match ty {
                    $(OdbcTypeSystem::$V(_) => Self::$V(Vec::new()),)+
                    $(OdbcTypeSystem::$R(_) => Self::$R(Values::default()),)+
                }
            }

            fn clear(&mut self) {
                match self {
                    $(Self::$V(values) => values.clear(),)+
                    $(Self::$R(values) => {
                        values.ranges.clear();
                        values.data.clear();
                        // Only a huge value needs this much.
                        if values.data.capacity() > MAX_FETCH_BYTES {
                            values.data = Default::default();
                        }
                    })+
                }
            }
        }

        $(
            impl<'r> Produce<'r, Option<$T>> for OdbcSourceParser {
                type Error = OdbcSourceError;

                #[throws(OdbcSourceError)]
                fn produce(&'r mut self) -> Option<$T> {
                    let (row, col) = self.next_position();
                    match &mut self.cells[col] {
                        Cells::$V(values) => values[row].take(),
                        _ => throw!(ConnectorXError::cannot_produce::<$T>(None)),
                    }
                }
            }

            impl<'r> Produce<'r, $T> for OdbcSourceParser {
                type Error = OdbcSourceError;

                #[throws(OdbcSourceError)]
                fn produce(&'r mut self) -> $T {
                    let value: Option<$T> = self.produce()?;
                    value.ok_or_else(|| anyhow!("unexpected NULL in ODBC column"))?
                }
            }
        )+

        $(
            impl<'r> Produce<'r, Option<&'r $U>> for OdbcSourceParser {
                type Error = OdbcSourceError;

                #[throws(OdbcSourceError)]
                fn produce(&'r mut self) -> Option<&'r $U> {
                    let (row, col) = self.next_position();
                    match &self.cells[col] {
                        Cells::$R(values) => values.get(row),
                        _ => throw!(ConnectorXError::cannot_produce::<&$U>(None)),
                    }
                }
            }

            impl<'r> Produce<'r, &'r $U> for OdbcSourceParser {
                type Error = OdbcSourceError;

                #[throws(OdbcSourceError)]
                fn produce(&'r mut self) -> &'r $U {
                    let value: Option<&'r $U> = self.produce()?;
                    value.ok_or_else(|| anyhow!("unexpected NULL in ODBC column"))?
                }
            }
        )+
    };
}

impl_odbc_types!(
    owned = {
        BigInt(i64),
        UBigInt(u64),
        Real(f32),
        Double(f64),
        Decimal(i128),
        Bit(bool),
        Date(NaiveDate),
        Time(NaiveTime),
        Timestamp(NaiveDateTime),
    },
    borrowed = {
        Text(String => str),
        Binary(Vec<u8> => [u8]),
    },
);

impl Cells {
    /// Append a value that the driver returned as text.
    fn push_text(
        &mut self,
        text: Option<&[u8]>,
        column: &Column,
        lossy: bool,
    ) -> Result<(), &'static str> {
        fn parse<T>(
            values: &mut Vec<Option<T>>,
            text: Option<&[u8]>,
            f: impl FnOnce(&[u8]) -> Option<T>,
        ) -> Result<(), &'static str> {
            values.push(match text {
                Some(text) => Some(f(text).ok_or("the value does not fit this type exactly")?),
                None => None,
            });
            Ok(())
        }
        match (self, column.decimal) {
            (Self::Text(values), _) => match text {
                Some(text) if lossy => values.push(Some(&String::from_utf8_lossy(text))),
                Some(text) => {
                    values.push(Some(std::str::from_utf8(text).map_err(|_| INVALID_TEXT)?))
                }
                None => values.push(None),
            },
            (Self::Decimal(values), Some(DecimalParams { precision, scale })) => {
                parse(values, text, |t| {
                    convert::parse_decimal(t, precision, scale)
                })?
            }
            (Self::Time(values), _) => parse(values, text, convert::parse_time)?,
            (Self::UBigInt(values), _) => parse(values, text, |t| {
                std::str::from_utf8(t).ok()?.trim().parse().ok()
            })?,
            _ => return Err("the driver returned text"),
        }
        Ok(())
    }

    fn push_wide(&mut self, text: Option<&[u16]>, lossy: bool) -> Result<(), &'static str> {
        let Self::Text(values) = self else {
            return Err("the driver returned text");
        };
        let Some(text) = text else {
            values.push(None);
            return Ok(());
        };
        let start = values.data.len();
        values.data.reserve(text.len());
        for c in char::decode_utf16(text.iter().copied()) {
            values.data.push(match c {
                Ok(c) => c,
                Err(_) if lossy => char::REPLACEMENT_CHARACTER,
                Err(_) => return Err(INVALID_TEXT),
            });
        }
        values.ranges.push(Some(start..values.data.len()));
        Ok(())
    }

    /// Append the fetched rows of a bound column.
    fn extend(
        &mut self,
        slice: AnySlice<'_>,
        column: &Column,
        lossy: bool,
    ) -> Result<(), &'static str> {
        match (&mut *self, slice) {
            (Self::BigInt(v), AnySlice::NullableI64(s)) => v.extend(s.map(|x| x.copied())),
            (Self::Real(v), AnySlice::NullableF32(s)) => v.extend(s.map(|x| x.copied())),
            (Self::Double(v), AnySlice::NullableF64(s)) => v.extend(s.map(|x| x.copied())),
            (Self::Bit(v), AnySlice::NullableBit(s)) => {
                for x in s {
                    v.push(bit(x.copied())?);
                }
            }
            (Self::Binary(v), AnySlice::Binary(s)) => {
                s.iter().for_each(|x| v.push(x));
            }
            (Self::Date(v), AnySlice::NullableDate(s)) => {
                for x in s {
                    v.push(
                        x.map(|x| convert::date(x).ok_or(INVALID_DATE))
                            .transpose()?,
                    );
                }
            }
            (Self::Timestamp(v), AnySlice::NullableTimestamp(s)) => {
                for x in s {
                    v.push(
                        x.map(|x| convert::timestamp(x).ok_or(INVALID_DATE))
                            .transpose()?,
                    );
                }
            }
            (_, AnySlice::Text(s)) => {
                for x in s.iter() {
                    self.push_text(x, column, lossy)?;
                }
            }
            (_, AnySlice::WText(s)) => {
                for x in s.iter() {
                    self.push_wide(x.map(|x| x.as_slice()), lossy)?;
                }
            }
            _ => return Err("unexpected buffer type"),
        }
        Ok(())
    }

    /// Read and append one value, and return its approximate size in bytes.
    #[throws(OdbcSourceError)]
    fn push(
        &mut self,
        row: &mut StatementRef<'_>,
        i: u16,
        column: &Column,
        lossy: bool,
        scratch: &mut ValueBuffers,
    ) -> usize {
        use value::read_fixed as get;
        let invalid = |reason| invalid_value(column, reason);
        match (&mut *self, column.desc) {
            (Self::BigInt(v), _) => v.push(get(row, i)?),
            (Self::Real(v), _) => v.push(get(row, i)?),
            (Self::Double(v), _) => v.push(get(row, i)?),
            (Self::Bit(v), _) => v.push(bit(get(row, i)?).map_err(invalid)?),
            (Self::Date(v), _) => v.push(
                get::<Date>(row, i)?
                    .map(|x| convert::date(&x).ok_or_else(|| invalid(INVALID_DATE)))
                    .transpose()?,
            ),
            (Self::Timestamp(v), _) => v.push(
                get::<Timestamp>(row, i)?
                    .map(|x| convert::timestamp(&x).ok_or_else(|| invalid(INVALID_DATE)))
                    .transpose()?,
            ),
            (Self::Binary(v), _) => {
                // Without another copy, as these values can be large.
                let start = v.data.len();
                let present = value::append::<Binary>(row, i, &mut v.data)?;
                let range = start..v.data.len();
                let size = range.len();
                v.ranges.push(present.then_some(range));
                return size;
            }
            (_, BufferDesc::WText { .. }) => {
                let text = &mut scratch.wide;
                let value = value::read::<WideText>(row, i, text)?.then_some(&text[..]);
                self.push_wide(value, lossy).map_err(invalid)?;
                return text.len() * 2;
            }
            _ => {
                let text = &mut scratch.narrow;
                let value = value::read::<Text>(row, i, text)?.then_some(&text[..]);
                self.push_text(value, column, lossy).map_err(invalid)?;
                return text.len();
            }
        }
        16
    }
}

// Bit::as_bool panics on any other value.
fn bit(value: Option<Bit>) -> Result<Option<bool>, &'static str> {
    match value {
        None => Ok(None),
        Some(Bit(0)) => Ok(Some(false)),
        Some(Bit(1)) => Ok(Some(true)),
        _ => Err("expected a BIT value of zero or one"),
    }
}

const INVALID_TEXT: &str =
    "the text is not valid Unicode. Set replace_invalid_text=true to replace invalid characters";
const INVALID_DATE: &str = "the value is not a valid date, or is more precise than microseconds";

#[cfg(test)]
mod tests {
    use super::*;
    use odbc_api::{buffers::AnyBuffer, DataType};

    #[test]
    fn invalid_driver_bits_are_errors() {
        let column = Column::new("flag".into(), DataType::Bit, || Ok(false), false).unwrap();
        let AnyBuffer::NullableBit(mut values) = AnyBuffer::from_desc(4, column.desc) else {
            panic!("expected a nullable BIT buffer")
        };
        for (i, value) in [None, Some(Bit(0)), Some(Bit(1)), Some(Bit(2))]
            .into_iter()
            .enumerate()
        {
            values.writer_n(4).set_cell(i, value);
        }
        let mut cells = Cells::new(column.ty);
        assert!(cells
            .extend(AnySlice::NullableBit(values.iter(4)), &column, false)
            .is_err());
        assert!(matches!(cells, Cells::Bit(bits) if bits == [None, Some(false), Some(true)]));
    }

    fn text_column(data_type: DataType) -> (Column, Cells) {
        let column = Column::new("c".into(), data_type, || Ok(false), false).unwrap();
        let cells = Cells::new(column.ty);
        (column, cells)
    }

    fn texts(cells: &Cells) -> Vec<Option<&str>> {
        let Cells::Text(values) = cells else {
            panic!("expected text")
        };
        (0..values.ranges.len()).map(|i| values.get(i)).collect()
    }

    #[test]
    fn batches_reuse_one_buffer_without_mixing_values() {
        let (column, mut cells) = text_column(DataType::Varchar { length: None });
        let long = "x".repeat(1000);
        for text in [Some(long.as_str()), None, Some(""), Some("é😀")] {
            let text = text.map(str::as_bytes);
            cells.push_text(text, &column, false).unwrap();
        }
        assert_eq!(texts(&cells), [Some(&*long), None, Some(""), Some("é😀")]);

        let buffer = |cells: &Cells| match cells {
            Cells::Text(values) => values.data.as_ptr(),
            _ => panic!("expected text"),
        };
        let before = buffer(&cells);
        cells.clear();
        cells.push_text(Some(b"ab"), &column, false).unwrap();
        cells.push_text(Some(b"c"), &column, false).unwrap();
        assert_eq!(texts(&cells), [Some("ab"), Some("c")]);
        assert_eq!(buffer(&cells), before);
    }

    #[test]
    fn invalid_text_is_an_error_or_replaced() {
        let (column, mut cells) = text_column(DataType::WVarchar { length: None });
        let wide = [0x61, 0xd83d, 0xde00, 0xd83d, 0x62];
        assert!(cells.push_wide(Some(&wide), false).is_err());
        assert!(cells.push_text(Some(b"a\xffb"), &column, false).is_err());

        cells.clear();
        cells.push_wide(Some(&wide), true).unwrap();
        cells.push_wide(None, true).unwrap();
        cells.push_text(Some(b"a\xffb"), &column, true).unwrap();
        cells.push_wide(Some(&wide[..3]), false).unwrap();
        assert_eq!(
            texts(&cells),
            [Some("a😀\u{fffd}b"), None, Some("a\u{fffd}b"), Some("a😀")]
        );
    }

    #[test]
    fn a_huge_value_does_not_keep_its_memory() {
        let mut cells = Cells::Binary(Values::default());
        let Cells::Binary(values) = &mut cells else {
            unreachable!()
        };
        values.data.reserve(MAX_FETCH_BYTES + 1);
        cells.clear();
        assert!(matches!(cells, Cells::Binary(v) if v.data.capacity() == 0));
    }
}
