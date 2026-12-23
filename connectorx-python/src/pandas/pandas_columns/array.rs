use super::{
    check_dtype, ExtractBlockFromBound, HasPandasColumn, PandasColumn, PandasColumnObject,
    GIL_MUTEX,
};
use crate::errors::ConnectorXPythonError;
use anyhow::anyhow;
use fehler::throws;
use ndarray::{ArrayViewMut2, Axis, Ix2};
use numpy::{Element, PyArray, PyArrayDescr, PyArrayMethods};
use pyo3::IntoPyObject;
use pyo3::{Bound, Py, PyAny, PyResult, Python};
use std::any::TypeId;
use std::marker::PhantomData;

#[derive(Clone)]
#[repr(transparent)]
pub struct PyList(Py<pyo3::types::PyList>);

// In order to put it into a numpy array
// SAFETY: `PyList` is `repr(transparent)` over `Py<_>`, i.e. one non-null
// `PyObject*`, which is what an `object` dtype array stores; `IS_COPY` is false
// and `clone_ref` only increfs. numpy does not check the Python type, so a slot
// may hold the `0` from `zeros` or `None` rather than a `list`.
unsafe impl Element for PyList {
    const IS_COPY: bool = false;
    fn get_dtype(py: Python<'_>) -> Bound<'_, PyArrayDescr> {
        PyArrayDescr::object(py)
    }

    fn clone_ref(&self, _py: Python<'_>) -> Self {
        Self(self.0.clone())
    }
}

pub struct ArrayBlock<'a, V> {
    data: ArrayViewMut2<'a, PyList>,
    buf_size_mb: usize,
    _value_type: PhantomData<V>,
}

impl<'a, V> ExtractBlockFromBound<'a> for ArrayBlock<'a, V> {
    fn extract_block<'b: 'a>(ob: &'b pyo3::Bound<'a, PyAny>) -> PyResult<Self> {
        check_dtype(ob, "object")?;
        let array = ob.cast::<PyArray<PyList, Ix2>>()?;
        // SAFETY: (A)/(B) in `pandas_columns`: the array was freshly allocated by
        // `allocate_py` and this is the only view of it.
        let data = unsafe { array.as_array_mut() };
        Ok(ArrayBlock::<V> {
            data,
            buf_size_mb: 16, // in MB
            _value_type: PhantomData,
        })
    }
}

impl<'a, V> ArrayBlock<'a, V> {
    #[throws(ConnectorXPythonError)]
    pub fn split(self) -> Vec<ArrayColumn<V>> {
        let mut ret = vec![];
        let mut view = self.data;

        let nrows = view.ncols();
        // Buffer about `buf_size_mb` of elements (8 bytes each for bool, i64 and f64,
        // as before; fewer for the larger `Option<String>`).
        let buf_size = self.buf_size_mb * (1 << 20) / std::mem::size_of::<V>().max(8);
        while view.nrows() > 0 {
            let (col, rest) = view.split_at(Axis(0), 1);
            view = rest;
            ret.push(ArrayColumn::<V> {
                data: col
                    .into_shape_with_order(nrows)?
                    .into_slice()
                    .ok_or_else(|| anyhow!("get None for splitted FloatArray data"))?
                    .as_mut_ptr(),
                lengths: vec![],
                row_idx: vec![],
                buffer: Vec::with_capacity(buf_size * 11 / 10), // allocate a little bit more memory to avoid Vec growth
                buf_size,
            })
        }
        ret
    }
}

pub struct ArrayColumn<V> {
    data: *mut PyList,
    buffer: Vec<V>,
    lengths: Vec<usize>, // usize::MAX if the string is None
    row_idx: Vec<usize>,
    buf_size: usize,
}

// SAFETY: `data` targets numpy-owned memory that is not tied to a thread;
// partitions write disjoint rows (B), the array outlives them (A), and new
// Python objects are only stored while attached and holding `GIL_MUTEX` (D).
// `buffer: Vec<V>` is also sent, yet `V: Send` is not required here; it holds
// only because `V` is always `bool`, `i64`, `f64` or `Option<String>` (unchecked).
unsafe impl<V> Send for ArrayColumn<V> {}
// SAFETY: no `&self` method dereferences `data` or reads `buffer`; writes need
// `&mut self`. Like `Send`, this does not require `V: Sync` (unchecked).
unsafe impl<V> Sync for ArrayColumn<V> {}

impl<V> PandasColumnObject for ArrayColumn<V>
where
    V: Send + for<'a> IntoPyObject<'a> + Clone,
{
    fn typecheck(&self, id: TypeId) -> bool {
        id == TypeId::of::<PyList>() || id == TypeId::of::<Option<PyList>>()
    }

    fn typename(&self) -> &'static str {
        std::any::type_name::<PyList>()
    }

    #[throws(ConnectorXPythonError)]
    fn finalize(&mut self) {
        self.flush()?;
    }
}

impl PandasColumn<Vec<bool>> for ArrayColumn<bool> {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Vec<bool>, row: usize) {
        self.lengths.push(val.len());
        self.buffer.extend_from_slice(&val[..]);
        self.row_idx.push(row);
        self.try_flush()?;
    }
}

impl PandasColumn<Option<Vec<bool>>> for ArrayColumn<bool> {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Option<Vec<bool>>, row: usize) {
        match val {
            Some(v) => {
                self.lengths.push(v.len());
                self.buffer.extend_from_slice(&v[..]);
                self.row_idx.push(row);
                self.try_flush()?;
            }
            None => {
                self.lengths.push(usize::MAX);
                self.row_idx.push(row);
            }
        }
    }
}
impl PandasColumn<Vec<f64>> for ArrayColumn<f64> {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Vec<f64>, row: usize) {
        self.lengths.push(val.len());
        self.buffer.extend_from_slice(&val[..]);
        self.row_idx.push(row);
        self.try_flush()?;
    }
}

impl PandasColumn<Option<Vec<f64>>> for ArrayColumn<f64> {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Option<Vec<f64>>, row: usize) {
        match val {
            Some(v) => {
                self.lengths.push(v.len());
                self.buffer.extend_from_slice(&v[..]);
                self.row_idx.push(row);
                self.try_flush()?;
            }
            None => {
                self.lengths.push(usize::MAX);
                self.row_idx.push(row);
            }
        }
    }
}

impl PandasColumn<Vec<i64>> for ArrayColumn<i64> {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Vec<i64>, row: usize) {
        self.lengths.push(val.len());
        self.buffer.extend_from_slice(&val[..]);
        self.row_idx.push(row);
        self.try_flush()?;
    }
}

impl PandasColumn<Option<Vec<i64>>> for ArrayColumn<i64> {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Option<Vec<i64>>, row: usize) {
        match val {
            Some(v) => {
                self.lengths.push(v.len());
                self.buffer.extend_from_slice(&v[..]);
                self.row_idx.push(row);
                self.try_flush()?;
            }
            None => {
                self.lengths.push(usize::MAX);
                self.row_idx.push(row);
            }
        }
    }
}

impl PandasColumn<Vec<Option<String>>> for ArrayColumn<Option<String>> {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Vec<Option<String>>, row: usize) {
        self.lengths.push(val.len());
        self.buffer.extend(val);
        self.row_idx.push(row);
        self.try_flush()?;
    }
}

impl PandasColumn<Option<Vec<Option<String>>>> for ArrayColumn<Option<String>> {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Option<Vec<Option<String>>>, row: usize) {
        match val {
            Some(v) => self.write(v, row)?,
            None => {
                self.lengths.push(usize::MAX);
                self.row_idx.push(row);
            }
        }
    }
}

impl HasPandasColumn for Vec<Option<String>> {
    type PandasColumn<'a> = ArrayColumn<Option<String>>;
}

impl HasPandasColumn for Option<Vec<Option<String>>> {
    type PandasColumn<'a> = ArrayColumn<Option<String>>;
}

impl HasPandasColumn for Vec<bool> {
    type PandasColumn<'a> = ArrayColumn<bool>;
}

impl HasPandasColumn for Option<Vec<bool>> {
    type PandasColumn<'a> = ArrayColumn<bool>;
}

impl HasPandasColumn for Vec<f64> {
    type PandasColumn<'a> = ArrayColumn<f64>;
}

impl HasPandasColumn for Option<Vec<f64>> {
    type PandasColumn<'a> = ArrayColumn<f64>;
}

impl HasPandasColumn for Vec<i64> {
    type PandasColumn<'a> = ArrayColumn<i64>;
}

impl HasPandasColumn for Option<Vec<i64>> {
    type PandasColumn<'a> = ArrayColumn<i64>;
}
impl<V> ArrayColumn<V>
where
    V: Send + for<'a> IntoPyObject<'a> + Clone,
{
    pub fn partition(self, counts: usize) -> Vec<ArrayColumn<V>> {
        let mut partitions = vec![];

        for _ in 0..counts {
            partitions.push(ArrayColumn {
                data: self.data,
                lengths: vec![],
                row_idx: vec![],
                buffer: Vec::with_capacity(self.buf_size),
                buf_size: self.buf_size,
            });
        }
        partitions
    }

    #[throws(ConnectorXPythonError)]
    pub fn flush(&mut self) {
        let nvecs = self.lengths.len();

        if nvecs > 0 {
            Python::attach(|py| -> Result<(), ConnectorXPythonError> {
                // allocation in python is not thread safe
                let _guard = GIL_MUTEX
                    .lock()
                    .map_err(|e| anyhow!("mutex poisoned {}", e))?;
                let mut values = self.buffer.drain(..);
                for (i, &len) in self.lengths.iter().enumerate() {
                    if len != usize::MAX {
                        // SAFETY: slot store per (A)-(D) in `pandas_columns`: `row_idx[i]`
                        // was reserved by this partition, bounds rely on (C), and
                        // the old value dropped is the `0` from `zeros`, while attached.
                        unsafe {
                            // allocate and write in the same time
                            let n = pyo3::types::PyList::new(py, values.by_ref().take(len))?
                                .unbind();
                            *self.data.add(self.row_idx[i]) = PyList(n);
                        };
                    } else {
                        // SAFETY: same slot store as above. `Py_None` is valid and
                        // `from_borrowed_ptr` increfs it; the cast to `list` is a lie that
                        // holds only because the slot is never used as a `list` in Rust.
                        unsafe {
                            let n = Bound::from_borrowed_ptr(py, pyo3::ffi::Py_None())
                                .cast_into_unchecked::<pyo3::types::PyList>()
                                .unbind();
                            *self.data.add(self.row_idx[i]) = PyList(n);
                        }
                    }
                }
                Ok(())
            })?;

            self.buffer.clear();
            self.lengths.clear();
            self.row_idx.clear();
        }
    }

    #[throws(ConnectorXPythonError)]
    pub fn try_flush(&mut self) {
        if self.buffer.len() >= self.buf_size {
            self.flush()?;
        }
    }
}
