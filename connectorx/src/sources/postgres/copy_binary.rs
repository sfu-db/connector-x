//! A reader for the output of `COPY ... TO STDOUT (FORMAT binary)`.
//!
//! `tokio_postgres::binary_copy` returns every row as its own `BinaryCopyOutRow`, with a newly
//! allocated `Vec` of field ranges, and checks the column type again on every `try_get`. For wide
//! scans that cost about as much client CPU as decoding the values (#1247). This reader instead
//! copies the stream into one reused buffer and indexes the fields of a whole batch of rows in one
//! reused table, so reading a batch allocates nothing once the buffers have grown.
//!
//! Format: <https://www.postgresql.org/docs/current/sql-copy.html#id-1.9.3.55.9.4>

use std::io::BufRead;

use anyhow::anyhow;

use super::PostgresSourceError;

const MAGIC: &[u8] = b"PGCOPY\n\xff\r\n\0";
/// Signature, flags field and header extension length.
const HEADER_LEN: usize = MAGIC.len() + 4 + 4;
/// Bit 16 of the flags field: every row starts with the row's OID.
const HAS_OIDS: u32 = 1 << 16;
/// Marks a NULL value, where a field would otherwise start with its length.
const NULL_LEN: i32 = -1;

/// Where a field's bytes start in the buffer, and how many there are (`NULL_LEN` for NULL).
#[derive(Clone, Copy, Debug)]
struct Field {
    start: usize,
    len: i32,
}

enum Parsed {
    /// A whole row was indexed; the next one starts at this position.
    Row(usize),
    /// The end-of-data marker; nothing follows it.
    Trailer,
    /// The buffer ends inside the row: more data is needed.
    Incomplete,
}

/// Reads a binary COPY stream batch by batch.
pub struct BinaryCopyReader<R> {
    reader: R,
    ncols: usize,
    /// Bytes read from the stream. Starts with the rows of the current batch, then holds the
    /// beginning of the next row, if a read ended inside one.
    buf: Vec<u8>,
    /// Where the first byte not yet indexed starts in `buf`.
    pos: usize,
    /// `ncols` fields for each row of the current batch.
    fields: Vec<Field>,
    nrows: usize,
    header_read: bool,
    /// The end-of-data marker was read.
    finished: bool,
}

impl<R: BufRead> BinaryCopyReader<R> {
    /// Read the rows of a stream with `ncols` columns.
    pub fn new(reader: R, ncols: usize) -> Self {
        Self {
            reader,
            ncols,
            buf: Vec::new(),
            pos: 0,
            fields: Vec::new(),
            nrows: 0,
            header_read: false,
            finished: false,
        }
    }

    /// Replace the current batch with up to `max_rows` further rows, and return how many there
    /// are. Fewer than `max_rows` (including 0) only once the stream has ended.
    pub fn next_batch(&mut self, max_rows: usize) -> Result<usize, PostgresSourceError> {
        // The previous batch's rows are no longer referenced: keep only the unread tail.
        self.buf.drain(..self.pos);
        self.pos = 0;
        self.fields.clear();
        self.nrows = 0;

        while !self.header_read {
            if self.buf.len() >= HEADER_LEN {
                self.read_header()?;
            } else if !self.fill()? {
                return Err(truncated());
            }
        }

        while self.nrows < max_rows && !self.finished {
            match self.parse_row()? {
                Parsed::Row(next) => {
                    self.pos = next;
                    self.nrows += 1;
                }
                Parsed::Trailer => self.finished = true,
                Parsed::Incomplete => {
                    if !self.fill()? {
                        return Err(truncated());
                    }
                }
            }
        }
        Ok(self.nrows)
    }

    /// Whether the end-of-data marker was read: no batch after the current one has rows.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// The raw bytes of a value in the current batch, or `None` for NULL.
    #[inline]
    pub fn value(&self, row: usize, col: usize) -> Option<&[u8]> {
        let field = self.fields[row * self.ncols + col];
        if field.len == NULL_LEN {
            None
        } else {
            Some(&self.buf[field.start..field.start + field.len as usize])
        }
    }

    /// Append the next piece of the stream to the buffer. Returns false at the end of the stream.
    fn fill(&mut self) -> Result<bool, PostgresSourceError> {
        let chunk = self.reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(false);
        }
        let n = chunk.len();
        self.buf.extend_from_slice(chunk);
        self.reader.consume(n);
        Ok(true)
    }

    fn read_header(&mut self) -> Result<(), PostgresSourceError> {
        if !self.buf.starts_with(MAGIC) {
            return Err(anyhow!("invalid binary COPY signature").into());
        }
        let flags = read_u32(&self.buf, MAGIC.len());
        if flags & HAS_OIDS != 0 {
            return Err(anyhow!("binary COPY output with OIDs is not supported").into());
        }
        let extension = read_u32(&self.buf, MAGIC.len() + 4) as usize;
        if self.buf.len() < HEADER_LEN + extension {
            // Wait for the whole extension area; `next_batch` calls this again after reading.
            if !self.fill()? {
                return Err(truncated());
            }
            return Ok(());
        }
        self.pos = HEADER_LEN + extension;
        self.header_read = true;
        Ok(())
    }

    /// Index the row starting at `self.pos`, if the buffer holds all of it.
    #[inline]
    fn parse_row(&mut self) -> Result<Parsed, PostgresSourceError> {
        let buf = &self.buf[..];
        let mut p = self.pos;
        if buf.len() < p + 2 {
            return Ok(Parsed::Incomplete);
        }
        let count = i16::from_be_bytes([buf[p], buf[p + 1]]);
        p += 2;
        if count == -1 {
            return Ok(Parsed::Trailer);
        }
        if count as usize != self.ncols {
            return Err(anyhow!(
                "binary COPY row has {count} values, expected {}",
                self.ncols
            )
            .into());
        }

        let first = self.fields.len();
        for _ in 0..self.ncols {
            if buf.len() < p + 4 {
                self.fields.truncate(first);
                return Ok(Parsed::Incomplete);
            }
            let len = read_u32(buf, p) as i32;
            p += 4;
            if len == NULL_LEN {
                self.fields.push(Field { start: p, len });
                continue;
            }
            if len < 0 {
                return Err(anyhow!("invalid binary COPY field length {len}").into());
            }
            if buf.len() < p + len as usize {
                self.fields.truncate(first);
                return Ok(Parsed::Incomplete);
            }
            self.fields.push(Field { start: p, len });
            p += len as usize;
        }
        Ok(Parsed::Row(p))
    }
}

#[inline]
fn read_u32(buf: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]])
}

fn truncated() -> PostgresSourceError {
    anyhow!("binary COPY output ended before its end-of-data marker").into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read};

    /// A binary COPY stream of `rows`, where `None` is NULL.
    fn stream(rows: &[Vec<Option<&[u8]>>]) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(0u32.to_be_bytes());
        out.extend(4u32.to_be_bytes()); // a header extension, which must be skipped
        out.extend(b"ext!");
        for row in rows {
            out.extend((row.len() as i16).to_be_bytes());
            for value in row {
                match value {
                    Some(v) => {
                        out.extend((v.len() as i32).to_be_bytes());
                        out.extend(*v);
                    }
                    None => out.extend(NULL_LEN.to_be_bytes()),
                }
            }
        }
        out.extend((-1i16).to_be_bytes());
        out
    }

    /// Serves `data` `size` bytes at a time, like a COPY stream split at arbitrary points.
    struct Chunked<'a> {
        data: &'a [u8],
        size: usize,
    }

    impl Read for Chunked<'_> {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let n = self.size.min(out.len()).min(self.data.len());
            out[..n].copy_from_slice(&self.data[..n]);
            self.data = &self.data[n..];
            Ok(n)
        }
    }

    fn read_all(data: &[u8], chunk: usize, batch: usize) -> Vec<Vec<Option<Vec<u8>>>> {
        let reader = BufReader::with_capacity(chunk, Chunked { data, size: chunk });
        let mut copy = BinaryCopyReader::new(reader, 3);
        let mut rows = vec![];
        loop {
            let n = copy.next_batch(batch).unwrap();
            assert!(
                n == batch || copy.is_finished(),
                "short batch before the end"
            );
            for r in 0..n {
                rows.push(
                    (0..3)
                        .map(|c| copy.value(r, c).map(<[u8]>::to_vec))
                        .collect(),
                );
            }
            if copy.is_finished() {
                assert_eq!(copy.next_batch(batch).unwrap(), 0);
                return rows;
            }
        }
    }

    #[test]
    fn reads_rows_in_batches_whatever_the_chunk_size() {
        let rows: Vec<Vec<Option<&[u8]>>> = (0..10u8)
            .map(|i| {
                vec![
                    Some(&b"abcdefghij"[..i as usize]), // includes empty values
                    if i % 3 == 0 { None } else { Some(&b"xy"[..]) },
                    Some(&b"0123456789"[i as usize..]),
                ]
            })
            .collect();
        let data = stream(&rows);
        let expected: Vec<Vec<Option<Vec<u8>>>> = rows
            .iter()
            .map(|r| r.iter().map(|v| v.map(<[u8]>::to_vec)).collect())
            .collect();
        for chunk in [1, 2, 3, 7, 19, 64, 4096] {
            for batch in [1, 3, 4, 10, 32] {
                assert_eq!(
                    read_all(&data, chunk, batch),
                    expected,
                    "chunk {chunk}, batch {batch}"
                );
            }
        }
    }

    #[test]
    fn reads_an_empty_result() {
        assert!(read_all(&stream(&[]), 5, 32).is_empty());
    }

    #[test]
    fn rejects_a_stream_without_end_marker() {
        let mut data = stream(&[vec![Some(b"a"), None, Some(b"b")]]);
        data.truncate(data.len() - 3); // cut inside the row
        let mut copy = BinaryCopyReader::new(&data[..], 3);
        let err = copy.next_batch(32).unwrap_err().to_string();
        assert!(err.contains("ended before"), "{err}");
    }

    #[test]
    fn rejects_a_wrong_column_count() {
        let data = stream(&[vec![Some(b"a"), None]]);
        let mut copy = BinaryCopyReader::new(&data[..], 3);
        let err = copy.next_batch(32).unwrap_err().to_string();
        assert!(err.contains("has 2 values, expected 3"), "{err}");
    }

    #[test]
    fn rejects_a_bad_signature() {
        let mut data = stream(&[]);
        data[0] = b'X';
        let mut copy = BinaryCopyReader::new(&data[..], 3);
        let err = copy.next_batch(32).unwrap_err().to_string();
        assert!(err.contains("signature"), "{err}");
    }
}

/// Decode a binary NUMERIC value with integer arithmetic.
///
/// `rust_decimal`'s `FromSql` allocates several `Vec`s per value and divides once per group of
/// four fractional digits, which made NUMERIC columns 3× as costly to read as in DuckDB (#1247).
/// Returns `None` when the value can't be represented exactly this way (NaN or infinity, more
/// than 28 decimal places, or a mantissa over 96 bits); the caller then falls back to
/// `rust_decimal`, so the result is always the same as its.
#[inline]
pub(crate) fn decode_numeric(raw: &[u8]) -> Option<rust_decimal::Decimal> {
    const NEGATIVE: u16 = 0x4000;
    const MAX_SCALE: u32 = 28;
    const MAX_MANTISSA: i128 = (1 << 96) - 1;
    if raw.len() < 8 {
        return None;
    }
    let ndigits = u16::from_be_bytes([raw[0], raw[1]]) as usize;
    let weight = i16::from_be_bytes([raw[2], raw[3]]) as i32;
    let sign = u16::from_be_bytes([raw[4], raw[5]]);
    let scale = u16::from_be_bytes([raw[6], raw[7]]) as u32;
    if (sign != 0 && sign != NEGATIVE) || scale > MAX_SCALE || raw.len() != 8 + 2 * ndigits {
        return None;
    }
    // value = Σ digit[i] · 10000^(weight - i); the mantissa is value · 10^scale.
    let mut mantissa: i128 = 0;
    for i in 0..ndigits {
        let digit = u16::from_be_bytes([raw[8 + 2 * i], raw[9 + 2 * i]]) as i128;
        let exp = 4 * (weight - i as i32) + scale as i32;
        let term = if exp >= 0 {
            digit.checked_mul(10i128.checked_pow(exp as u32)?)?
        } else {
            let div = 10i128.checked_pow((-exp) as u32)?;
            if digit % div != 0 {
                return None; // digits beyond the display scale: let rust_decimal round
            }
            digit / div
        };
        mantissa = mantissa.checked_add(term)?;
    }
    if mantissa > MAX_MANTISSA {
        return None;
    }
    if sign == NEGATIVE {
        mantissa = -mantissa;
    }
    Some(rust_decimal::Decimal::from_i128_with_scale(mantissa, scale))
}

#[cfg(test)]
mod numeric_tests {
    use super::decode_numeric;
    use postgres::types::{FromSql, ToSql, Type};
    use rust_decimal::Decimal;
    use std::str::FromStr;

    /// The binary NUMERIC encoding of `s`, as Postgres would send it.
    fn encode(s: &str) -> Vec<u8> {
        let mut buf = bytes::BytesMut::new();
        Decimal::from_str(s)
            .unwrap()
            .to_sql(&Type::NUMERIC, &mut buf)
            .unwrap();
        buf.to_vec()
    }

    fn numeric(ndigits: u16, weight: i16, sign: u16, scale: u16, digits: &[u16]) -> Vec<u8> {
        let mut out = vec![];
        for v in [ndigits, weight as u16, sign, scale] {
            out.extend(v.to_be_bytes());
        }
        for d in digits {
            out.extend(d.to_be_bytes());
        }
        out
    }

    #[test]
    fn matches_rust_decimal() {
        for s in [
            "0",
            "0.00",
            "1",
            "-1",
            "12.34",
            "-12.34",
            "1234.5678",
            "0.0001",
            "-0.00000001",
            "10000",
            "100000000.5",
            "99999999999999.99",
            "123456789012345678901234567.8",
            "0.1234567890123456789012345678",
            "79228162514264337593543950335",
            "-79228162514264337593543950335",
            "3.14159265358979",
            "1e-20",
            "5000000000000",
        ] {
            let raw = encode(s);
            let fast = decode_numeric(&raw).unwrap_or_else(|| panic!("no fast path for {s}"));
            let slow = Decimal::from_sql(&Type::NUMERIC, &raw).unwrap();
            assert_eq!(fast, slow, "{s}");
            assert_eq!(fast.scale(), slow.scale(), "{s}");
            assert_eq!(fast.to_string(), slow.to_string(), "{s}");
        }
    }

    #[test]
    fn keeps_the_display_scale() {
        // 1.50 as numeric(10,2): one integer group, one fractional group of 5000, scale 2.
        let d = decode_numeric(&numeric(2, 0, 0, 2, &[1, 5000])).unwrap();
        assert_eq!((d.mantissa(), d.scale()), (150, 2));
        // Trailing zero groups beyond the digits: 10000 with scale 3.
        let d = decode_numeric(&numeric(1, 1, 0, 3, &[1])).unwrap();
        assert_eq!(d.to_string(), "10000.000");
    }

    #[test]
    fn falls_back_when_it_cannot_be_exact() {
        assert!(
            decode_numeric(&numeric(0, 0, 0xC000, 0, &[])).is_none(),
            "NaN"
        );
        assert!(
            decode_numeric(&numeric(0, 0, 0xD000, 0, &[])).is_none(),
            "Infinity"
        );
        assert!(
            decode_numeric(&numeric(1, 0, 0, 29, &[1])).is_none(),
            "scale above 28"
        );
        // A digit beyond the display scale (1.2345 sent with scale 2).
        assert!(decode_numeric(&numeric(2, 0, 0, 2, &[1, 2345])).is_none());
        // 2^96 does not fit rust_decimal's mantissa.
        assert!(decode_numeric(&encode_big("79228162514264337593543950336")).is_none());
        assert!(decode_numeric(&[0, 1]).is_none(), "truncated");
    }

    /// The encoding of an integer too large for `Decimal`, built by hand.
    fn encode_big(s: &str) -> Vec<u8> {
        let mut groups: Vec<u16> = vec![];
        let mut rest = s;
        while !rest.is_empty() {
            let cut = rest.len().saturating_sub(4);
            groups.insert(0, rest[cut..].parse().unwrap());
            rest = &rest[..cut];
        }
        numeric(groups.len() as u16, groups.len() as i16 - 1, 0, 0, &groups)
    }
}
