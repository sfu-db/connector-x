//! A reader for the output of `COPY ... TO STDOUT (FORMAT binary)`.
//!
//! `tokio_postgres::binary_copy` returns every row as its own `BinaryCopyOutRow`, with a newly
//! allocated `Vec` of field ranges, and checks the column type again on every `try_get`. For wide
//! scans that cost about as much client CPU as decoding the values (#1247). This reader instead
//! copies the stream into one reused buffer and indexes the fields of a whole batch of rows in one
//! reused table, so reading a batch allocates nothing once the buffers have grown.
//!
//! Format: <https://www.postgresql.org/docs/current/sql-copy.html#id-1.9.3.55.9.4>

use std::cmp::Ordering;
use std::io::BufRead;

use anyhow::anyhow;

use super::typesystem::NumericParams;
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

    /// A `numeric(p, s)` value and a NULL in one row: the field length of `-1` is what makes
    /// the NULL, and the decoder only ever sees the bytes of a value.
    #[test]
    fn reads_a_scaled_numeric_next_to_a_null() {
        // ndigits 2, weight 0, positive, dscale 2, digits 12 and 3400: the value 12.34.
        let value = [0, 2, 0, 0, 0, 0, 0, 2, 0, 12, 0x0d, 0x48];
        let data = stream(&[vec![Some(&value), None]]);
        let mut copy = BinaryCopyReader::new(&data[..], 2);
        assert_eq!(copy.next_batch(32).unwrap(), 1);
        let params = NumericParams {
            precision: 10,
            scale: 2,
        };
        assert_eq!(
            decode_numeric_ps(copy.value(0, 0).unwrap(), params),
            Ok(1234)
        );
        assert!(copy.value(0, 1).is_none());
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

/// Why a binary NUMERIC value is not a value of the declared `numeric(p, s)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScaledNumericError {
    /// `NaN`, `Infinity` or `-Infinity`.
    Special,
    /// It has a digit below the declared scale (it would have to be rounded), or more
    /// digits than the declared precision, or more than fit an `i128`.
    OutOfRange,
    /// Not the binary encoding of a NUMERIC value.
    Malformed,
}

const FRACTION_DIVISOR: [i128; 4] = [10_000, 1_000, 100, 10];
const RESIDUE_FACTOR: [i128; 4] = [1, 10, 100, 1_000];

/// Decode a binary NUMERIC value into the unscaled `i128` of a `numeric(p, s)` column: the
/// value times `10^s`. Nothing is rounded and there is no 28-digit limit, unlike
/// [`decode_numeric`]; a value that is not exactly a `numeric(p, s)` is an error.
///
/// The digits are base-10000 groups, and the value is `Σ digit[i] · 10000^(weight - i)`. With
/// `s = 4q + r`, group `i` holds `10000^(weight - i + q) · 10^r` after scaling, so the groups
/// up to `weight + q` form the integer part, the next one keeps its top `r` digits, and every
/// later group has to be zero. Postgres strips trailing zero groups, so the integer part can
/// end before `weight + q`: the groups it left out are zeros. The display scale in the header
/// plays no part: the digits alone give the value.
#[inline]
pub(crate) fn decode_numeric_ps(
    raw: &[u8],
    params: NumericParams,
) -> Result<i128, ScaledNumericError> {
    use ScaledNumericError::{Malformed, OutOfRange, Special};
    const NEGATIVE: u16 = 0x4000;
    const NAN: u16 = 0xC000;
    const PINFINITY: u16 = 0xD000;
    const NINFINITY: u16 = 0xF000;
    if raw.len() < 8 {
        return Err(Malformed);
    }
    let ndigits = u16::from_be_bytes([raw[0], raw[1]]) as usize;
    let weight = i16::from_be_bytes([raw[2], raw[3]]) as i32;
    let sign = u16::from_be_bytes([raw[4], raw[5]]);
    if matches!(sign, NAN | PINFINITY | NINFINITY) {
        return Err(Special);
    }
    if (sign != 0 && sign != NEGATIVE) || raw.len() != 8 + 2 * ndigits {
        return Err(Malformed);
    }

    let q = params.scale as i32 / 4;
    let r = usize::from(params.scale % 4);
    // Digit groups before this one end up in the integer part.
    let first_fractional = weight + q + 1;
    let (mut integer, mut fraction) = (0_i128, 0_i128);
    for i in 0..ndigits {
        let digit = i128::from(u16::from_be_bytes([raw[8 + 2 * i], raw[9 + 2 * i]]));
        if digit >= 10_000 {
            return Err(Malformed);
        }
        match (i as i32).cmp(&first_fractional) {
            Ordering::Less => {
                integer = integer
                    .checked_mul(10_000)
                    .and_then(|v| v.checked_add(digit))
                    .ok_or(OutOfRange)?;
            }
            Ordering::Equal => {
                let divisor = FRACTION_DIVISOR[r];
                if digit % divisor != 0 {
                    return Err(OutOfRange);
                }
                fraction = digit / divisor;
            }
            // A zero group beyond the scale contributes nothing, whatever its weight.
            Ordering::Greater if digit != 0 => return Err(OutOfRange),
            Ordering::Greater => {}
        }
    }
    for _ in ndigits as i32..first_fractional {
        integer = integer.checked_mul(10_000).ok_or(OutOfRange)?;
    }
    let mut unscaled = integer
        .checked_mul(RESIDUE_FACTOR[r])
        .and_then(|v| v.checked_add(fraction))
        .ok_or(OutOfRange)?;
    if params.precision <= 38 && unscaled.unsigned_abs() >= 10_u128.pow(u32::from(params.precision))
    {
        return Err(OutOfRange);
    }
    if sign == NEGATIVE {
        unscaled = unscaled.checked_neg().ok_or(OutOfRange)?;
    }
    Ok(unscaled)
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

#[cfg(test)]
mod scaled_numeric_tests {
    use super::{decode_numeric_ps, ScaledNumericError};
    use crate::sources::postgres::typesystem::NumericParams;
    use postgres::types::{ToSql, Type};
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn ps(precision: u8, scale: u8) -> NumericParams {
        NumericParams { precision, scale }
    }

    fn decode(raw: &[u8], params: NumericParams) -> i128 {
        decode_numeric_ps(raw, params).unwrap_or_else(|e| {
            panic!(
                "not a numeric({},{}) value: {e:?}",
                params.precision, params.scale
            )
        })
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

    /// The binary NUMERIC encoding of `s`, as Postgres would send it.
    fn encode(s: &str) -> Vec<u8> {
        let mut buf = bytes::BytesMut::new();
        Decimal::from_str(s)
            .unwrap()
            .to_sql(&Type::NUMERIC, &mut buf)
            .unwrap();
        buf.to_vec()
    }

    /// Sign, weight, digit groups and the declared scale give the unscaled value.
    #[test]
    fn decodes_digits_at_the_declared_scale() {
        // 12.34 is the groups 12 and 3400; 0.1234 is one group of weight -1.
        assert_eq!(decode(&numeric(2, 0, 0, 2, &[12, 3400]), ps(10, 2)), 1234);
        assert_eq!(
            decode(&numeric(2, 0, 0x4000, 2, &[12, 3400]), ps(10, 2)),
            -1234
        );
        assert_eq!(decode(&numeric(1, -1, 0, 4, &[1234]), ps(10, 4)), 1234);
        // 12345678.91
        assert_eq!(
            decode(&numeric(3, 1, 0, 2, &[1234, 5678, 9100]), ps(10, 2)),
            1_234_567_891_i128
        );
        // A scale that is not a multiple of four keeps the top digits of the next group:
        // 1.5 at scale 2 is 150.
        assert_eq!(decode(&numeric(2, 0, 0, 2, &[1, 5000]), ps(10, 2)), 150);
        // 1e-5 is 1000 · 10000^-2, at scale 5.
        assert_eq!(decode(&numeric(1, -2, 0, 5, &[1000]), ps(10, 5)), 1);
        // The largest value of a numeric(4, 2) column.
        assert_eq!(decode(&numeric(2, 0, 0, 2, &[99, 9900]), ps(4, 2)), 9999);
    }

    #[test]
    fn zero_and_its_sign() {
        assert_eq!(decode(&numeric(0, 0, 0, 2, &[]), ps(10, 2)), 0);
        assert_eq!(decode(&numeric(1, 0, 0x4000, 2, &[0]), ps(10, 2)), 0);
        assert_eq!(decode(&numeric(0, 0, 0x4000, 2, &[]), ps(10, 2)), 0);
    }

    /// Leading and trailing zero groups change neither the value nor the range checks.
    #[test]
    fn zero_groups_are_ignored() {
        assert_eq!(decode(&numeric(3, 2, 0, 0, &[0, 0, 1]), ps(10, 0)), 1);
        assert_eq!(
            decode(&numeric(3, 2, 0, 2, &[12, 0, 0]), ps(12, 2)),
            120_000_000_000_i128
        );
        // A zero group with the largest and the smallest weight there is. Postgres never
        // sends one (zero has no digits); `decode_numeric` leaves both to rust_decimal,
        // which rejects the first and returns 0 for the second.
        assert_eq!(decode(&numeric(1, i16::MAX, 0, 0, &[0]), ps(10, 0)), 0);
        assert_eq!(decode(&numeric(1, i16::MIN, 0, 0, &[0]), ps(10, 0)), 0);
        assert_eq!(
            decode_numeric_ps(&numeric(1, i16::MIN, 0, 0, &[1]), ps(10, 0)),
            Err(ScaledNumericError::OutOfRange)
        );
    }

    /// The display scale in the header is not the value: the digits are. A header scale
    /// above the declared one is fine as long as no digit falls below the declared scale.
    #[test]
    fn header_scale_may_differ_from_the_declared_scale() {
        // 1.5000 sent with dscale 4, read as numeric(10, 2).
        assert_eq!(decode(&numeric(2, 0, 0, 4, &[1, 5000]), ps(10, 2)), 150);
        // 1.5 sent with dscale 1, read as numeric(10, 2): padded with a zero.
        assert_eq!(decode(&numeric(2, 0, 0, 1, &[1, 5000]), ps(10, 2)), 150);
        // 1.5001 does not fit scale 2.
        assert_eq!(
            decode_numeric_ps(&numeric(2, 0, 0, 4, &[1, 5001]), ps(10, 2)),
            Err(ScaledNumericError::OutOfRange)
        );
    }

    /// 38 significant digits fill an `i128` exactly, at any scale.
    #[test]
    fn keeps_38_significant_digits() {
        let nines = [9999u16; 9];
        let mut groups = vec![99];
        groups.extend(nines);
        assert_eq!(
            decode(&numeric(10, 9, 0, 0, &groups), ps(38, 0)),
            10_i128.pow(38) - 1
        );
        assert_eq!(
            decode(
                &numeric(
                    8,
                    7,
                    0x4000,
                    0,
                    &[12, 3456, 7890, 1234, 5678, 9012, 3456, 7890]
                ),
                ps(38, 0)
            ),
            -123_456_789_012_345_678_901_234_567_890_i128
        );
        assert_eq!(
            decode(
                &numeric(
                    10,
                    4,
                    0,
                    18,
                    &[12, 3456, 7890, 1234, 5678, 1234, 5678, 9012, 3456, 7800]
                ),
                ps(38, 18)
            ),
            123_456_789_012_345_678_123_456_789_012_345_678_i128
        );
        // 1e-38 is 100 · 10000^-10.
        assert_eq!(decode(&numeric(1, -10, 0, 38, &[100]), ps(38, 38)), 1);
    }

    /// The digits are the same ones `decode_numeric` reads, so the two decoders agree on
    /// every value that fits a `Decimal`.
    #[test]
    fn agrees_with_rust_decimal_on_wire_bytes() {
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
            "1e-20",
            "5000000000000",
        ] {
            let decimal = Decimal::from_str(s).unwrap();
            let params = ps(38, decimal.scale() as u8);
            assert_eq!(decode(&encode(s), params), decimal.mantissa(), "{s}");
            // ... and at a larger declared scale, padded with zeros.
            if decimal.scale() < 20 {
                let padded = ps(38, decimal.scale() as u8 + 3);
                assert_eq!(decode(&encode(s), padded), decimal.mantissa() * 1000, "{s}");
            }
        }
    }

    /// NaN and the infinities have no `Decimal128` counterpart.
    #[test]
    fn rejects_special_values() {
        for sign in [0xC000, 0xD000, 0xF000] {
            assert_eq!(
                decode_numeric_ps(&numeric(0, 0, sign, 0, &[]), ps(10, 2)),
                Err(ScaledNumericError::Special),
                "{sign:#06x}"
            );
        }
    }

    /// A value that is not exactly a `numeric(p, s)` is an error, never a rounded one.
    #[test]
    fn rejects_values_outside_the_declaration() {
        // 1234.56 has four integer digits; numeric(4, 2) has room for two.
        assert_eq!(
            decode_numeric_ps(&numeric(2, 0, 0, 2, &[1234, 5600]), ps(4, 2)),
            Err(ScaledNumericError::OutOfRange)
        );
        // 10^38 fits an i128, but not 38 digits.
        let mut groups = vec![0u16; 9];
        groups.insert(0, 100);
        assert_eq!(
            decode_numeric_ps(&numeric(10, 9, 0, 0, &groups), ps(38, 0)),
            Err(ScaledNumericError::OutOfRange)
        );
        // 39 nines do not fit an i128.
        let mut groups = vec![9999u16; 9];
        groups.insert(0, 999);
        assert_eq!(
            decode_numeric_ps(&numeric(10, 9, 0, 0, &groups), ps(38, 0)),
            Err(ScaledNumericError::OutOfRange)
        );
        // 0.001 in a column with scale 2 would have to be rounded.
        assert_eq!(
            decode_numeric_ps(&numeric(1, -1, 0, 3, &[10]), ps(10, 2)),
            Err(ScaledNumericError::OutOfRange)
        );
    }

    /// Postgres strips trailing zero groups, so the units group can be missing from the
    /// wire: the groups after the last one sent are zeros, not absent.
    #[test]
    fn pads_missing_zero_groups() {
        // 10000 and -10000 are the single group 1 of weight 1.
        assert_eq!(decode(&numeric(1, 1, 0, 0, &[1]), ps(10, 0)), 10_000);
        assert_eq!(decode(&numeric(1, 1, 0x4000, 0, &[1]), ps(10, 0)), -10_000);
        // 10000.00
        assert_eq!(decode(&numeric(1, 1, 0, 2, &[1]), ps(10, 2)), 1_000_000);
        // 12.0000
        assert_eq!(decode(&numeric(1, 0, 0, 4, &[12]), ps(10, 4)), 120_000);
        // 100000000: two groups missing. 100.000000 at scale 6.
        assert_eq!(decode(&numeric(1, 2, 0, 0, &[1]), ps(10, 0)), 100_000_000);
        assert_eq!(decode(&numeric(1, 0, 0, 6, &[100]), ps(10, 6)), 100_000_000);
    }

    /// A missing group is a factor of 10000 like any other: it goes through the range checks.
    #[test]
    fn missing_groups_cannot_hide_an_overflow() {
        assert_eq!(
            decode_numeric_ps(&numeric(1, i16::MAX, 0, 0, &[1]), ps(10, 0)),
            Err(ScaledNumericError::OutOfRange)
        );
        // 1 · 10000^9 = 10^36 fits numeric(38, 0); 10 · 10000^9 = 10^37 fits too;
        // 100 · 10000^9 = 10^38 does not.
        assert_eq!(
            decode(&numeric(1, 9, 0, 0, &[1]), ps(38, 0)),
            10_i128.pow(36)
        );
        assert_eq!(
            decode(&numeric(1, 9, 0, 0, &[10]), ps(38, 0)),
            10_i128.pow(37)
        );
        assert_eq!(
            decode_numeric_ps(&numeric(1, 9, 0, 0, &[100]), ps(38, 0)),
            Err(ScaledNumericError::OutOfRange)
        );
    }

    #[test]
    fn rejects_malformed_values() {
        use ScaledNumericError::Malformed;
        // A digit group is a base-10000 digit.
        assert_eq!(
            decode_numeric_ps(&numeric(1, 0, 0, 0, &[10_000]), ps(10, 0)),
            Err(Malformed)
        );
        assert_eq!(
            decode_numeric_ps(&numeric(2, 0, 0, 2, &[1, u16::MAX]), ps(10, 2)),
            Err(Malformed)
        );
        assert_eq!(
            decode_numeric_ps(&[0, 1], ps(10, 2)),
            Err(Malformed),
            "truncated header"
        );
        assert_eq!(decode_numeric_ps(&[], ps(10, 2)), Err(Malformed), "empty");
        // Two digits announced, one sent.
        assert_eq!(
            decode_numeric_ps(&numeric(2, 0, 0, 2, &[1]), ps(10, 2)),
            Err(Malformed)
        );
        assert_eq!(
            decode_numeric_ps(&numeric(0, 0, 0x8000, 0, &[]), ps(10, 2)),
            Err(Malformed)
        );
        // Text bytes where the binary format was expected.
        assert_eq!(decode_numeric_ps(b"12.34", ps(10, 2)), Err(Malformed));
    }
}
