use super::{
    check_dtype, ExtractBlockFromBound, HasPandasColumn, PandasColumn, PandasColumnObject,
};
use crate::errors::ConnectorXPythonError;
use crate::pandas::typesystem::DateTimeWrapperMicro;
use anyhow::anyhow;
use chrono::{DateTime, Utc};
use fehler::throws;
use ndarray::{ArrayViewMut2, Axis, Ix2};
use numpy::{PyArray, PyArrayMethods};
use pyo3::{PyAny, PyResult};
use std::any::TypeId;

// datetime64 is represented in int64 in numpy
// https://github.com/numpy/numpy/blob/master/numpy/core/include/numpy/npy_common.h#L1104
pub struct DateTimeBlock<'a> {
    data: ArrayViewMut2<'a, i64>,
}

impl<'a> ExtractBlockFromBound<'a> for DateTimeBlock<'a> {
    fn extract_block<'b: 'a>(ob: &'b pyo3::Bound<'a, PyAny>) -> PyResult<Self> {
        check_dtype(ob, "int64")?;
        let array = ob.cast::<PyArray<i64, Ix2>>()?;
        // SAFETY: (A)/(B) in `pandas_columns`: the array was freshly allocated by
        // `allocate_py` and this is the only view of it.
        let data = unsafe { array.as_array_mut() };
        Ok(DateTimeBlock { data })
    }
}

impl<'a> DateTimeBlock<'a> {
    #[throws(ConnectorXPythonError)]
    pub fn split(self) -> Vec<DateTimeColumn> {
        let mut ret = vec![];
        let mut view = self.data;

        let nrows = view.ncols();
        while view.nrows() > 0 {
            let (col, rest) = view.split_at(Axis(0), 1);
            view = rest;
            ret.push(DateTimeColumn {
                data: col
                    .into_shape_with_order(nrows)?
                    .into_slice()
                    .ok_or_else(|| anyhow!("get None for splitted DateTime data"))?
                    .as_mut_ptr(),
            })
        }
        ret
    }
}

pub struct DateTimeColumn {
    data: *mut i64,
}

// SAFETY: the pointer targets numpy-owned memory that is not tied to a thread;
// partitions write disjoint rows (B) and the array outlives them (A).
unsafe impl Send for DateTimeColumn {}
// SAFETY: no `&self` method dereferences the pointer; writes need `&mut self`.
unsafe impl Sync for DateTimeColumn {}

impl PandasColumnObject for DateTimeColumn {
    fn typecheck(&self, id: TypeId) -> bool {
        id == TypeId::of::<DateTime<Utc>>()
            || id == TypeId::of::<Option<DateTime<Utc>>>()
            || id == TypeId::of::<DateTimeWrapperMicro>()
            || id == TypeId::of::<Option<DateTimeWrapperMicro>>()
    }

    fn typename(&self) -> &'static str {
        std::any::type_name::<DateTime<Utc>>()
    }
}

/// Nanoseconds since the epoch, as a `datetime64[ns]` column stores them.
///
/// That covers only 1677-09-21 to 2262-04-11. A value outside it used to panic; it is now an
/// error the caller can catch (#886).
#[throws(ConnectorXPythonError)]
fn to_nanos(val: DateTime<Utc>) -> i64 {
    val.timestamp_nanos_opt().ok_or_else(|| {
        anyhow!(
            "datetime {val} is outside the range of pandas datetime64[ns] \
             (1677-09-21 to 2262-04-11); read it with microsecond precision instead, \
             e.g. CAST(col AS TIMESTAMP(6)) on Oracle"
        )
    })?
}

impl PandasColumn<DateTime<Utc>> for DateTimeColumn {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: DateTime<Utc>, row: usize) {
        let nanos = to_nanos(val)?;
        // SAFETY: `data` spans `nrow` elements (A); `row` lies in a range this
        // partition reserved via `aquire_row` (B), which also checks `row < nrow` (C).
        unsafe { *self.data.add(row) = nanos };
    }
}

impl PandasColumn<Option<DateTime<Utc>>> for DateTimeColumn {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Option<DateTime<Utc>>, row: usize) {
        // numpy use i64::MIN as NaT
        let nanos = match val {
            Some(t) => to_nanos(t)?,
            None => i64::MIN,
        };
        // SAFETY: as in the `DateTime<Utc>` `write` above: (A), (B), (C).
        unsafe { *self.data.add(row) = nanos };
    }
}

impl HasPandasColumn for DateTime<Utc> {
    type PandasColumn<'a> = DateTimeColumn;
}

impl HasPandasColumn for Option<DateTime<Utc>> {
    type PandasColumn<'a> = DateTimeColumn;
}

impl PandasColumn<DateTimeWrapperMicro> for DateTimeColumn {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: DateTimeWrapperMicro, row: usize) {
        // SAFETY: as in the `DateTime<Utc>` `write` above: (A), (B), (C).
        unsafe {
            *self.data.add(row) = val.0.timestamp_micros();
        };
    }
}

impl PandasColumn<Option<DateTimeWrapperMicro>> for DateTimeColumn {
    #[throws(ConnectorXPythonError)]
    fn write(&mut self, val: Option<DateTimeWrapperMicro>, row: usize) {
        // SAFETY: as in the `DateTime<Utc>` `write` above: (A), (B), (C).
        unsafe {
            *self.data.add(row) = val.map(|t| t.0.timestamp_micros()).unwrap_or(i64::MIN);
        };
    }
}

impl HasPandasColumn for DateTimeWrapperMicro {
    type PandasColumn<'a> = DateTimeColumn;
}

impl HasPandasColumn for Option<DateTimeWrapperMicro> {
    type PandasColumn<'a> = DateTimeColumn;
}

impl DateTimeColumn {
    pub fn partition(self, counts: usize) -> Vec<DateTimeColumn> {
        let mut partitions = vec![];

        for _ in 0..counts {
            partitions.push(DateTimeColumn { data: self.data });
        }

        partitions
    }
}

#[cfg(test)]
mod tests {
    use super::{to_nanos, DateTimeColumn};
    use crate::pandas::pandas_columns::PandasColumn;
    use crate::pandas::typesystem::DateTimeWrapperMicro;
    use chrono::{DateTime, TimeZone, Utc};

    #[test]
    fn in_range_datetimes_convert() {
        let t = Utc.with_ymd_and_hms(2021, 1, 28, 10, 30, 30).unwrap();
        assert_eq!(to_nanos(t).unwrap(), 1_611_829_830_000_000_000);
    }

    #[test]
    fn out_of_range_datetimes_are_errors() {
        for year in [1, 1600, 2300, 9999] {
            let t = Utc.with_ymd_and_hms(year, 1, 1, 0, 0, 0).unwrap();
            let err = to_nanos(t).unwrap_err().to_string();
            assert!(err.contains("datetime64[ns]"), "{err}");
        }
    }

    /// Writes go through the same checks as `to_nanos`; a failed write leaves the slot untouched.
    #[test]
    fn writes_nanos_nat_and_rejects_out_of_range_values() {
        let mut data = [0_i64; 4];
        let mut col = DateTimeColumn {
            data: data.as_mut_ptr(),
        };
        let t = Utc.with_ymd_and_hms(2021, 1, 28, 10, 30, 30).unwrap();
        let far = Utc.with_ymd_and_hms(2300, 1, 1, 0, 0, 0).unwrap();

        PandasColumn::<DateTime<Utc>>::write(&mut col, t, 0).unwrap();
        PandasColumn::<Option<DateTime<Utc>>>::write(&mut col, None, 1).unwrap();
        assert!(PandasColumn::<DateTime<Utc>>::write(&mut col, far, 2).is_err());
        assert!(PandasColumn::<Option<DateTime<Utc>>>::write(&mut col, Some(far), 3).is_err());
        assert_eq!(data, [1_611_829_830_000_000_000, i64::MIN, 0, 0]);
    }

    /// Microsecond writes (used for `datetime64[us]`) cover the whole chrono range.
    #[test]
    fn writes_micros_without_range_checks() {
        let mut data = [0_i64; 3];
        let mut col = DateTimeColumn {
            data: data.as_mut_ptr(),
        };
        let far = Utc.with_ymd_and_hms(2300, 1, 1, 0, 0, 0).unwrap();
        PandasColumn::<DateTimeWrapperMicro>::write(&mut col, DateTimeWrapperMicro(far), 0)
            .unwrap();
        PandasColumn::<Option<DateTimeWrapperMicro>>::write(&mut col, None, 1).unwrap();
        PandasColumn::<Option<DateTimeWrapperMicro>>::write(
            &mut col,
            Some(DateTimeWrapperMicro(far)),
            2,
        )
        .unwrap();
        assert_eq!(
            data,
            [far.timestamp_micros(), i64::MIN, far.timestamp_micros()]
        );
    }
}
