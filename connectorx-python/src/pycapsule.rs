//! Arrow results exported through the [Arrow PyCapsule Interface].
//!
//! [`ArrowStream`] implements `__arrow_c_stream__` and `__arrow_c_schema__`, so any
//! library that accepts those protocols (pyarrow, polars, duckdb, nanoarrow, arro3, ...)
//! can read the result directly, without pyarrow being installed.
//!
//! [Arrow PyCapsule Interface]: https://arrow.apache.org/docs/format/CDataInterface/PyCapsuleInterface.html

use crate::errors::ConnectorXPythonError;
use arrow::array::RecordBatchReader;
use arrow::compute::{can_cast_types, cast};
use arrow::datatypes::{Schema, SchemaRef};
use arrow::error::ArrowError;
use arrow::ffi::FFI_ArrowSchema;
use arrow::ffi_stream::FFI_ArrowArrayStream;
use arrow::record_batch::RecordBatch;
use connectorx::source_options::SourceOptions;
use connectorx::source_router::SourceConn;
use connectorx::{prelude::*, sql::CXQuery};
use fehler::throws;
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyCapsule;
use std::ffi::CStr;
use std::sync::{Arc, Mutex};

const ARROW_ARRAY_STREAM: &CStr = c"arrow_array_stream";
const ARROW_SCHEMA: &CStr = c"arrow_schema";

type BoxedReader = Box<dyn RecordBatchReader + Send>;

/// A query result that hands its Arrow record batches to a consumer through the
/// Arrow PyCapsule stream interface.
///
/// The stream can be consumed once: a second `__arrow_c_stream__` call raises.
/// `__arrow_c_schema__` keeps working after the stream has been consumed.
#[pyclass(module = "connectorx", name = "ArrowStream", frozen)]
pub struct ArrowStream {
    schema: SchemaRef,
    // `frozen` pyclasses are shared between threads, so the one-shot reader sits
    // behind a mutex: whoever takes it first gets the stream.
    reader: Mutex<Option<BoxedReader>>,
}

impl ArrowStream {
    pub fn new(reader: BoxedReader) -> Self {
        Self {
            schema: reader.schema(),
            reader: Mutex::new(Some(reader)),
        }
    }

    /// A stream over record batches that are already in memory.
    pub fn from_batches(schema: SchemaRef, batches: Vec<RecordBatch>) -> Self {
        Self::new(Box::new(arrow::record_batch::RecordBatchIterator::new(
            batches.into_iter().map(Ok),
            schema,
        )))
    }

    /// Take the reader out, leaving the stream consumed.
    fn take_reader(&self) -> PyResult<BoxedReader> {
        self.reader
            .lock()
            .map_err(|e| PyValueError::new_err(format!("ArrowStream lock poisoned: {e}")))?
            .take()
            .ok_or_else(|| {
                PyValueError::new_err(
                    "this ArrowStream has already been consumed; \
                     an Arrow C stream can only be read once, run the query again to read it again",
                )
            })
    }
}

#[pymethods]
impl ArrowStream {
    /// Export the result as an `ArrowArrayStream` PyCapsule (named `"arrow_array_stream"`).
    ///
    /// `requested_schema` is honoured on a best-effort basis, as the interface allows:
    /// when it has as many fields as the result and every column can be cast to the
    /// requested type, the batches are cast to it; otherwise the result is returned
    /// in its own schema and the consumer decides what to do.
    #[pyo3(signature = (requested_schema=None))]
    fn __arrow_c_stream__<'py>(
        &self,
        py: Python<'py>,
        requested_schema: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyCapsule>> {
        let requested = match requested_schema {
            Some(obj) if !obj.is_none() => Some(import_schema(obj)?),
            _ => None,
        };
        let mut reader = self.take_reader()?;
        if let Some(target) = requested.filter(|t| castable(&self.schema, t)) {
            reader = Box::new(CastReader {
                inner: reader,
                target: Arc::new(target),
            });
        }
        PyCapsule::new_with_value(py, FFI_ArrowArrayStream::new(reader), ARROW_ARRAY_STREAM)
    }

    /// Export the result schema as an `ArrowSchema` PyCapsule (named `"arrow_schema"`).
    fn __arrow_c_schema__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyCapsule>> {
        let ffi_schema = FFI_ArrowSchema::try_from(self.schema.as_ref())
            .map_err(|e| PyValueError::new_err(format!("cannot export Arrow schema: {e}")))?;
        PyCapsule::new_with_value(py, ffi_schema, ARROW_SCHEMA)
    }

    /// Whether the stream has already been handed to a consumer.
    #[getter]
    fn consumed(&self) -> bool {
        self.reader.lock().map(|r| r.is_none()).unwrap_or(true)
    }

    /// Names of the result columns.
    #[getter]
    fn column_names(&self) -> Vec<String> {
        self.schema
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect()
    }

    fn __repr__(&self) -> String {
        format!(
            "ArrowStream(columns={:?}, consumed={})",
            self.column_names(),
            if self.consumed() { "True" } else { "False" }
        )
    }
}

/// Read the schema out of a consumer's `requested_schema` capsule without taking
/// ownership of it: the capsule keeps its `release` callback.
fn import_schema(obj: &Bound<'_, PyAny>) -> PyResult<Schema> {
    let capsule = obj.cast::<PyCapsule>().map_err(|_| {
        PyTypeError::new_err("requested_schema must be a PyCapsule named 'arrow_schema'")
    })?;
    let ptr = capsule.pointer_checked(Some(ARROW_SCHEMA))?;
    // SAFETY: the capsule is named "arrow_schema", so by the PyCapsule interface its
    // pointer is a valid `ArrowSchema` that stays alive as long as the capsule, which
    // `obj` keeps alive for the duration of this borrow. We only read it.
    let ffi_schema = unsafe { ptr.cast::<FFI_ArrowSchema>().as_ref() };
    Schema::try_from(ffi_schema)
        .map_err(|e| PyValueError::new_err(format!("invalid requested_schema: {e}")))
}

/// Whether every batch of `from` can be cast to `to`: same number of fields, every
/// type castable, and no column that may hold nulls asked to become non-nullable.
fn castable(from: &Schema, to: &Schema) -> bool {
    from.fields().len() == to.fields().len()
        && from.fields().iter().zip(to.fields()).all(|(f, t)| {
            can_cast_types(f.data_type(), t.data_type()) && (t.is_nullable() || !f.is_nullable())
        })
}

/// A reader that casts every batch of `inner` to the `target` schema.
struct CastReader {
    inner: BoxedReader,
    target: SchemaRef,
}

impl Iterator for CastReader {
    type Item = Result<RecordBatch, ArrowError>;

    fn next(&mut self) -> Option<Self::Item> {
        let batch = match self.inner.next()? {
            Ok(batch) => batch,
            Err(e) => return Some(Err(e)),
        };
        let columns = batch
            .columns()
            .iter()
            .zip(self.target.fields())
            .map(|(col, field)| cast(col, field.data_type()))
            .collect::<Result<Vec<_>, _>>();
        Some(columns.and_then(|cols| RecordBatch::try_new(self.target.clone(), cols)))
    }
}

impl RecordBatchReader for CastReader {
    fn schema(&self) -> SchemaRef {
        self.target.clone()
    }
}

/// Adapts connectorx's streaming [`RecordBatchIterator`] to arrow's [`RecordBatchReader`].
struct CxBatchReader {
    inner: Box<dyn RecordBatchIterator>,
    schema: SchemaRef,
}

impl Iterator for CxBatchReader {
    type Item = Result<RecordBatch, ArrowError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner
            .next_batch()
            .map(|r| r.map_err(|e| ArrowError::ExternalError(Box::new(e))))
    }
}

impl RecordBatchReader for CxBatchReader {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }
}

/// Run the queries to completion (in parallel over the partitions) and wrap the
/// batches in an [`ArrowStream`].
#[throws(ConnectorXPythonError)]
pub fn write_arrow_stream<'py>(
    py: Python<'py>,
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    pre_execution_queries: Option<&[String]>,
    options: &SourceOptions,
) -> Bound<'py, ArrowStream> {
    let stream = py.detach(|| -> Result<ArrowStream, ConnectorXPythonError> {
        let destination = get_arrow_with_options(
            source_conn,
            origin_query,
            queries,
            pre_execution_queries,
            options,
        )?;
        let schema = destination.arrow_schema();
        Ok(ArrowStream::from_batches(schema, destination.arrow()?))
    })?;
    Bound::new(py, stream)?
}

/// Start the queries and return an [`ArrowStream`] that yields batches of at most
/// `batch_size` rows as the consumer pulls them.
#[throws(ConnectorXPythonError)]
pub fn get_arrow_stream<'py>(
    py: Python<'py>,
    source_conn: &SourceConn,
    origin_query: Option<String>,
    queries: &[CXQuery<String>],
    pre_execution_queries: Option<&[String]>,
    batch_size: usize,
    options: &SourceOptions,
) -> Bound<'py, ArrowStream> {
    let stream = py.detach(|| -> Result<ArrowStream, ConnectorXPythonError> {
        let mut inner = new_record_batch_iter_with_options(
            source_conn,
            origin_query,
            queries,
            batch_size,
            pre_execution_queries,
            options,
        )?;
        inner.prepare();
        let schema = inner.get_schema().0.schema();
        Ok(ArrowStream::new(Box::new(CxBatchReader { inner, schema })))
    })?;
    Bound::new(py, stream)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::{Array, Int32Array, Int64Array, StringArray};
    use arrow::datatypes::{DataType, Field};
    use arrow::ffi_stream::RecordBatchStreamReader;

    fn sample() -> (SchemaRef, Vec<RecordBatch>) {
        let schema = Arc::new(Schema::new(vec![
            Field::new("a", DataType::Int32, false),
            Field::new("b", DataType::Utf8, true),
        ]));
        let batch = |a: Vec<i32>, b: Vec<Option<&str>>| {
            RecordBatch::try_new(
                schema.clone(),
                vec![
                    Arc::new(Int32Array::from(a)),
                    Arc::new(StringArray::from(b)),
                ],
            )
            .unwrap()
        };
        let batches = vec![
            batch(vec![1, 2], vec![Some("x"), None]),
            batch(vec![3], vec![Some("z")]),
        ];
        (schema, batches)
    }

    #[test]
    fn ffi_stream_roundtrip() {
        let (schema, batches) = sample();
        let stream = ArrowStream::from_batches(schema.clone(), batches.clone());
        let mut ffi = FFI_ArrowArrayStream::new(stream.take_reader().unwrap());
        // SAFETY: `ffi` is a valid stream we just created; the reader takes it over.
        let reader = unsafe { RecordBatchStreamReader::from_raw(&mut ffi) }.unwrap();
        assert_eq!(reader.schema(), schema);
        let got: Vec<RecordBatch> = reader.collect::<Result<_, _>>().unwrap();
        assert_eq!(got, batches);
        assert!(stream.take_reader().is_err(), "stream must be one-shot");
    }

    #[test]
    fn cast_to_requested_schema() {
        let (schema, batches) = sample();
        let target = Schema::new(vec![
            Field::new("a", DataType::Int64, false),
            Field::new("b", DataType::LargeUtf8, true),
        ]);
        assert!(castable(&schema, &target));
        let mut reader = CastReader {
            inner: Box::new(arrow::record_batch::RecordBatchIterator::new(
                batches.into_iter().map(Ok),
                schema.clone(),
            )),
            target: Arc::new(target),
        };
        let first = reader.next().unwrap().unwrap();
        let a = first
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        assert_eq!(a.values().to_vec(), vec![1, 2]);
        assert_eq!(first.column(1).data_type(), &DataType::LargeUtf8);
        assert_eq!(first.column(1).null_count(), 1);
    }

    #[test]
    fn not_castable() {
        let (schema, _) = sample();
        // wrong number of fields
        let fewer = Schema::new(vec![Field::new("a", DataType::Int32, false)]);
        assert!(!castable(&schema, &fewer));
        // nullable column asked to be non-nullable
        let non_null = Schema::new(vec![
            Field::new("a", DataType::Int32, false),
            Field::new("b", DataType::Utf8, false),
        ]);
        assert!(!castable(&schema, &non_null));
    }
}
