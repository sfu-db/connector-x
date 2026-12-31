//! Wrappers around `odbc_api` that report failed rows and do not panic.
use odbc_api::{
    buffers::{AnyBuffer, AnySlice, BufferDesc, ColumnBuffer},
    handles::{CData, Statement, StatementRef},
    sys::{Date, SQLSetStmtAttr, SqlReturn, StatementAttribute, Timestamp, NULL_DATA},
    Bit, Error, RowSetBuffer, TruncationInfo,
};
use std::{
    mem::size_of,
    ops::{Deref, DerefMut},
    panic::{catch_unwind, AssertUnwindSafe},
};

const ROW_SUCCESS: u16 = 0;
const ROW_UPDATED: u16 = 2;
const ROW_ADDED: u16 = 4;

/// Buffer for the rows of a fetch with the status of each row.
///
/// If only some of the rows fail, the fetch succeeds, and the values of those rows are whatever was
/// in the buffer before. `odbc_api` does not look at the statuses.
pub(super) struct RowSet {
    // Keep the buffers themselves. The slice views round odd UTF-16 byte counts down.
    columns: Vec<AnyBuffer>,
    fetched: Box<usize>,
    statuses: Vec<u16>,
}

impl RowSet {
    pub fn new(
        capacity: usize,
        descs: impl IntoIterator<Item = BufferDesc>,
    ) -> Result<Self, Error> {
        let columns = descs
            .into_iter()
            .enumerate()
            .map(|(i, desc)| {
                AnyBuffer::try_from_desc(capacity, desc).map_err(|e| e.add_context(i as u16))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            columns,
            fetched: Box::new(0),
            statuses: vec![ROW_SUCCESS; capacity],
        })
    }

    pub fn num_rows(&self) -> usize {
        *self.fetched
    }

    pub fn column(&self, i: usize) -> AnySlice<'_> {
        self.columns[i].view(self.num_rows())
    }

    /// Whether the driver failed to read any of the fetched rows.
    pub fn has_failed_row(&self) -> bool {
        // EOF is SQL_NO_DATA, so a successful fetch must advance the cursor.
        let Some(statuses) = self.statuses.get(..self.num_rows()) else {
            return true;
        };
        // SQL_ROW_SUCCESS_WITH_INFO can mean the driver discarded a fraction (01S07).
        // BlockCursor does not expose the diagnostics needed to distinguish warnings.
        statuses.is_empty()
            || statuses
                .iter()
                .any(|&status| !matches!(status, ROW_SUCCESS | ROW_UPDATED | ROW_ADDED))
    }
}

// SAFETY: All columns and statuses have the same capacity. Their storage and the
// boxed row count stay at fixed addresses for the lifetime of the bound buffer.
unsafe impl RowSetBuffer for RowSet {
    fn bind_type(&self) -> usize {
        0 // SQL_BIND_BY_COLUMN
    }

    fn row_array_size(&self) -> usize {
        self.statuses.len()
    }

    fn mut_num_fetch_rows(&mut self) -> &mut usize {
        &mut self.fetched
    }

    unsafe fn bind_colmuns_to_cursor(&mut self, mut cursor: StatementRef<'_>) -> Result<(), Error> {
        // SAFETY: the cursor is never unbound from this buffer, so the driver only writes to
        // `statuses` in fetches, which borrow it.
        let result = unsafe {
            SQLSetStmtAttr(
                cursor.as_sys(),
                StatementAttribute::RowStatusPtr,
                self.statuses.as_mut_ptr().cast(),
                0,
            )
        };
        if !matches!(result, SqlReturn::SUCCESS | SqlReturn::SUCCESS_WITH_INFO) {
            return Err(Error::NoDiagnostics {
                function: "SQLSetStmtAttr",
            });
        }
        for (i, column) in self.columns.iter_mut().enumerate() {
            // SAFETY: The caller keeps these buffers bound to this cursor until unbind.
            unsafe { cursor.bind_col(i as u16 + 1, column) }.into_result(&cursor)?;
        }
        Ok(())
    }

    fn find_truncation(&self) -> Option<TruncationInfo> {
        self.columns
            .iter()
            .enumerate()
            .find_map(|(buffer_index, column)| {
                let fixed = |bytes| (bytes, bytes, 1);
                let (min, max, unit) = match column {
                    AnyBuffer::Text(c) => (0, c.max_len(), 1),
                    AnyBuffer::WText(c) => (0, c.max_len(), 2),
                    AnyBuffer::Binary(c) => (0, c.max_len(), 1),
                    AnyBuffer::NullableI64(_) => fixed(size_of::<i64>()),
                    AnyBuffer::NullableF32(_) => fixed(size_of::<f32>()),
                    AnyBuffer::NullableF64(_) => fixed(size_of::<f64>()),
                    AnyBuffer::NullableBit(_) => fixed(size_of::<Bit>()),
                    AnyBuffer::NullableDate(_) => fixed(size_of::<Date>()),
                    AnyBuffer::NullableTimestamp(_) => fixed(size_of::<Timestamp>()),
                    _ => return None,
                };
                // SAFETY: Each of the buffers matched above has one SQLLEN per slot.
                // Read the raw counts before odbc-api interprets invalid negative lengths.
                let lengths = unsafe {
                    std::slice::from_raw_parts(
                        column.indicator_ptr(),
                        self.num_rows().min(column.capacity()),
                    )
                };
                lengths
                    .iter()
                    .copied()
                    .find(|&len| {
                        len != NULL_DATA
                            && (len < 0
                                || !(len as usize).is_multiple_of(unit)
                                || !(min..=max).contains(&(len as usize / unit)))
                    })
                    .map(|len| TruncationInfo {
                        buffer_index,
                        indicator: len.try_into().ok(),
                    })
            })
    }
}

/// Drops a cursor and catches a panic.
///
/// `odbc_api` panics if a driver cannot free the statement, for example because the server is
/// gone. That would replace the error that the read is about to return. The panic hook still
/// prints the message, which has only a return code. Disconnecting and unbinding would print
/// driver messages, so `OpenConnection` and `OdbcSourceParser` do that without a panic.
pub(super) struct Quiet<T>(Option<T>);

impl<T> Quiet<T> {
    pub fn new(value: T) -> Self {
        Self(Some(value))
    }

    pub fn into_inner(mut self) -> T {
        self.0.take().expect("only taken here and in drop")
    }
}

impl<T> Deref for Quiet<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.0.as_ref().expect("only taken when consumed")
    }
}

impl<T> DerefMut for Quiet<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.as_mut().expect("only taken when consumed")
    }
}

impl<T> Drop for Quiet<T> {
    fn drop(&mut self) {
        let value = self.0.take();
        quietly(|| drop(value));
    }
}

pub(super) fn quietly(f: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(f));
}

#[cfg(test)]
mod tests {
    use super::*;
    use odbc_api::handles::CDataMut;

    #[test]
    fn only_fetched_rows_can_have_failed() {
        let desc = BufferDesc::I64 { nullable: true };
        let mut rows = RowSet::new(3, [desc]).unwrap();
        rows.statuses[2] = 5; // SQL_ROW_ERROR
        *rows.mut_num_fetch_rows() = 2;
        assert!(!rows.has_failed_row());
        *rows.mut_num_fetch_rows() = 3;
        assert!(rows.has_failed_row());
    }

    #[test]
    fn invalid_fetch_counts_cannot_reuse_or_overrun_the_buffer() {
        let desc = BufferDesc::I64 { nullable: true };
        let mut rows = RowSet::new(1, [desc]).unwrap();
        for count in [2, 0] {
            *rows.mut_num_fetch_rows() = count;
            assert!(rows.has_failed_row());
        }
    }

    #[test]
    fn deleted_or_missing_rows_must_not_reuse_previous_values() {
        let desc = BufferDesc::I64 { nullable: true };
        let mut rows = RowSet::new(1, [desc]).unwrap();
        *rows.mut_num_fetch_rows() = 1;
        for status in [1, 3, 5, u16::MAX] {
            // SQL_ROW_DELETED, SQL_ROW_NOROW, SQL_ROW_ERROR
            rows.statuses[0] = status;
            assert!(rows.has_failed_row(), "status {status}");
        }
    }

    #[test]
    fn a_warning_can_mean_fractional_truncation() {
        let mut rows = RowSet::new(1, [BufferDesc::I64 { nullable: true }]).unwrap();
        *rows.mut_num_fetch_rows() = 1;
        rows.statuses[0] = 6; // SQL_ROW_SUCCESS_WITH_INFO, for example 01S07
        assert!(rows.has_failed_row());
    }

    #[test]
    fn fixed_values_must_fill_the_target_type() {
        let mut rows = RowSet::new(1, [BufferDesc::I64 { nullable: true }]).unwrap();
        *rows.mut_num_fetch_rows() = 1;
        for len in [NULL_DATA, 8, 4, -4, 9] {
            // SAFETY: Simulate the driver filling the one indicator slot just allocated.
            unsafe { *rows.columns[0].mut_indicator_ptr() = len };
            assert_eq!(
                rows.find_truncation().is_none(),
                matches!(len, NULL_DATA | 8)
            );
        }
    }

    #[test]
    fn wide_text_requires_complete_code_units_within_the_bound_buffer() {
        let mut rows = RowSet::new(1, [BufferDesc::WText { max_str_len: 2 }]).unwrap();
        *rows.mut_num_fetch_rows() = 1;
        for len in [NULL_DATA, 0, 2, 4, 3, 6, -4, -7] {
            // SAFETY: Simulate the driver filling the one indicator slot just allocated.
            unsafe { *rows.columns[0].mut_indicator_ptr() = len };
            assert_eq!(
                rows.find_truncation().is_none(),
                matches!(len, NULL_DATA | 0 | 2 | 4)
            );
        }
    }

    #[test]
    fn failing_to_close_does_not_panic() {
        struct Broken;
        impl Drop for Broken {
            fn drop(&mut self) {
                panic!("cannot close");
            }
        }
        drop(Quiet::new(Broken));
    }
}
