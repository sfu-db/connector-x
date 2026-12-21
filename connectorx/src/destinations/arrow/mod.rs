//! Destination implementation for Arrow and Polars.

// Compile the shared sources here so each destination keeps its own types and errors.
#[allow(clippy::duplicate_mod)]
#[path = "../arrow_common/arrow_assoc.rs"]
mod arrow_assoc;
mod errors;
#[allow(clippy::duplicate_mod)]
#[path = "../arrow_common/funcs.rs"]
mod funcs;
/// Mapping between ConnectorX types and Arrow column types.
#[allow(clippy::duplicate_mod)]
#[path = "../arrow_common/typesystem.rs"]
pub mod typesystem;

pub use self::errors::{ArrowDestinationError, Result};
pub use self::typesystem::ArrowTypeSystem;
use super::{Consume, Destination, DestinationPartition};
use crate::constants::{ARROW_INITIAL_CAPACITY, RECORD_BATCH_SIZE};
use crate::data_order::DataOrder;
use crate::typesystem::{DecimalParams, Realize, TypeAssoc, TypeSystem};
use anyhow::anyhow;
use arrow::{datatypes::Schema, record_batch::RecordBatch};
use arrow_assoc::ArrowAssoc;
use fehler::{throw, throws};
use funcs::{new_builder, new_field, FFinishBuilder};
use itertools::Itertools;
use std::{
    any::Any,
    sync::{Arc, Mutex},
};

#[cfg(feature = "dst_polars")]
use {
    arrow::ffi::to_ffi,
    polars::prelude::{concat, Column, DataFrame, IntoLazy, PlSmallStr, Series, UnionArgs},
    polars_arrow::ffi::{import_array_from_c, import_field_from_c},
    std::mem::transmute,
};

const DATETIME_OUT_OF_RANGE: &str = "out of range DateTime!";

type Builder = Box<dyn Any + Send>;
type Builders = Vec<Builder>;

/// Destination that collects the result into Arrow record batches held in memory.
pub struct ArrowDestination {
    schema: Vec<ArrowTypeSystem>,
    names: Vec<String>,
    data: Arc<Mutex<Vec<RecordBatch>>>,
    arrow_schema: Arc<Schema>,
    batch_size: usize,
    decimal_params: Vec<Option<DecimalParams>>,
}

impl Default for ArrowDestination {
    fn default() -> Self {
        ArrowDestination {
            schema: vec![],
            names: vec![],
            data: Arc::new(Mutex::new(vec![])),
            arrow_schema: Arc::new(Schema::empty()),
            batch_size: RECORD_BATCH_SIZE,
            decimal_params: vec![],
        }
    }
}

impl ArrowDestination {
    /// Create an empty destination with the default batch size ([`RECORD_BATCH_SIZE`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty destination that writes batches of at most `batch_size` rows.
    pub fn new_with_batch_size(batch_size: usize) -> Self {
        ArrowDestination {
            schema: vec![],
            names: vec![],
            data: Arc::new(Mutex::new(vec![])),
            arrow_schema: Arc::new(Schema::empty()),
            batch_size,
            decimal_params: vec![],
        }
    }
}

impl Destination for ArrowDestination {
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::ColumnMajor, DataOrder::RowMajor];
    type TypeSystem = ArrowTypeSystem;
    type Partition<'a> = ArrowPartitionWriter;
    type Error = ArrowDestinationError;

    fn needs_count(&self) -> bool {
        false
    }

    fn exact_decimals(&self) -> bool {
        true
    }

    fn set_decimal_params(&mut self, params: Vec<Option<DecimalParams>>) {
        self.decimal_params = params;
    }

    #[throws(ArrowDestinationError)]
    fn allocate<S: AsRef<str>>(
        &mut self,
        _nrow: usize,
        names: &[S],
        schema: &[ArrowTypeSystem],
        data_order: DataOrder,
    ) {
        // todo: support colmajor
        if !matches!(data_order, DataOrder::RowMajor) {
            throw!(crate::errors::ConnectorXError::UnsupportedDataOrder(
                data_order
            ))
        }

        // parse the metadata
        self.schema = schema.to_vec();
        self.names = names.iter().map(|n| n.as_ref().to_string()).collect();
        let fields = self
            .schema
            .iter()
            .zip_eq(&self.names)
            .enumerate()
            .map(|(col, (&dt, h))| {
                new_field(
                    dt,
                    h.as_ref(),
                    self.decimal_params.get(col).copied().flatten(),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        self.arrow_schema = Arc::new(Schema::new(fields));
    }

    #[throws(ArrowDestinationError)]
    fn partition(&mut self, counts: usize) -> Vec<Self::Partition<'_>> {
        let mut partitions = vec![];
        for _ in 0..counts {
            partitions.push(ArrowPartitionWriter::new(
                self.schema.clone(),
                Arc::clone(&self.data),
                Arc::clone(&self.arrow_schema),
                self.batch_size,
                self.decimal_params.clone(),
            )?);
        }
        partitions
    }

    fn schema(&self) -> &[ArrowTypeSystem] {
        self.schema.as_slice()
    }
}

impl ArrowDestination {
    /// Consume the destination and return all record batches. Fails if a partition writer is still alive.
    #[throws(ArrowDestinationError)]
    pub fn arrow(self) -> Vec<RecordBatch> {
        let lock = Arc::try_unwrap(self.data).map_err(|_| anyhow!("Partitions are not freed"))?;
        lock.into_inner()
            .map_err(|e| anyhow!("mutex poisoned {}", e))?
    }

    /// Consume the destination and convert all record batches into a Polars `DataFrame`.
    #[cfg(feature = "dst_polars")]
    #[throws(ArrowDestinationError)]
    pub fn polars(self) -> DataFrame {
        // Convert to arrow first
        let rbs = self.arrow()?;

        // Ready LazyFrame vector for the chunks
        let mut lf_vec = vec![];

        for chunk in rbs.into_iter() {
            // Column vector
            let mut columns = Vec::with_capacity(chunk.num_columns());

            // Arrow stores data by columns, therefore need to be Zero-copied by column
            for (i, col) in chunk.columns().iter().enumerate() {
                // Convert to ArrayData (arrow-rs)
                let array = col.to_data();

                // Convert to ffi with arrow-rs
                let (out_array, out_schema) = to_ffi(&array).unwrap();

                // Import field from ffi with polars
                let field = unsafe {
                    import_field_from_c(transmute::<
                        &arrow::ffi::FFI_ArrowSchema,
                        &polars_arrow::ffi::ArrowSchema,
                    >(&out_schema))
                }?;

                // Import data from ffi with polars
                let data = unsafe {
                    import_array_from_c(
                        transmute::<arrow::ffi::FFI_ArrowArray, polars_arrow::ffi::ArrowArray>(
                            out_array,
                        ),
                        field.dtype().clone(),
                    )
                }?;

                // Create Polars series from arrow column
                columns.push(Column::from(Series::from_arrow(
                    PlSmallStr::from(chunk.schema().field(i).name()),
                    data,
                )?));
            }

            // Create DataFrame from the columns
            lf_vec.push(DataFrame::new(chunk.num_rows(), columns)?.lazy());
        }

        // Concat the chunks
        let union_args = UnionArgs::default();
        concat(lf_vec, union_args)?.collect()?
    }

    /// Pop one record batch, or `None` when no batch is left.
    #[throws(ArrowDestinationError)]
    pub fn record_batch(&mut self) -> Option<RecordBatch> {
        let mut guard = self
            .data
            .lock()
            .map_err(|e| anyhow!("mutex poisoned {}", e))?;
        (*guard).pop()
    }

    /// Return an empty record batch with the result schema.
    pub fn empty_batch(&self) -> RecordBatch {
        RecordBatch::new_empty(self.arrow_schema.clone())
    }

    /// Arrow schema of the result.
    pub fn arrow_schema(&self) -> Arc<Schema> {
        self.arrow_schema.clone()
    }

    /// Column names of the result.
    pub fn names(&self) -> &[String] {
        self.names.as_slice()
    }
}

/// Writer for one partition of an [`ArrowDestination`].
pub struct ArrowPartitionWriter {
    schema: Vec<ArrowTypeSystem>,
    builders: Option<Builders>,
    current_row: usize,
    current_col: usize,
    data: Arc<Mutex<Vec<RecordBatch>>>,
    arrow_schema: Arc<Schema>,
    batch_size: usize,
    /// Rows the next builders reserve; see [`ARROW_INITIAL_CAPACITY`].
    capacity: usize,
    decimal_params: Vec<Option<DecimalParams>>,
}

// unsafe impl Sync for ArrowPartitionWriter {}

impl ArrowPartitionWriter {
    #[throws(ArrowDestinationError)]
    fn new(
        schema: Vec<ArrowTypeSystem>,
        data: Arc<Mutex<Vec<RecordBatch>>>,
        arrow_schema: Arc<Schema>,
        batch_size: usize,
        decimal_params: Vec<Option<DecimalParams>>,
    ) -> Self {
        let mut pw = ArrowPartitionWriter {
            schema,
            builders: None,
            current_row: 0,
            current_col: 0,
            data,
            arrow_schema,
            batch_size,
            capacity: batch_size.min(ARROW_INITIAL_CAPACITY),
            decimal_params,
        };
        pw.allocate()?;
        pw
    }

    #[throws(ArrowDestinationError)]
    fn allocate(&mut self) {
        let builders = self
            .schema
            .iter()
            .enumerate()
            .map(|(col, &dt)| new_builder(dt, self.capacity, col, &self.decimal_params))
            .collect::<Result<Vec<_>>>()?;
        self.builders.replace(builders);
    }

    #[throws(ArrowDestinationError)]
    fn flush(&mut self) {
        let builders = self
            .builders
            .take()
            .unwrap_or_else(|| panic!("arrow builder is none when flush!"));
        let columns = builders
            .into_iter()
            .zip(self.schema.iter())
            .map(|(builder, &dt)| Realize::<FFinishBuilder>::realize(dt)?(builder))
            .collect::<std::result::Result<Vec<_>, crate::errors::ConnectorXError>>()?;
        let rb = RecordBatch::try_new(Arc::clone(&self.arrow_schema), columns)?;
        {
            let mut guard = self
                .data
                .lock()
                .map_err(|e| anyhow!("mutex poisoned {}", e))?;
            let inner_data = &mut *guard;
            inner_data.push(rb);
        }

        self.current_row = 0;
        self.current_col = 0;
    }
}

impl<'a> DestinationPartition<'a> for ArrowPartitionWriter {
    type TypeSystem = ArrowTypeSystem;
    type Error = ArrowDestinationError;

    #[throws(ArrowDestinationError)]
    fn finalize(&mut self) {
        if self.builders.is_some() {
            self.flush()?;
        }
    }

    #[throws(ArrowDestinationError)]
    fn aquire_row(&mut self, _n: usize) -> usize {
        self.current_row
    }

    fn ncols(&self) -> usize {
        self.schema.len()
    }
}

impl<'a, T> Consume<T> for ArrowPartitionWriter
where
    T: TypeAssoc<<Self as DestinationPartition<'a>>::TypeSystem> + ArrowAssoc + 'static,
{
    type Error = ArrowDestinationError;

    #[throws(ArrowDestinationError)]
    fn consume(&mut self, value: T) {
        let col = self.current_col;
        self.current_col = (self.current_col + 1) % self.ncols();
        self.schema[col].check::<T>()?;

        loop {
            match &mut self.builders {
                Some(builders) => {
                    <T as ArrowAssoc>::append(
                        builders[col]
                            .downcast_mut::<T::Builder>()
                            .ok_or_else(|| anyhow!("cannot cast arrow builder for append"))?,
                        value,
                    )?;
                    break;
                }
                None => self.allocate()?, // allocate if builders are not initialized
            }
        }

        // flush if exceed batch_size
        if self.current_col == 0 {
            self.current_row += 1;
            if self.current_row >= self.batch_size {
                self.flush()?;
                // A full batch: more rows are likely, so reserve a whole batch from now on.
                self.capacity = self.batch_size;
                self.allocate()?;
            }
        }
    }
}

// The arrow and arrowstream versions of this module share one API, so they
// share their tests: both include the same file.
#[cfg(test)]
#[allow(clippy::duplicate_mod)]
#[path = "../destination_tests.rs"]
mod tests;
