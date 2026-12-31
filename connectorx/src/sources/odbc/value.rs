//! Checked SQLGetData reads for columns without a usable bound.
use super::OdbcSourceError;
use anyhow::anyhow;
use odbc_api::{
    buffers::Indicator,
    handles::{CData, CDataMut, SqlResult, Statement, StatementRef},
    parameter::{VarCell, VarKind},
    sys::{NO_TOTAL, NULL_DATA},
    Nullable,
};
use std::mem::size_of;

/// Preserve warnings so a final SQL_NO_TOTAL cannot be mistaken for a full buffer.
fn get_data(
    row: &mut StatementRef<'_>,
    i: u16,
    target: &mut impl CDataMut,
) -> Result<bool, OdbcSourceError> {
    let result = row.get_data(i, target);
    if matches!(
        result,
        SqlResult::NoData | SqlResult::NeedData | SqlResult::StillExecuting
    ) {
        return Err(anyhow!("incomplete SQLGetData read for ODBC column {i}").into());
    }
    result.into_result_without_logging(row)?;
    Ok(matches!(result, SqlResult::SuccessWithInfo(())))
}

/// A fixed C target must be filled in one call. Even a full buffer can be
/// inexact if the driver reports a conversion warning, for example SQLSTATE 01S07.
pub(super) fn read_fixed<T: Default>(
    row: &mut StatementRef<'_>,
    i: u16,
) -> Result<Option<T>, OdbcSourceError>
where
    Nullable<T>: CDataMut,
{
    let mut value = Nullable::<T>::null();
    if get_data(row, i, &mut value)? {
        return Err(anyhow!("ODBC conversion warning for column {i} in SQLGetData").into());
    }
    // SAFETY: Nullable owns an initialized SQLLEN for the lifetime of the value.
    let raw = unsafe { *value.indicator_ptr() };
    if raw != NULL_DATA && raw != size_of::<T>() as isize {
        return Err(anyhow!("invalid length for ODBC column {i} in SQLGetData").into());
    }
    Ok(value.into_opt())
}

/// The indicator counts bytes *remaining before this call*, excluding any terminator.
/// A partial value must keep a consistent length once the driver reports one.
fn remaining(raw: isize, width: usize, expected: Option<usize>) -> Option<usize> {
    let bytes = usize::try_from(raw).ok()?;
    let units = bytes / width;
    (bytes.is_multiple_of(width) && expected.is_none_or(|n| n == units)).then_some(units)
}

/// Read one string or binary value. The convenience getters can round an odd UTF-16
/// byte count or panic if the driver revises a length between calls.
pub(super) fn read<K: VarKind>(
    row: &mut StatementRef<'_>,
    i: u16,
    buf: &mut Vec<K::Element>,
) -> Result<bool, OdbcSourceError> {
    let invalid = || anyhow!("inconsistent length for ODBC column {i} in SQLGetData");
    buf.clear();
    let mut expected = None;
    loop {
        let start = buf.len();
        // Grow unknown values gradually. A bogus length must not force an enormous allocation.
        let chunk = expected.unwrap_or(start.max(256)).min(64 * 1024);
        // psqlODBC can signal 01004 on an exact-fit final binary chunk. Give it
        // one spare byte and still require the exact remaining length.
        let last_binary = K::TERMINATING_ZEROES == 0 && expected == Some(chunk);
        let size = chunk + K::TERMINATING_ZEROES + usize::from(last_binary);
        buf.try_reserve(size)
            .map_err(|_| anyhow!("ODBC value too large"))?;
        buf.resize(start + size, K::ZERO);
        let mut cell = VarCell::<_, K>::from_buffer(&mut buf[start..], Indicator::NoTotal);
        let info = get_data(row, i, &mut cell)?;
        // SAFETY: VarCell owns one initialized SQLLEN, read here while the cell is borrowed.
        let raw = unsafe { *cell.indicator_ptr() };
        match raw {
            NULL_DATA if start == 0 && !info => {
                buf.clear();
                return Ok(false);
            }
            NO_TOTAL if info && expected.is_none() => {}
            _ => {
                let n = remaining(raw, size_of::<K::Element>(), expected).ok_or_else(invalid)?;
                if n <= chunk {
                    // The final call must return data unless the entire value is empty.
                    if info || (start != 0 && n == 0) {
                        return Err(invalid().into());
                    }
                    buf.truncate(start + n);
                    return Ok(true);
                }
                if !info {
                    return Err(invalid().into());
                }
                expected = Some(n - chunk);
            }
        }
        buf.truncate(start + chunk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_must_match_the_unit_width_and_previous_chunk() {
        assert_eq!(remaining(6, 2, None), Some(3));
        assert_eq!(remaining(3, 2, None), None);
        assert_eq!(remaining(0, 1, None), Some(0));
        assert_eq!(remaining(10, 1, Some(10)), Some(10));
        for invalid in [9, 11, NULL_DATA, NO_TOTAL, -7, isize::MAX] {
            assert_eq!(remaining(invalid, 1, Some(10)), None);
        }
    }
}
