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

/// Fills a buffer before the driver writes to it, to tell the terminator from unused space.
pub(super) trait Unit: Copy + Eq {
    const UNUSED: Self;
}

impl Unit for u8 {
    const UNUSED: Self = u8::MAX;
}

impl Unit for u16 {
    const UNUSED: Self = u16::MAX;
}

/// Length of the text in a buffer if the driver did not report it. Some drivers do not split a
/// character, and end the text before the buffer is full. Zeros before the terminator are
/// ambiguous: they could be data or padding.
fn terminated_len<U: Unit>(buf: &[U], zero: U) -> Option<usize> {
    let n = buf.iter().rposition(|&unit| unit != U::UNUSED)?;
    (n != 0 && buf[n] == zero && buf[n - 1] != zero).then_some(n)
}

/// Read one string or binary value into `buf`, replacing its contents.
pub(super) fn read<K: VarKind>(
    row: &mut StatementRef<'_>,
    i: u16,
    buf: &mut Vec<K::Element>,
) -> Result<bool, OdbcSourceError>
where
    K::Element: Unit,
{
    buf.clear();
    append::<K>(row, i, buf)
}

/// Read one string or binary value and add it to the end of `buf`. The convenience getters can round
/// an odd UTF-16 byte count or panic if the driver revises a length between calls.
pub(super) fn append<K: VarKind>(
    row: &mut StatementRef<'_>,
    i: u16,
    buf: &mut Vec<K::Element>,
) -> Result<bool, OdbcSourceError>
where
    K::Element: Unit,
{
    let invalid = || anyhow!("inconsistent length for ODBC column {i} in SQLGetData");
    let base = buf.len();
    let mut expected = None;
    loop {
        let start = buf.len();
        // Grow unknown values gradually. A bogus length must not force an enormous allocation.
        let chunk = expected.unwrap_or((start - base).max(256)).min(64 * 1024);
        // psqlODBC can signal 01004 on an exact-fit final binary chunk. Give it
        // one spare byte and still require the exact remaining length.
        let last_binary = K::TERMINATING_ZEROES == 0 && expected == Some(chunk);
        let size = chunk + K::TERMINATING_ZEROES + usize::from(last_binary);
        buf.try_reserve(size)
            .map_err(|_| anyhow!("ODBC value too large"))?;
        buf.resize(start + size, K::Element::UNUSED);
        // `from_buffer` would require a terminator for SQL_NO_TOTAL, so set that afterwards. It is
        // an error if the driver reports no length at all.
        let full = Indicator::Length(size * size_of::<K::Element>());
        let mut cell = VarCell::<_, K>::from_buffer(&mut buf[start..], full);
        // SAFETY: VarCell owns one SQLLEN.
        unsafe { *cell.mut_indicator_ptr() = NO_TOTAL };
        let info = get_data(row, i, &mut cell)?;
        // SAFETY: VarCell owns one initialized SQLLEN, read here while the cell is borrowed.
        let raw = unsafe { *cell.indicator_ptr() };
        match raw {
            NULL_DATA if start == base && !info => {
                buf.truncate(base);
                return Ok(false);
            }
            NO_TOTAL if info && expected.is_none() => {
                if K::TERMINATING_ZEROES != 0 {
                    let n = terminated_len(&buf[start..], K::ZERO).ok_or_else(|| {
                        anyhow!("cannot tell how much text the ODBC driver returned for column {i}")
                    })?;
                    buf.truncate(start + n);
                    continue;
                }
            }
            _ => {
                let n = remaining(raw, size_of::<K::Element>(), expected).ok_or_else(invalid)?;
                if n <= chunk {
                    // The final call must return data unless the entire value is empty.
                    if info || (start != base && n == 0) {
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
    fn text_of_unknown_length_ends_at_the_terminator() {
        assert_eq!(terminated_len(b"abc\0", 0), Some(3));
        assert_eq!(terminated_len(b"a\0c\0", 0), Some(3));
        assert_eq!(terminated_len(b"ab\0\xff", 0), Some(2));
        assert_eq!(terminated_len(&[0xd83d, 0xde00, 0, u16::MAX], 0), Some(2));
        // No terminator, no progress, and zeros that could be padding.
        for buf in [&b"abc"[..], b"\xff\xff", b"\0\xff", b"ab\0\0"] {
            assert_eq!(terminated_len(buf, 0), None);
        }
    }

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
