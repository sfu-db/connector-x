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
use crate::errors::{ConnectorXOutError, OutResult};
use crate::typesystem::{DecimalParams, Realize, TypeAssoc, TypeSystem};
use anyhow::anyhow;
use arrow::{datatypes::Schema, record_batch::RecordBatch};
use arrow_assoc::ArrowAssoc;
use fehler::{throw, throws};
use funcs::{new_builder, new_field, FFinishBuilder};
use itertools::Itertools;
use std::{
    any::Any,
    sync::{
        mpsc::{channel, Receiver, Sender},
        Arc,
    },
};

const DATETIME_OUT_OF_RANGE: &str = "out of range DateTime";

type Builder = Box<dyn Any + Send>;
type Builders = Vec<Builder>;

/// A finished batch, or the error that stopped a partition.
type Message = OutResult<RecordBatch>;

/// Destination that sends Arrow record batches over a channel as partitions produce them.
pub struct ArrowDestination {
    schema: Vec<ArrowTypeSystem>,
    names: Vec<String>,
    arrow_schema: Arc<Schema>,
    batch_size: usize,
    sender: Option<Sender<Message>>,
    /// `None` once an error has been received: the partition writers then fail
    /// on their next send instead of buffering batches nobody will read.
    receiver: Option<Receiver<Message>>,
    decimal_params: Vec<Option<DecimalParams>>,
}

impl Default for ArrowDestination {
    fn default() -> Self {
        let (tx, rx) = channel();
        ArrowDestination {
            schema: vec![],
            names: vec![],
            arrow_schema: Arc::new(Schema::empty()),
            batch_size: RECORD_BATCH_SIZE,
            sender: Some(tx),
            receiver: Some(rx),
            decimal_params: vec![],
        }
    }
}

impl ArrowDestination {
    /// Create an empty destination with the default batch size ([`RECORD_BATCH_SIZE`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty destination that sends batches of at most `batch_size` rows.
    pub fn new_with_batch_size(batch_size: usize) -> Self {
        let (tx, rx) = channel();
        ArrowDestination {
            schema: vec![],
            names: vec![],
            arrow_schema: Arc::new(Schema::empty()),
            batch_size,
            sender: Some(tx),
            receiver: Some(rx),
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
        let sender = self.sender.take().unwrap();
        for _ in 0..counts {
            partitions.push(ArrowPartitionWriter::new(
                self.schema.clone(),
                Arc::clone(&self.arrow_schema),
                self.batch_size,
                sender.clone(),
                self.decimal_params.clone(),
            )?);
        }
        partitions
        // self.sender should be freed
    }

    fn schema(&self) -> &[ArrowTypeSystem] {
        self.schema.as_slice()
    }
}

impl ArrowDestination {
    /// Consume the destination and collect every remaining record batch, returning the first error.
    #[throws(ConnectorXOutError)]
    pub fn arrow(self) -> Vec<RecordBatch> {
        if self.sender.is_some() {
            // should not happen since it is dropped after partition
            // but need to make sure here otherwise recv will be blocked forever
            std::mem::drop(self.sender);
        }
        let mut data = vec![];
        if let Some(receiver) = self.receiver {
            while let Ok(rb) = receiver.recv() {
                data.push(rb?);
            }
        }
        data
    }

    /// Blocks until the next record batch is available.
    ///
    /// Returns `None` once every partition writer is done, or `Some(Err(_))`
    /// as soon as a partition fails. After an error the channel is closed, so
    /// later calls return `None` and the other partitions stop at their next
    /// batch boundary.
    pub fn record_batch(&mut self) -> Option<Message> {
        let msg = self.receiver.as_ref()?.recv().ok()?;
        if msg.is_err() {
            self.receiver = None;
        }
        Some(msg)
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
    arrow_schema: Arc<Schema>,
    batch_size: usize,
    /// Rows the next builders reserve; see [`ARROW_INITIAL_CAPACITY`].
    capacity: usize,
    sender: Option<Sender<Message>>,
    decimal_params: Vec<Option<DecimalParams>>,
}

// unsafe impl Sync for ArrowPartitionWriter {}

impl ArrowPartitionWriter {
    #[throws(ArrowDestinationError)]
    fn new(
        schema: Vec<ArrowTypeSystem>,
        arrow_schema: Arc<Schema>,
        batch_size: usize,
        sender: Sender<Message>,
        decimal_params: Vec<Option<DecimalParams>>,
    ) -> Self {
        let mut pw = ArrowPartitionWriter {
            schema,
            builders: None,
            current_row: 0,
            current_col: 0,
            arrow_schema,
            batch_size,
            capacity: batch_size.min(ARROW_INITIAL_CAPACITY),
            sender: Some(sender),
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
        if let Some(sender) = &self.sender {
            // The consumer is gone (dropped, or already got an error from
            // another partition): stop instead of parsing the rest for nothing.
            sender
                .send(Ok(rb))
                .map_err(|_| anyhow!("record batch receiver dropped"))?;
        }

        self.current_row = 0;
        self.current_col = 0;
    }

    /// Reports `err` to the consumer and closes this partition's side of the
    /// stream. Rows buffered since the last flush are discarded.
    ///
    /// Call this while the source's query is still alive: some drivers drain
    /// the remaining result set when the query is dropped (MySQL does), and
    /// the consumer should not have to wait for that.
    pub fn send_error(&mut self, err: ConnectorXOutError) {
        self.builders = None;
        if let Some(sender) = self.sender.take() {
            // The consumer may already be gone; nothing else to do then.
            let _ = sender.send(Err(err));
        }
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
        // need to release the sender so receiver knows when the stream is exhasted
        std::mem::drop(self.sender.take());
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
