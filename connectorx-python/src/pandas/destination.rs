use super::{
    pandas_columns::{
        ArrayBlock, BooleanBlock, BytesBlock, DateTimeBlock, ExtractBlockFromBound, Float64Block,
        HasPandasColumn, Int64Block, PandasColumn, PandasColumnObject, PyBytes, StringBlock,
        UInt64Block,
    },
    pystring::PyString,
    typesystem::{PandasArrayType, PandasBlockType, PandasTypeSystem},
};
use crate::errors::{ConnectorXPythonError, Result};
use anyhow::anyhow;
use connectorx::prelude::*;
use fehler::{throw, throws};
use itertools::Itertools;
use numpy::{PyArray1, PyArray2};
use pyo3::{
    prelude::*,
    types::{IntoPyDict, PyList, PyTuple},
};
use std::{
    collections::HashMap,
    mem::transmute,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

#[pyclass]
pub struct PandasBlockInfo {
    dt: PandasBlockType,
    #[pyo3(get, set)]
    cids: Vec<usize>, // column ids
}

#[pymethods]
impl PandasBlockInfo {
    #[getter]
    fn dt(&self) -> PyResult<u32> {
        Ok(PandasArrayType::from(self.dt) as u32)
    }
}

pub struct PandasDestination<'py> {
    nrow: usize,
    schema: Vec<PandasTypeSystem>,
    names: Vec<String>,
    block_datas: Vec<Bound<'py, PyAny>>, // either 2d array for normal blocks, or two 1d arrays for extension blocks
    block_infos: Vec<PandasBlockInfo>,
}

impl<'py> Default for PandasDestination<'py> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'py> PandasDestination<'py> {
    pub fn new() -> Self {
        PandasDestination {
            nrow: 0,
            schema: vec![],
            names: vec![],
            block_datas: vec![],
            block_infos: vec![],
        }
    }

    pub fn result(self, py: Python<'py>) -> Result<Bound<'py, PyAny>> {
        #[throws(ConnectorXPythonError)]
        fn to_list<'py, T>(py: Python<'py>, arr: Vec<T>) -> Bound<'py, PyList>
        where
            T: IntoPyObject<'py>,
        {
            PyList::new(py, arr)?
        }
        let block_infos = to_list(py, self.block_infos)?;
        let names = to_list(py, self.names)?;
        let block_datas = to_list(py, self.block_datas)?;
        let result = [
            ("data", block_datas),
            ("headers", names),
            ("block_infos", block_infos),
        ]
        .into_py_dict(py)?;
        Ok(result.into_any())
    }

    #[throws(ConnectorXPythonError)]
    fn allocate_array<T: numpy::Element + 'py>(
        &mut self,
        py: Python<'py>,
        dt: PandasBlockType,
        placement: Vec<usize>,
    ) {
        // has to use `zeros` instead of `new` for String type initialization
        let data = PyArray2::<T>::zeros(py, [placement.len(), self.nrow], false);
        let block_info = PandasBlockInfo {
            dt,
            cids: placement,
        };

        self.block_datas.push(data.into_any());
        self.block_infos.push(block_info);
    }

    #[throws(ConnectorXPythonError)]
    fn allocate_masked_array<T: numpy::Element + 'py>(
        &mut self,
        py: Python<'py>,
        dt: PandasBlockType,
        placement: Vec<usize>,
    ) {
        for pos in placement {
            let block_info = PandasBlockInfo {
                dt,
                cids: vec![pos],
            };
            let data = PyArray1::<T>::zeros(py, self.nrow, false);
            let mask = PyArray1::<bool>::zeros(py, self.nrow, false);
            let obj = PyTuple::new(py, vec![data.as_any(), mask.as_any()])?;
            self.block_datas.push(obj.into_any());
            self.block_infos.push(block_info);
        }
    }

    #[throws(ConnectorXPythonError)]
    pub fn allocate_py<S: AsRef<str>>(
        &mut self,
        py: Python<'py>,
        nrows: usize,
        names: &[S],
        schema: &[PandasTypeSystem],
        data_order: DataOrder,
    ) {
        if !matches!(data_order, DataOrder::RowMajor) {
            throw!(ConnectorXError::UnsupportedDataOrder(data_order))
        }
        self.nrow = nrows;
        self.schema = schema.to_vec();
        self.names
            .extend(names.iter().map(AsRef::as_ref).map(ToString::to_string));

        let mut block_indices = HashMap::<PandasBlockType, Vec<usize>>::new();
        schema
            .iter()
            .enumerate()
            .for_each(|(i, dt)| block_indices.entry((*dt).into()).or_default().push(i));

        for (dt, placement) in block_indices {
            match dt {
                PandasBlockType::Boolean(true) => {
                    self.allocate_masked_array::<bool>(py, dt, placement)?;
                }
                PandasBlockType::Boolean(false) => {
                    self.allocate_array::<bool>(py, dt, placement)?;
                }
                PandasBlockType::Int64(true) => {
                    self.allocate_masked_array::<i64>(py, dt, placement)?;
                }
                PandasBlockType::Int64(false) => {
                    self.allocate_array::<i64>(py, dt, placement)?;
                }
                PandasBlockType::UInt64(true) => {
                    self.allocate_masked_array::<u64>(py, dt, placement)?;
                }
                PandasBlockType::UInt64(false) => {
                    self.allocate_array::<u64>(py, dt, placement)?;
                }
                PandasBlockType::Float64 => {
                    self.allocate_array::<f64>(py, dt, placement)?;
                }
                PandasBlockType::BooleanArray => {
                    self.allocate_array::<super::pandas_columns::PyList>(py, dt, placement)?;
                }
                PandasBlockType::Float64Array => {
                    self.allocate_array::<super::pandas_columns::PyList>(py, dt, placement)?;
                }
                PandasBlockType::Int64Array => {
                    self.allocate_array::<super::pandas_columns::PyList>(py, dt, placement)?;
                }
                PandasBlockType::StrArray => {
                    self.allocate_array::<super::pandas_columns::PyList>(py, dt, placement)?;
                }
                PandasBlockType::String => {
                    self.allocate_array::<PyString>(py, dt, placement)?;
                }
                PandasBlockType::DateTime => {
                    self.allocate_array::<i64>(py, dt, placement)?;
                }
                PandasBlockType::DateTimeMicro => {
                    self.allocate_array::<i64>(py, dt, placement)?;
                }
                PandasBlockType::Bytes => {
                    self.allocate_array::<PyBytes>(py, dt, placement)?;
                }
            };
        }
    }
}

impl<'py> Destination for PandasDestination<'py> {
    const DATA_ORDERS: &'static [DataOrder] = &[DataOrder::RowMajor];
    type TypeSystem = PandasTypeSystem;
    type Partition<'b>
        = PandasPartitionDestination<'b>
    where
        'py: 'b;
    type Error = ConnectorXPythonError;

    fn needs_count(&self) -> bool {
        true
    }

    #[allow(unreachable_code)]
    #[throws(ConnectorXPythonError)]
    fn allocate<S: AsRef<str>>(
        &mut self,
        _nrows: usize,
        _names: &[S],
        _schema: &[PandasTypeSystem],
        _data_order: DataOrder,
    ) {
        unimplemented!("not implemented for python destination!");
    }

    #[throws(ConnectorXPythonError)]
    fn partition(&mut self, counts: usize) -> Vec<Self::Partition<'_>> {
        let mut partitioned_columns: Vec<Vec<Box<dyn PandasColumnObject>>> =
            (0..self.schema.len()).map(|_| Vec::new()).collect();

        for (idx, block) in self.block_infos.iter().enumerate() {
            let buf = &self.block_datas[idx];
            match block.dt {
                PandasBlockType::Boolean(_) => {
                    let bblock = BooleanBlock::extract_block(buf)?;

                    let bcols = bblock.split()?;
                    for (&cid, bcol) in block.cids.iter().zip_eq(bcols) {
                        partitioned_columns[cid] = bcol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::Float64 => {
                    let fblock = Float64Block::extract_block(buf)?;
                    let fcols = fblock.split()?;
                    for (&cid, fcol) in block.cids.iter().zip_eq(fcols) {
                        partitioned_columns[cid] = fcol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::BooleanArray => {
                    let bblock = ArrayBlock::<Option<bool>>::extract_block(buf)?;
                    let bcols = bblock.split()?;
                    for (&cid, bcol) in block.cids.iter().zip_eq(bcols) {
                        partitioned_columns[cid] = bcol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::Float64Array => {
                    let fblock = ArrayBlock::<Option<f64>>::extract_block(buf)?;
                    let fcols = fblock.split()?;
                    for (&cid, fcol) in block.cids.iter().zip_eq(fcols) {
                        partitioned_columns[cid] = fcol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::Int64Array => {
                    let fblock = ArrayBlock::<Option<i64>>::extract_block(buf)?;
                    let fcols = fblock.split()?;
                    for (&cid, fcol) in block.cids.iter().zip_eq(fcols) {
                        partitioned_columns[cid] = fcol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::StrArray => {
                    let sblock = ArrayBlock::<Option<String>>::extract_block(buf)?;
                    let scols = sblock.split()?;
                    for (&cid, scol) in block.cids.iter().zip_eq(scols) {
                        partitioned_columns[cid] = scol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::Int64(_) => {
                    let ublock = Int64Block::extract_block(buf)?;
                    let ucols = ublock.split()?;
                    for (&cid, ucol) in block.cids.iter().zip_eq(ucols) {
                        partitioned_columns[cid] = ucol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::UInt64(_) => {
                    let ublock = UInt64Block::extract_block(buf)?;
                    let ucols = ublock.split()?;
                    for (&cid, ucol) in block.cids.iter().zip_eq(ucols) {
                        partitioned_columns[cid] = ucol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::String => {
                    let sblock = StringBlock::extract_block(buf)?;
                    let scols = sblock.split()?;
                    for (&cid, scol) in block.cids.iter().zip_eq(scols) {
                        partitioned_columns[cid] = scol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::Bytes => {
                    let bblock = BytesBlock::extract_block(buf)?;
                    let bcols = bblock.split()?;
                    for (&cid, bcol) in block.cids.iter().zip_eq(bcols) {
                        partitioned_columns[cid] = bcol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::DateTime => {
                    let dblock = DateTimeBlock::extract_block(buf)?;
                    let dcols = dblock.split()?;
                    for (&cid, dcol) in block.cids.iter().zip_eq(dcols) {
                        partitioned_columns[cid] = dcol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
                PandasBlockType::DateTimeMicro => {
                    let dblock = DateTimeBlock::extract_block(buf)?;
                    let dcols = dblock.split()?;
                    for (&cid, dcol) in block.cids.iter().zip_eq(dcols) {
                        partitioned_columns[cid] = dcol
                            .partition(counts)
                            .into_iter()
                            .map(|c| Box::new(c) as _)
                            .collect()
                    }
                }
            }
        }

        let mut par_destinations = vec![];
        let glob_row = Arc::new(AtomicUsize::new(0));
        for _ in 0..counts {
            let mut columns = Vec::with_capacity(partitioned_columns.len());
            for (i, partitions) in partitioned_columns.iter_mut().enumerate() {
                columns.push(
                    partitions
                        .pop()
                        .ok_or_else(|| anyhow!("empty partition for {}th column", i))?,
                );
            }

            par_destinations.push(PandasPartitionDestination::new(
                columns,
                &self.schema[..],
                Arc::clone(&glob_row),
                self.nrow,
            ));
        }

        par_destinations
    }

    fn schema(&self) -> &[Self::TypeSystem] {
        self.schema.as_ref()
    }
}
pub struct PandasPartitionDestination<'py> {
    columns: Vec<Box<dyn PandasColumnObject + 'py>>,
    schema: &'py [PandasTypeSystem],
    seq: usize,
    glob_row: Arc<AtomicUsize>,
    cur_row: usize,
    /// Rows allocated in the pandas arrays, shared by all partitions.
    nrow: usize,
}

impl<'py> PandasPartitionDestination<'py> {
    fn new(
        columns: Vec<Box<dyn PandasColumnObject + 'py>>,
        schema: &'py [PandasTypeSystem],
        glob_row: Arc<AtomicUsize>,
        nrow: usize,
    ) -> Self {
        Self {
            columns,
            schema,
            seq: 0,
            glob_row,
            cur_row: 0,
            nrow,
        }
    }

    fn loc(&mut self) -> (usize, usize) {
        let (row, col) = (
            self.cur_row + self.seq / self.ncols(),
            self.seq % self.ncols(),
        );
        self.seq += 1;
        (row, col)
    }
}

/// Checks that rows `start..start + n` fit in the `nrow` rows allocated from the count query.
///
/// The pandas arrays are sized up front, so a source that returns more rows than it counted (the
/// data changed between the count and the fetch, or the count query is wrong) would otherwise
/// write past the end of the numpy buffers (#1116).
#[throws(ConnectorXPythonError)]
fn check_rows_fit(start: usize, n: usize, nrow: usize) {
    if start.checked_add(n).is_none_or(|end| end > nrow) {
        throw!(anyhow!(
            "the source returned more rows than its count query reported ({nrow}); \
             the data may have changed while it was read"
        ));
    }
}

impl<'py> DestinationPartition<'py> for PandasPartitionDestination<'py> {
    type TypeSystem = PandasTypeSystem;
    type Error = ConnectorXPythonError;

    fn ncols(&self) -> usize {
        self.schema.len()
    }

    fn finalize(&mut self) -> Result<()> {
        for col in &mut self.columns {
            col.finalize()?;
        }
        Ok(())
    }

    #[throws(ConnectorXPythonError)]
    fn aquire_row(&mut self, n: usize) -> usize {
        if n == 0 {
            return self.cur_row;
        }
        let start = self.glob_row.fetch_add(n, Ordering::Relaxed);
        check_rows_fit(start, n, self.nrow)?;
        self.cur_row = start;
        self.seq = 0;
        self.cur_row
    }
}

impl<'py, T> Consume<T> for PandasPartitionDestination<'py>
where
    T: HasPandasColumn + TypeAssoc<PandasTypeSystem> + std::fmt::Debug,
{
    type Error = ConnectorXPythonError;

    fn consume(&mut self, value: T) -> Result<()> {
        let (row, col) = self.loc();

        self.schema[col].check::<T>()?;
        // How do we check type id for borrowed types?
        // assert!(self.columns[col].typecheck(TypeId::of::<T>()));

        // SAFETY: keeps the data half of the `&dyn PandasColumnObject` fat pointer as
        // the concrete column type. All of the following hold only by convention:
        // - fat pointer and tuple layout are (data, vtable); Rust guarantees neither.
        // - the column is a `T::PandasColumn`: `partition` built it from
        //   `PandasBlockType::from(schema[col])` and `check::<T>()` ties `T` to
        //   `schema[col]`, but nothing checks `HasPandasColumn` agrees with that
        //   mapping (the `typecheck` call above is commented out).
        // - the `&mut` is derived from a shared borrow; it is unique only because
        //   `consume` holds `&mut self`.
        let (column, _): (&mut T::PandasColumn<'py>, *const ()) =
            unsafe { transmute(&*self.columns[col]) };
        column.write(value, row)
    }
}

#[cfg(test)]
mod tests {
    use super::check_rows_fit;

    #[test]
    fn rows_within_the_count_fit() {
        assert!(check_rows_fit(0, 2, 2).is_ok());
        assert!(check_rows_fit(1, 1, 2).is_ok());
        assert!(check_rows_fit(2, 0, 2).is_ok());
    }

    #[test]
    fn rows_past_the_count_are_an_error() {
        assert!(check_rows_fit(2, 1, 2).is_err());
        assert!(check_rows_fit(0, 3, 2).is_err());
        assert!(check_rows_fit(usize::MAX, 1, 2).is_err());
    }
}
