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
use crate::errors::ConnectorXOutError;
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
        mpsc::{channel, sync_channel, Receiver, SendError, Sender, SyncSender},
        Arc,
    },
};

type Builder = Box<dyn Any + Send>;
type Builders = Vec<Builder>;

/// A finished batch, or the error that stopped a partition.
type Message<E> = std::result::Result<RecordBatch, E>;

/// The sending side of the batch channel: unbounded, or bounded so that partition writers
/// wait while the consumer is behind (#854).
enum BatchSender<E> {
    Unbounded(Sender<Message<E>>),
    Bounded(SyncSender<Message<E>>),
}

// Not derived: that would require `E: Clone`.
impl<E> Clone for BatchSender<E> {
    fn clone(&self) -> Self {
        match self {
            BatchSender::Unbounded(s) => BatchSender::Unbounded(s.clone()),
            BatchSender::Bounded(s) => BatchSender::Bounded(s.clone()),
        }
    }
}

impl<E> BatchSender<E> {
    /// Send `msg`, waiting for room if the channel is bounded and full. Fails once the
    /// receiver is gone, also while waiting.
    fn send(&self, msg: Message<E>) -> std::result::Result<(), SendError<Message<E>>> {
        match self {
            BatchSender::Unbounded(s) => s.send(msg),
            BatchSender::Bounded(s) => s.send(msg),
        }
    }
}

/// [`GenericArrowDestination`] with [`ConnectorXOutError`] as the error a partition reports.
pub type ArrowDestination = GenericArrowDestination<ConnectorXOutError>;

/// [`GenericArrowPartitionWriter`] with [`ConnectorXOutError`] as the error a partition reports.
pub type ArrowPartitionWriter = GenericArrowPartitionWriter<ConnectorXOutError>;

/// Destination that sends Arrow record batches over a channel as partitions produce them.
///
/// `E` is the error a failed partition sends through that channel. [`ArrowDestination`] uses
/// [`ConnectorXOutError`], which has a variant for every enabled source; another `E` keeps the
/// stream independent of them.
pub struct GenericArrowDestination<E> {
    schema: Vec<ArrowTypeSystem>,
    names: Vec<String>,
    arrow_schema: Arc<Schema>,
    batch_size: usize,
    sender: Option<BatchSender<E>>,
    /// `None` once an error has been received: the partition writers then fail
    /// on their next send instead of buffering batches nobody will read.
    receiver: Option<Receiver<Message<E>>>,
    decimal_params: Vec<Option<DecimalParams>>,
}

impl<E> Default for GenericArrowDestination<E> {
    fn default() -> Self {
        let (tx, rx) = channel();
        GenericArrowDestination {
            schema: vec![],
            names: vec![],
            arrow_schema: Arc::new(Schema::empty()),
            batch_size: RECORD_BATCH_SIZE,
            sender: Some(BatchSender::Unbounded(tx)),
            receiver: Some(rx),
            decimal_params: vec![],
        }
    }
}

impl<E> GenericArrowDestination<E> {
    /// Create an empty destination with the default batch size ([`RECORD_BATCH_SIZE`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty destination that sends batches of at most `batch_size` rows.
    pub fn new_with_batch_size(batch_size: usize) -> Self {
        let (tx, rx) = channel();
        GenericArrowDestination {
            schema: vec![],
            names: vec![],
            arrow_schema: Arc::new(Schema::empty()),
            batch_size,
            sender: Some(BatchSender::Unbounded(tx)),
            receiver: Some(rx),
            decimal_params: vec![],
        }
    }

    /// Hold at most `n` finished batches (at least one) that the consumer hasn't taken yet:
    /// a partition writer with a full batch then waits until the consumer catches up, so
    /// memory stays bounded however slow the consumer is (#854).
    ///
    /// Only for a consumer that reads while the partitions are written, as
    /// [`ArrowBatchIter`](crate::arrow_batch_iter::ArrowBatchIter) does, which bounds the
    /// channel by default. A caller that writes every partition before reading, e.g.
    /// `Dispatcher::run` followed by [`ArrowDestination::arrow`], must keep the default
    /// unbounded channel, or the writers wait forever. Call this before the destination
    /// is partitioned; afterwards it has no effect.
    pub fn with_max_buffered_batches(mut self, n: usize) -> Self {
        self.set_max_buffered_batches(n);
        self
    }

    fn set_max_buffered_batches(&mut self, n: usize) {
        if self.sender.is_none() {
            return; // already partitioned: the writers hold the old sender
        }
        let (tx, rx) = sync_channel(n.max(1));
        self.sender = Some(BatchSender::Bounded(tx));
        self.receiver = Some(rx);
    }

    /// Bound the channel to `n` batches unless a bound was already chosen.
    pub(crate) fn bound_by_default(&mut self, n: usize) {
        if matches!(self.sender, Some(BatchSender::Unbounded(_))) {
            self.set_max_buffered_batches(n);
        }
    }
}

impl<E: Send + 'static> Destination for GenericArrowDestination<E> {
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::ColumnMajor, DataOrder::RowMajor];
    type TypeSystem = ArrowTypeSystem;
    type Partition<'a> = GenericArrowPartitionWriter<E>;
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
            partitions.push(GenericArrowPartitionWriter::new(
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

impl<E> GenericArrowDestination<E> {
    /// Consume the destination and collect every remaining record batch, returning the first error.
    #[throws(E)]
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
    pub fn record_batch(&mut self) -> Option<Message<E>> {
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

/// Writer for one partition of a [`GenericArrowDestination`].
pub struct GenericArrowPartitionWriter<E> {
    schema: Vec<ArrowTypeSystem>,
    builders: Option<Builders>,
    current_row: usize,
    current_col: usize,
    arrow_schema: Arc<Schema>,
    batch_size: usize,
    /// Rows the next builders reserve; see [`ARROW_INITIAL_CAPACITY`].
    capacity: usize,
    sender: Option<BatchSender<E>>,
    decimal_params: Vec<Option<DecimalParams>>,
}

// unsafe impl Sync for ArrowPartitionWriter {}

impl<E> GenericArrowPartitionWriter<E> {
    #[throws(ArrowDestinationError)]
    fn new(
        schema: Vec<ArrowTypeSystem>,
        arrow_schema: Arc<Schema>,
        batch_size: usize,
        sender: BatchSender<E>,
        decimal_params: Vec<Option<DecimalParams>>,
    ) -> Self {
        let mut pw = GenericArrowPartitionWriter {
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
    pub fn send_error(&mut self, err: E) {
        self.builders = None;
        if let Some(sender) = self.sender.take() {
            // The consumer may already be gone; nothing else to do then.
            let _ = sender.send(Err(err));
        }
    }
}

impl<'a, E: Send> DestinationPartition<'a> for GenericArrowPartitionWriter<E> {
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

impl<'a, T, E> Consume<T> for GenericArrowPartitionWriter<E>
where
    E: Send,
    T: TypeAssoc<<Self as DestinationPartition<'a>>::TypeSystem> + ArrowAssoc,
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

/// The bounded batch channel (#854): a writer waits for the consumer instead of piling up
/// finished batches.
#[cfg(test)]
mod backpressure_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// A one-column destination with one batch per row, partitioned once; a thread writes
    /// `rows` rows and counts the rows it got through. Returns the destination, the counter
    /// and the writer's handle, whose result is the writer's first error.
    fn start_writer(
        dst: ArrowDestination,
        rows: usize,
    ) -> (
        ArrowDestination,
        Arc<AtomicUsize>,
        std::thread::JoinHandle<Result<()>>,
    ) {
        let mut dst = dst;
        dst.allocate(
            0,
            &["a"],
            &[ArrowTypeSystem::Int64(false)],
            DataOrder::RowMajor,
        )
        .unwrap();
        let mut w = dst.partition(1).unwrap().pop().unwrap();
        let written = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&written);
        let handle = std::thread::spawn(move || {
            for i in 0..rows {
                w.consume(i as i64)?;
                counter.fetch_add(1, Ordering::SeqCst);
            }
            w.finalize()
        });
        (dst, written, handle)
    }

    #[test]
    fn a_bounded_channel_holds_back_the_writer() {
        let dst = ArrowDestination::new_with_batch_size(1).with_max_buffered_batches(2);
        let (dst, written, handle) = start_writer(dst, 50);
        std::thread::sleep(Duration::from_millis(300));
        // Two batches wait in the channel and the writer is stuck sending the third.
        assert_eq!(written.load(Ordering::SeqCst), 2);

        let batches = dst.arrow().unwrap();
        handle.join().unwrap().unwrap();
        assert_eq!(batches.iter().map(RecordBatch::num_rows).sum::<usize>(), 50);
    }

    #[test]
    fn the_default_channel_is_unbounded() {
        // Writing everything before reading (Dispatcher::run, then arrow()) keeps working.
        let (dst, written, handle) = start_writer(ArrowDestination::new_with_batch_size(1), 50);
        handle.join().unwrap().unwrap();
        assert_eq!(written.load(Ordering::SeqCst), 50);
        let rows: usize = dst.arrow().unwrap().iter().map(RecordBatch::num_rows).sum();
        assert_eq!(rows, 50);
    }

    #[test]
    fn dropping_the_consumer_releases_a_waiting_writer() {
        let dst = ArrowDestination::new_with_batch_size(1).with_max_buffered_batches(1);
        let (dst, written, handle) = start_writer(dst, 50);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(written.load(Ordering::SeqCst), 1);
        drop(dst);

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(handle.join().unwrap()).unwrap());
        let result = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the writer is still waiting after the consumer was dropped");
        let err = result.unwrap_err();
        assert!(err.to_string().contains("receiver dropped"), "{err}");
    }

    #[test]
    fn a_bound_can_only_be_set_before_partitioning() {
        let mut dst = ArrowDestination::new_with_batch_size(1);
        dst.allocate(
            0,
            &["a"],
            &[ArrowTypeSystem::Int64(false)],
            DataOrder::RowMajor,
        )
        .unwrap();
        let mut parts = dst.partition(1).unwrap();
        // The writers already hold the unbounded sender: no effect, and no panic.
        let dst = dst.with_max_buffered_batches(1);
        for i in 0..5 {
            parts[0].consume(i as i64).unwrap();
        }
        parts[0].finalize().unwrap();
        drop(parts);
        let rows: usize = dst.arrow().unwrap().iter().map(RecordBatch::num_rows).sum();
        assert_eq!(rows, 5);
    }
}
