use crate::destinations::arrowstream::{GenericArrowDestination, GenericArrowPartitionWriter};
use crate::errors::OutResult;
use crate::prelude::*;
use arrow::record_batch::RecordBatch;
use itertools::Itertools;
use log::debug;
use rayon::prelude::*;
use std::marker::PhantomData;

/// Set how many threads read partitions in parallel, for reads started afterwards.
///
/// ConnectorX reads on its own rayon pool rather than rayon's global one (see
/// [`crate::thread_pool`]), so this sets that pool's size. It no longer panics when called twice.
pub fn set_global_num_thread(num: usize) {
    crate::thread_pool::set_num_threads(num);
}

/// [`GenericArrowBatchIter`] with [`ConnectorXOutError`] as the error.
pub type ArrowBatchIter<S, TP> = GenericArrowBatchIter<S, TP, ConnectorXOutError>;

/// The iterator that returns arrow in `RecordBatch`
///
/// `E` is the error it yields when a partition fails. It needs `From<TP::Error>`, and must be the
/// error type of the transport's [`GenericArrowDestination`].
pub struct GenericArrowBatchIter<S, TP, E>
where
    S: Source,
    TP: Transport<
        TSS = S::TypeSystem,
        TSD = ArrowStreamTypeSystem,
        S = S,
        D = GenericArrowDestination<E>,
    >,
    E: Send + 'static,
    <S as Source>::Partition: 'static,
    <S as Source>::TypeSystem: 'static,
    <TP as Transport>::Error: 'static,
{
    dst: GenericArrowDestination<E>,
    dst_parts: Option<Vec<GenericArrowPartitionWriter<E>>>,
    src_parts: Option<Vec<S::Partition>>,
    dorder: DataOrder,
    src_schema: Vec<S::TypeSystem>,
    dst_schema: Vec<ArrowStreamTypeSystem>,
    handle: Option<std::thread::JoinHandle<()>>,
    _phantom: PhantomData<TP>,
}

impl<S, TP, E> GenericArrowBatchIter<S, TP, E>
where
    E: Send + 'static,
    S: Source,
    TP: Transport<
        TSS = S::TypeSystem,
        TSD = ArrowStreamTypeSystem,
        S = S,
        D = GenericArrowDestination<E>,
    >,
{
    /// Prepare the dispatcher for `queries` and return an iterator that has not started fetching yet.
    ///
    /// Unless `dst` was given a bound with
    /// [`with_max_buffered_batches`](GenericArrowDestination::with_max_buffered_batches), at most
    /// one finished batch per query waits for the consumer; the partitions pause until it
    /// catches up.
    pub fn new(
        src: S,
        mut dst: GenericArrowDestination<E>,
        origin_query: Option<String>,
        queries: &[CXQuery<String>],
    ) -> Result<Self, TP::Error> {
        // The consumer reads while the partitions are written, so the batch channel can be
        // bounded: one finished batch per partition waiting, plus the one each partition is
        // building. A slow consumer then holds back the partitions instead of letting
        // finished batches pile up in memory (#854). A bound set on `dst` beforehand wins.
        dst.bound_by_default(queries.len());
        let dispatcher = Dispatcher::<_, _, TP>::new(src, &mut dst, queries, origin_query);
        let (dorder, src_parts, dst_parts, src_schema, dst_schema) = dispatcher.prepare()?;

        Ok(Self {
            dst,
            dst_parts: Some(dst_parts),
            src_parts: Some(src_parts),
            dorder,
            src_schema,
            dst_schema,
            handle: None,
            _phantom: PhantomData,
        })
    }

    /// Return an empty record batch carrying the result schema, together with the column names.
    pub fn get_schema(&self) -> (RecordBatch, &[String]) {
        (self.dst.empty_batch(), self.dst.names())
    }

    /// Start fetching and writing the partitions in the background. Call this once, before
    /// the first [`next`](Iterator::next).
    pub fn prepare(&mut self)
    where
        E: From<TP::Error>,
    {
        let src_schema = self.src_schema.clone();
        let dst_schema = self.dst_schema.clone();
        let src_partitions = self.src_parts.take().unwrap();
        let dst_partitions = self.dst_parts.take().unwrap();
        let dorder = self.dorder;

        self.handle = Some(std::thread::spawn(move || {
            let schemas: Vec<_> = src_schema
                .iter()
                .zip_eq(&dst_schema)
                .map(|(&src_ty, &dst_ty)| (src_ty, dst_ty))
                .collect();

            debug!("Start writing");
            // parse and write
            //
            // Each partition reports its own error through the record batch
            // channel (see `ArrowPartitionWriter::send_error`), so the consumer
            // learns about it without joining this thread. `Err(())` only tells
            // rayon to stop scheduling the remaining partitions.
            let _ = crate::thread_pool::install(|| {
                dst_partitions
                    .into_par_iter()
                    .zip_eq(src_partitions)
                    .enumerate()
                    .try_for_each(|(i, (mut dst, mut src))| -> Result<(), ()> {
                        let mut parser = match src.parser() {
                            Ok(parser) => parser,
                            Err(e) => {
                                dst.send_error(TP::Error::from(e).into());
                                return Err(());
                            }
                        };

                        let result = (|| -> Result<(), TP::Error> {
                            match dorder {
                                DataOrder::RowMajor => loop {
                                    let (n, is_last) = parser.fetch_next()?;
                                    dst.aquire_row(n)?;
                                    for _ in 0..n {
                                        #[allow(clippy::needless_range_loop)]
                                        for col in 0..dst.ncols() {
                                            {
                                                let (s1, s2) = schemas[col];
                                                TP::process(s1, s2, &mut parser, &mut dst)?;
                                            }
                                        }
                                    }
                                    if is_last {
                                        break;
                                    }
                                },
                                DataOrder::ColumnMajor => loop {
                                    let (n, is_last) = parser.fetch_next()?;
                                    dst.aquire_row(n)?;
                                    #[allow(clippy::needless_range_loop)]
                                    for col in 0..dst.ncols() {
                                        for _ in 0..n {
                                            {
                                                let (s1, s2) = schemas[col];
                                                TP::process(s1, s2, &mut parser, &mut dst)?;
                                            }
                                        }
                                    }
                                    if is_last {
                                        break;
                                    }
                                },
                            }

                            debug!("Finalize partition {}", i);
                            dst.finalize()?;
                            debug!("Partition {} finished", i);
                            Ok(())
                        })();

                        match result {
                            Ok(()) => Ok(()),
                            Err(e) => {
                                debug!("Partition {} failed: {:?}", i, e);
                                // `parser` is still alive here on purpose; see
                                // `ArrowPartitionWriter::send_error`.
                                dst.send_error(e.into());
                                Err(())
                            }
                        }
                    })
            });

            debug!("Writing finished");
        }));
    }
}

impl<S, TP, E> Iterator for GenericArrowBatchIter<S, TP, E>
where
    S: Source,
    TP: Transport<
        TSS = S::TypeSystem,
        TSD = ArrowStreamTypeSystem,
        S = S,
        D = GenericArrowDestination<E>,
    >,
    E: From<TP::Error> + Send + 'static,
{
    type Item = Result<RecordBatch, E>;

    /// Yields the next batch, or the first error raised by a partition.
    ///
    /// The error is returned as soon as the failing partition reports it,
    /// without waiting for the producer to shut down. Calling `next` again
    /// after an error joins the producer and returns `None`. That call blocks
    /// until the other partitions have stopped at their next batch boundary
    /// and every source has been torn down, which for MySQL includes draining
    /// the rest of the result set.
    ///
    /// NOTE: not thread safe
    fn next(&mut self) -> Option<Self::Item> {
        match self.dst.record_batch() {
            Some(msg) => Some(msg),
            None => {
                // On stream end we must join the producer;
                // a detached handle would swallow producer panics
                if let Some(handle) = self.handle.take() {
                    if let Err(payload) = handle.join() {
                        std::panic::resume_unwind(payload);
                    }
                }
                None
            }
        }
    }
}

/// Object-safe interface over [`ArrowBatchIter`] for streaming Arrow record batches.
pub trait RecordBatchIterator: Send {
    /// Return an empty record batch carrying the result schema, together with the column names.
    fn get_schema(&self) -> (RecordBatch, &[String]);
    /// Start fetching and writing the partitions in the background.
    fn prepare(&mut self);
    /// See [`ArrowBatchIter::next`] for the error semantics.
    fn next_batch(&mut self) -> Option<OutResult<RecordBatch>>;
}

impl<S, TP> RecordBatchIterator for ArrowBatchIter<S, TP>
where
    S: Source,
    TP: Transport<
            TSS = S::TypeSystem,
            TSD = ArrowStreamTypeSystem,
            S = S,
            D = ArrowStreamDestination,
        > + std::marker::Send,
    ConnectorXOutError: From<TP::Error>,
{
    fn get_schema(&self) -> (RecordBatch, &[String]) {
        // The inherent method, not this one.
        Self::get_schema(self)
    }

    fn prepare(&mut self) {
        // The inherent method, not this one.
        Self::prepare(self);
    }

    fn next_batch(&mut self) -> Option<OutResult<RecordBatch>> {
        self.next()
    }
}

#[cfg(all(test, feature = "src_dummy"))]
mod tests {
    use super::*;
    use crate::sources::dummy::{DummySource, DummyTypeSystem};
    use arrow::array::AsArray;
    use arrow::datatypes::Int64Type;

    // ArrowBatchIter needs `ConnectorXOutError: From<TP::Error>`; the library's
    // dummy stream transport has its own error type, so define one here.
    struct DummyStreamTransport;

    impl_transport!(
        name = DummyStreamTransport,
        error = ConnectorXOutError,
        systems = DummyTypeSystem => ArrowStreamTypeSystem,
        route = DummySource => ArrowStreamDestination,
        mappings = {
            { I64[i64]       => Int64[i64]        | conversion auto }
            { String[String] => LargeUtf8[String] | conversion auto }
        }
    );

    fn iter(
        nrows: &[usize],
        batch_size: usize,
    ) -> ArrowBatchIter<DummySource, DummyStreamTransport> {
        let schema = [DummyTypeSystem::I64(false), DummyTypeSystem::String(true)];
        let queries: Vec<CXQuery<String>> = nrows
            .iter()
            .map(|n| CXQuery::naked(format!("{n},2")))
            .collect();
        ArrowBatchIter::new(
            DummySource::new(&["id", "name"], &schema),
            ArrowStreamDestination::new_with_batch_size(batch_size),
            None,
            &queries,
        )
        .unwrap()
    }

    #[test]
    fn schema_is_known_before_any_batch() {
        let it = iter(&[3], 2);
        let (empty, names) = it.get_schema();
        assert_eq!(names, &["id".to_string(), "name".to_string()]);
        assert_eq!(empty.num_rows(), 0);
        assert_eq!(empty.num_columns(), 2);
    }

    #[test]
    fn streams_all_rows_in_batches_through_the_trait() {
        let mut it: Box<dyn RecordBatchIterator> = Box::new(iter(&[5, 3], 2));
        it.prepare();
        let mut sizes = vec![];
        let mut ids = vec![];
        while let Some(batch) = it.next_batch() {
            let batch = batch.unwrap();
            sizes.push(batch.num_rows());
            ids.extend_from_slice(batch.column(0).as_primitive::<Int64Type>().values());
        }
        // Returns None again once exhausted (the producer is already joined).
        assert!(it.next_batch().is_none());

        sizes.sort();
        assert_eq!(sizes, vec![1, 1, 2, 2, 2]);
        ids.sort();
        assert_eq!(ids, vec![0, 0, 1, 1, 2, 2, 3, 4]);
    }

    /// With the default bound, a consumer slower than the partitions still gets every row,
    /// with several partitions waiting on the same channel (#854).
    #[test]
    fn a_slow_consumer_gets_every_row() {
        let mut it = iter(&[40, 25, 33], 2);
        it.prepare();
        let mut ids = vec![];
        for batch in it.by_ref() {
            std::thread::sleep(std::time::Duration::from_millis(2));
            ids.extend_from_slice(
                batch
                    .unwrap()
                    .column(0)
                    .as_primitive::<Int64Type>()
                    .values(),
            );
        }
        assert_eq!(ids.len(), 40 + 25 + 33);
    }

    /// The iterator bounds the channel unless the destination already has a bound.
    #[test]
    fn the_iterator_bounds_the_channel_by_default() {
        let schema = [DummyTypeSystem::I64(false), DummyTypeSystem::String(true)];
        let queries = vec![CXQuery::naked("200,2")];
        let dst = ArrowStreamDestination::new_with_batch_size(1);
        let mut it = ArrowBatchIter::<_, DummyStreamTransport>::new(
            DummySource::new(&["id", "name"], &schema),
            dst,
            None,
            &queries,
        )
        .unwrap();
        it.prepare();
        // Take one batch and stop reading: the single partition can be at most one batch
        // ahead plus the one it is sending, so it can't have finished all 200 rows.
        let first = it.next().unwrap().unwrap();
        assert_eq!(first.num_rows(), 1);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!it.handle.as_ref().unwrap().is_finished());
        // Reading on drains the rest.
        let rest: usize = it.by_ref().map(|b| b.unwrap().num_rows()).sum();
        assert_eq!(rest, 199);
    }

    #[test]
    fn iterator_impl_yields_the_same_rows() {
        let mut it = iter(&[4], 10);
        it.prepare();
        let total: usize = it.by_ref().map(|b| b.unwrap().num_rows()).sum();
        assert_eq!(total, 4);
    }
}
