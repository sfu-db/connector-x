//! Exact conversions of driver values. `None` means that the value cannot be represented.
use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use odbc_api::sys::{Date, Timestamp};

/// Parse decimal text as the mantissa of a `Decimal128(precision, scale)`, without rounding.
pub(super) fn parse_decimal(text: &[u8], precision: u8, scale: i8) -> Option<i128> {
    let text = text.trim_ascii();
    let (negative, digits) = match text.split_first()? {
        (b'-', rest) => (true, rest),
        (b'+', rest) => (false, rest),
        _ => (false, text),
    };
    let point = digits.iter().position(|b| *b == b'.');
    let (integer, mut fraction) = match point {
        Some(i) => (&digits[..i], &digits[i + 1..]),
        None => (digits, &[][..]),
    };
    if integer.is_empty() && fraction.is_empty() {
        return None;
    }
    while let Some((b'0', rest)) = fraction.split_last() {
        fraction = rest;
    }
    let scale = usize::try_from(scale).ok()?;
    let padding = scale.checked_sub(fraction.len())?;
    let mut mantissa = 0_i128;
    for digit in integer.iter().chain(fraction) {
        if !digit.is_ascii_digit() {
            return None;
        }
        mantissa = mantissa
            .checked_mul(10)?
            .checked_add(i128::from(digit - b'0'))?;
    }
    mantissa = mantissa.checked_mul(10_i128.checked_pow(padding as u32)?)?;
    if mantissa >= 10_i128.checked_pow(precision.into())? {
        return None;
    }
    Some(if negative { -mantissa } else { mantissa })
}

/// Parse an integer. Accepts a fraction of zeros, as some drivers return decimals for aggregates.
pub(super) fn parse_integer(text: &[u8]) -> Option<i64> {
    i64::try_from(parse_decimal(text, 38, 0)?).ok()
}

pub(super) fn parse_time(text: &[u8]) -> Option<NaiveTime> {
    let text = std::str::from_utf8(text).ok()?.trim();
    // Chrono discards digits beyond nanoseconds. Check the original fraction before parsing.
    if let Some((_, fraction)) = text.split_once('.') {
        if fraction.trim_end_matches('0').len() > 6 {
            return None;
        }
    }
    NaiveTime::parse_from_str(text, "%H:%M:%S%.f")
        .ok()
        // Leap seconds do not fit a time of day.
        .filter(|time| time.nanosecond() < 1_000_000_000)
}

pub(super) fn date(value: &Date) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(value.year.into(), value.month.into(), value.day.into())
}

pub(super) fn timestamp(value: &Timestamp) -> Option<NaiveDateTime> {
    if value.fraction >= 1_000_000_000 || !value.fraction.is_multiple_of(1000) {
        return None;
    }
    NaiveDate::from_ymd_opt(value.year.into(), value.month.into(), value.day.into())?
        .and_hms_nano_opt(
            value.hour.into(),
            value.minute.into(),
            value.second.into(),
            value.fraction,
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_keep_every_digit() {
        let nines = "9".repeat(38);
        assert_eq!(parse_decimal(nines.as_bytes(), 38, 0), nines.parse().ok());
        assert_eq!(parse_decimal(b"-0.1234", 4, 4), Some(-1234));
        assert_eq!(parse_decimal(b" .5 ", 3, 2), Some(50));
        assert_eq!(parse_decimal(b"+12.3400", 4, 2), Some(1234));
        assert_eq!(parse_decimal(b"0", 1, 0), Some(0));
        assert_eq!(parse_decimal(b"000123", 3, 0), Some(123));
        let smallest = format!("-0.{}1", "0".repeat(37));
        assert_eq!(parse_decimal(smallest.as_bytes(), 38, 38), Some(-1));
    }

    #[test]
    fn decimals_are_never_rounded_or_guessed() {
        for (text, precision, scale) in [
            ("1.23", 3, 1),
            ("100", 2, 0),
            ("10", 2, 1),
            ("999999999999999999999999999999999999999", 38, 0),
            ("NaN", 5, 2),
            ("1e3", 5, 0),
            ("1,5", 5, 1),
            ("", 5, 0),
            (".", 5, 0),
            ("-", 5, 0),
            ("--1", 5, 0),
        ] {
            assert_eq!(
                parse_decimal(text.as_bytes(), precision, scale),
                None,
                "{text}"
            );
        }
    }

    #[test]
    fn integers_are_exact() {
        assert_eq!(parse_integer(b"-9223372036854775808"), Some(i64::MIN));
        assert_eq!(parse_integer(b"9223372036854775808"), None);
        assert_eq!(parse_integer(b"5.000"), Some(5));
        assert_eq!(parse_integer(b"5.5"), None);
    }

    #[test]
    fn times_beyond_a_day_or_a_microsecond_are_rejected() {
        assert_eq!(
            parse_time(b"23:59:59.999999"),
            NaiveTime::from_hms_micro_opt(23, 59, 59, 999_999)
        );
        assert_eq!(
            parse_time(b"12:00:00.1234560000"),
            parse_time(b"12:00:00.123456")
        );
        for text in [
            "24:00:00",
            "-01:00:00",
            "23:59:60",
            "00:00:00.0000001",
            "12:00:00.1234560001",
        ] {
            assert_eq!(parse_time(text.as_bytes()), None, "{text}");
        }
        let value = Timestamp {
            year: 1969,
            month: 12,
            day: 31,
            hour: 23,
            minute: 59,
            second: 59,
            fraction: 999_999_000,
        };
        let micros = |v| timestamp(&v).map(|t| t.and_utc().timestamp_micros());
        assert_eq!(micros(value), Some(-1));
        assert_eq!(
            micros(Timestamp {
                fraction: 1,
                ..value
            }),
            None
        );
        assert_eq!(micros(Timestamp { month: 13, ..value }), None);
    }
}
