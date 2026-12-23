//! Keep the rows of a one-column `COPY ... WITH CSV` that hold NULL.

use std::io::{BufRead, Read, Result};

/// Reads the CSV Postgres sends, with `""` in place of each blank line.
///
/// Postgres writes NULL as nothing, so in a result with one column a NULL row is a blank line,
/// which the `csv` crate skips. Results with more columns have no blank lines, and are passed on
/// untouched.
pub struct CsvRows<R> {
    inner: R,
    one_column: bool,
    in_quotes: bool,
    line_start: bool,
    /// What is left to write of the `""` for a blank line.
    pending: &'static [u8],
}

impl<R: BufRead> CsvRows<R> {
    /// Wrap the CSV of a result with `ncols` columns.
    pub fn new(inner: R, ncols: usize) -> Self {
        Self {
            inner,
            one_column: ncols == 1,
            in_quotes: false,
            line_start: true,
            pending: b"",
        }
    }
}

impl<R: BufRead> Read for CsvRows<R> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if !self.one_column {
            return self.inner.read(buf);
        }
        let input = self.inner.fill_buf()?;
        let (mut read, mut written) = (0, 0);
        while written < buf.len() {
            if let Some((&byte, rest)) = self.pending.split_first() {
                buf[written] = byte;
                written += 1;
                self.pending = rest;
                continue;
            }
            let Some(&byte) = input.get(read) else {
                break;
            };
            if byte == b'\n' && self.line_start {
                self.pending = b"\"\"";
                self.line_start = false;
                continue;
            }
            // A quote inside a quoted value is doubled, which leaves the state as it was.
            self.in_quotes ^= byte == b'"';
            self.line_start = byte == b'\n' && !self.in_quotes;
            buf[written] = byte;
            read += 1;
            written += 1;
        }
        self.inner.consume(read);
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::CsvRows;
    use std::io::{BufReader, Read};

    #[test]
    fn fills_blank_lines_whatever_the_buffer_sizes() {
        for (csv, expected) in [
            ("", ""),
            ("\n", "\"\"\n"),
            ("\n\na\n\n", "\"\"\n\"\"\na\n\"\"\n"),
            ("\"\"\n\n", "\"\"\n\"\"\n"),
            ("\"a\n\n\"\"\n\nb\"\n\nc\n", "\"a\n\n\"\"\n\nb\"\n\"\"\nc\n"),
        ] {
            for input_size in 1..8 {
                for output_size in 1..8 {
                    let input = BufReader::with_capacity(input_size, csv.as_bytes());
                    let mut rows = CsvRows::new(input, 1);
                    let (mut out, mut buf) = (vec![], vec![0; output_size]);
                    loop {
                        match rows.read(&mut buf).unwrap() {
                            0 => break,
                            n => out.extend_from_slice(&buf[..n]),
                        }
                    }
                    assert_eq!(String::from_utf8(out).unwrap(), expected);
                }
            }
        }
    }

    #[test]
    fn leaves_several_columns_alone() {
        let mut out = String::new();
        CsvRows::new("1,\n,\n".as_bytes(), 2)
            .read_to_string(&mut out)
            .unwrap();
        assert_eq!(out, "1,\n,\n");
    }
}
