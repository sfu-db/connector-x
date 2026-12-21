use super::{
    check_dtype, ExtractBlockFromBound, HasPandasColumn, PandasColumn, PandasColumnObject,
};
use crate::errors::ConnectorXPythonError;
use anyhow::anyhow;
use fehler::throws;
use ndarray::{ArrayViewMut1, ArrayViewMut2, Axis, Ix2};
use numpy::{PyArray, PyArray1, PyArrayMethods};
use pyo3::{
    types::{PyTuple, PyTupleMethods},
    PyAny, PyResult,
};
use std::any::TypeId;

pub enum UInt64Block<'a> {
    NumPy(ArrayViewMut2<'a, u64>),
    Extention(ArrayViewMut1<'a, u64>, ArrayViewMut1<'a, bool>),
}

impl<'a> ExtractBlockFromBound<'a> for UInt64Block<'a> {
    fn extract_block<'b: 'a>(ob: &'b pyo3::Bound<'a, PyAny>) -> PyResult<Self> {
        if let Ok(array) = ob.cast::<PyArray<u64, Ix2>>() {
            check_dtype(ob, "uint64")?;
            // SAFETY: (A)/(B) in `pandas_columns`: the array was freshly allocated by
            // `allocate_py` and this is the only view of it.
            let data = unsafe { array.as_array_mut() };
            Ok(UInt64Block::NumPy(data))
        } else {
            let tuple = ob.cast::<PyTuple>()?;
            // let data = tuple.get_borrowed_item(0)?;
            let data = &tuple.as_slice()[0];
            let mask = &tuple.as_slice()[1];
            check_dtype(data, "uint64")?;
            check_dtype(mask, "bool")?;
            Ok(UInt64Block::Extention(
                // SAFETY: (A)/(B): `data` and `mask` are the two distinct 1-d arrays
                // `allocate_masked_array` put in this tuple; these are their only views.
                unsafe { data.cast::<PyArray1<u64>>()?.as_array_mut() },
                // SAFETY: see `data` above.
                unsafe { mask.cast::<PyArray1<bool>>()?.as_array_mut() },
            ))
        }
    }
}

impl<'a> UInt64Block<'a> {
    #[throws(ConnectorXPythonError)]
    pub fn split(self) -> Vec<UInt64Column> {
        let mut ret = vec![];
        match self {
            UInt64Block::Extention(data, mask) => ret.push(UInt64Column {
                data: data
                    .into_slice()
                    .ok_or_else(|| anyhow!("get None for UInt64 data"))?
                    .as_mut_ptr(),
                mask: Some(
                    mask.into_slice()
                        .ok_or_else(|| anyhow!("get None for UInt64 mask"))?
                        .as_mut_ptr(),
                ),
            }),
            UInt64Block::NumPy(mut view) => {
                let nrows = view.ncols();
                while view.nrows() > 0 {
                    let (col, rest) = view.split_at(Axis(0), 1);
                    view = rest;
                    ret.push(UInt64Column {
                        data: col
                            .into_shape_with_order(nrows)?
                            .into_slice()
                            .ok_or_else(|| anyhow!("get None for splitted UInt64 data"))?
                            .as_mut_ptr(),
                        mask: None,
                    })
                }
            }
        }
        ret
    }
}

/// A pandas column of `u64` values: a NumPy `uint64` block, or a masked `UInt64` extension array.
pub struct UInt64Column {
    data: *mut u64,
    mask: Option<*mut bool>,
}

// SAFETY: the pointers target numpy-owned memory that is not tied to a thread;
// partitions write disjoint rows (B) and the arrays outlive them (A).
unsafe impl Send for UInt64Column {}
// SAFETY: no `&self` method dereferences the pointers; writes need `&mut self`.
unsafe impl Sync for UInt64Column {}

impl PandasColumnObject for UInt64Column {
    fn typecheck(&self, id: TypeId) -> bool {
        id == TypeId::of::<u64>() || id == TypeId::of::<Option<u64>>()
    }

    fn typename(&self) -> &'static str {
        std::any::type_name::<u64>()
    }
}

impl PandasColumn<u64> for UInt64Column {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: u64, row: usize) {
        // SAFETY: `data` spans `nrow` elements (A); `row` lies in a range this
        // partition reserved via `aquire_row` (B), which also
        // checks `row < nrow` (C).
        unsafe { *self.data.add(row) = val };
        if let Some(mask) = self.mask.as_mut() {
            // SAFETY: `mask` has the same length as `data` (A); same `row` as above.
            unsafe { *mask.add(row) = false };
        }
    }
}

impl PandasColumn<Option<u64>> for UInt64Column {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Option<u64>, row: usize) {
        match val {
            Some(val) => {
                // SAFETY: as in the non-nullable `write` above: (A), (B), (C).
                unsafe { *self.data.add(row) = val };
                if let Some(mask) = self.mask.as_mut() {
                    // SAFETY: `mask` has the same length as `data` (A); same `row` as above.
                    unsafe { *mask.add(row) = false };
                }
            }
            None => {
                if let Some(mask) = self.mask.as_mut() {
                    // SAFETY: `mask` has the same length as `data` (A); `row` as in (B)/(C).
                    unsafe { *mask.add(row) = true };
                } else {
                    panic!("Writing null u64 to not null pandas array")
                }
            }
        }
    }
}

impl HasPandasColumn for u64 {
    type PandasColumn<'a> = UInt64Column;
}

impl HasPandasColumn for Option<u64> {
    type PandasColumn<'a> = UInt64Column;
}

impl UInt64Column {
    pub fn partition(self, counts: usize) -> Vec<UInt64Column> {
        let mut partitions = vec![];

        for _ in 0..counts {
            partitions.push(UInt64Column {
                data: self.data,
                mask: self.mask,
            });
        }

        partitions
    }
}
