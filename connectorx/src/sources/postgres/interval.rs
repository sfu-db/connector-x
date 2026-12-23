//! Postgres `interval` values (#26).

use anyhow::anyhow;
use postgres::types::{FromSql, Type};
use std::fmt;
use std::str::FromStr;

const MICROS_PER_SECOND: i128 = 1_000_000;
const MICROS_PER_MINUTE: i128 = 60 * MICROS_PER_SECOND;
const MICROS_PER_HOUR: i128 = 60 * MICROS_PER_MINUTE;

/// A Postgres `interval`. As in Postgres, the three parts are kept apart, since a month has no
/// fixed number of days and a day no fixed number of hours. Each has its own sign.
///
/// `Display` writes the text Postgres does with its default `IntervalStyle`, e.g.
/// `1 year 2 mons -3 days +04:05:06.7`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PgInterval {
    /// Months, years included.
    pub months: i32,
    /// Days, weeks included.
    pub days: i32,
    /// Microseconds: the hours, minutes and seconds.
    pub microseconds: i64,
}

impl PgInterval {
    /// How Postgres 17 and later store `infinity`.
    pub const INFINITY: PgInterval = PgInterval {
        months: i32::MAX,
        days: i32::MAX,
        microseconds: i64::MAX,
    };
    /// How Postgres 17 and later store `-infinity`.
    pub const NEG_INFINITY: PgInterval = PgInterval {
        months: i32::MIN,
        days: i32::MIN,
        microseconds: i64::MIN,
    };
}

impl<'a> FromSql<'a> for PgInterval {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        // interval_send: microseconds, days, months, big-endian
        let raw: &[u8; 16] = raw
            .try_into()
            .map_err(|_| format!("invalid interval: {} bytes instead of 16", raw.len()))?;
        let value = i128::from_be_bytes(*raw);
        Ok(PgInterval {
            microseconds: (value >> 64) as i64,
            days: (value >> 32) as i32,
            months: value as i32,
        })
    }

    postgres::types::accepts!(INTERVAL);
}

impl fmt::Display for PgInterval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::INFINITY => return f.write_str("infinity"),
            Self::NEG_INFINITY => return f.write_str("-infinity"),
            _ => {}
        }
        let mut empty = true;
        // A positive part after a negative one gets an explicit sign.
        let mut after_negative = false;
        for (value, unit) in [
            (self.months / 12, "year"),
            (self.months % 12, "mon"),
            (self.days, "day"),
        ] {
            if value == 0 {
                continue;
            }
            let space = if empty { "" } else { " " };
            let sign = if after_negative && value > 0 { "+" } else { "" };
            let plural = if value == 1 { "" } else { "s" };
            write!(f, "{space}{sign}{value} {unit}{plural}")?;
            empty = false;
            after_negative = value < 0;
        }
        if self.microseconds != 0 || empty {
            let space = if empty { "" } else { " " };
            let sign = match (self.microseconds < 0, after_negative) {
                (true, _) => "-",
                (false, true) => "+",
                (false, false) => "",
            };
            let micros = i128::from(self.microseconds).abs();
            write!(
                f,
                "{space}{sign}{:02}:{:02}:{:02}",
                micros / MICROS_PER_HOUR,
                micros % MICROS_PER_HOUR / MICROS_PER_MINUTE,
                micros % MICROS_PER_MINUTE / MICROS_PER_SECOND
            )?;
            let fraction = micros % MICROS_PER_SECOND;
            if fraction != 0 {
                write!(f, ".{}", format!("{fraction:06}").trim_end_matches('0'))?;
            }
        }
        Ok(())
    }
}

/// Parses the text Postgres sends, in any `IntervalStyle`: `postgres` (the default),
/// `postgres_verbose`, `iso_8601` or `sql_standard`.
impl FromStr for PgInterval {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "infinity" => return Ok(Self::INFINITY),
            "-infinity" => return Ok(Self::NEG_INFINITY),
            _ => {}
        }
        let parts = match s.strip_prefix('P') {
            Some(iso) => parse_iso(iso),
            None => parse_words(s),
        };
        parts
            .and_then(Parts::into_interval)
            .ok_or_else(|| anyhow!("cannot parse the interval {s:?}"))
    }
}

/// The parts of an interval while parsing, wide enough not to overflow.
#[derive(Default)]
struct Parts {
    months: i128,
    days: i128,
    micros: i128,
}

impl Parts {
    fn into_interval(self) -> Option<PgInterval> {
        Some(PgInterval {
            months: self.months.try_into().ok()?,
            days: self.days.try_into().ok()?,
            microseconds: self.micros.try_into().ok()?,
        })
    }

    fn negated(self) -> Self {
        Parts {
            months: -self.months,
            days: -self.days,
            micros: -self.micros,
        }
    }

    /// Add `number` of `unit`; only seconds may have a fraction.
    fn add(&mut self, number: &str, unit: Unit) -> Option<()> {
        if let Unit::Second = unit {
            self.micros += parse_seconds(number)?;
            return Some(());
        }
        let n = i128::from(number.parse::<i64>().ok()?);
        match unit {
            Unit::Year => self.months += 12 * n,
            Unit::Month => self.months += n,
            Unit::Day => self.days += n,
            Unit::Hour => self.micros += n * MICROS_PER_HOUR,
            Unit::Minute => self.micros += n * MICROS_PER_MINUTE,
            Unit::Second => unreachable!("handled above"),
        }
        Some(())
    }
}

#[derive(Clone, Copy)]
enum Unit {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
}

/// Split off a sign: whether the number is negative, and the rest.
fn split_sign(s: &str) -> (Option<bool>, &str) {
    match s.as_bytes().first() {
        Some(b'-') => (Some(true), &s[1..]),
        Some(b'+') => (Some(false), &s[1..]),
        _ => (None, s),
    }
}

/// An unsigned whole number.
fn digits(s: &str) -> Option<i128> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<i64>().ok().map(i128::from)
}

/// Seconds with up to six decimals, as microseconds.
fn parse_seconds(s: &str) -> Option<i128> {
    let (negative, s) = split_sign(s);
    let (whole, fraction) = s.split_once('.').unwrap_or((s, "0"));
    if fraction.len() > 6 {
        return None;
    }
    let scale = 10_i128.pow(6 - fraction.len() as u32);
    let micros = digits(whole)? * MICROS_PER_SECOND + digits(fraction)? * scale;
    Some(if negative == Some(true) {
        -micros
    } else {
        micros
    })
}

/// `H:MM:SS[.ffffff]` without a sign, as microseconds.
fn parse_time(s: &str) -> Option<i128> {
    let mut fields = s.split(':');
    let hours = digits(fields.next()?)?;
    let minutes = digits(fields.next()?)?;
    let seconds = fields.next()?;
    if fields.next().is_some() || split_sign(seconds).0.is_some() {
        return None;
    }
    Some(hours * MICROS_PER_HOUR + minutes * MICROS_PER_MINUTE + parse_seconds(seconds)?)
}

/// `iso_8601` after its `P`, e.g. `1Y2M-3DT4H5M6.7S`.
fn parse_iso(s: &str) -> Option<Parts> {
    let mut parts = Parts::default();
    let mut in_time = false;
    let mut number_start = 0;
    for (i, c) in s.char_indices() {
        let unit = match (c, in_time) {
            ('0'..='9' | '.' | '-' | '+', _) => continue,
            ('T', false) if number_start == i => {
                in_time = true;
                number_start = i + 1;
                continue;
            }
            ('Y', false) => Unit::Year,
            ('M', false) => Unit::Month,
            ('D', false) => Unit::Day,
            ('H', true) => Unit::Hour,
            ('M', true) => Unit::Minute,
            ('S', true) => Unit::Second,
            _ => return None,
        };
        parts.add(&s[number_start..i], unit)?;
        number_start = i + 1;
    }
    (!s.is_empty() && number_start == s.len()).then_some(parts)
}

/// The styles made of words: `1 mon -3 days +04:05:06` (`postgres`), `@ 1 mon 4 hours ago`
/// (`postgres_verbose`) and `+1-2 -3 +4:05:06` (`sql_standard`).
fn parse_words(s: &str) -> Option<Parts> {
    let mut parts = Parts::default();
    let mut words = s.split_ascii_whitespace().peekable();
    if words.peek() == Some(&"@") {
        words.next();
    }
    words.peek()?;
    // The sign of the days also applies to a time without one: `-3 4:05:06` in `sql_standard`, and
    // `-3 days 04:05:06` on Vertica. Postgres never writes the latter: it always gives a positive
    // time after negative days a `+`.
    let mut days_negative = false;
    // Likewise, `-1 year 2 mons` is minus 14 months on Vertica. Postgres signs both.
    let mut years_negative = false;
    while let Some(word) = words.next() {
        let (sign, unsigned) = split_sign(word);
        if word == "ago" {
            return words.next().is_none().then(|| parts.negated());
        } else if unsigned.contains(':') {
            let micros = parse_time(unsigned)?;
            let negative = sign.unwrap_or(days_negative);
            parts.micros += if negative { -micros } else { micros };
        } else if let Some((years, months)) = unsigned.split_once('-') {
            let total = digits(years)? * 12 + digits(months)?;
            parts.months += if sign == Some(true) { -total } else { total };
        } else {
            let unit = match words.peek() {
                Some(unit) if unit.starts_with(|c: char| c.is_ascii_alphabetic()) => {
                    match unit.trim_end_matches('s') {
                        "year" => Unit::Year,
                        "mon" => Unit::Month,
                        "day" => Unit::Day,
                        "hour" => Unit::Hour,
                        "min" => Unit::Minute,
                        "sec" => Unit::Second,
                        _ => return None,
                    }
                }
                // `sql_standard` days have no unit; a lone `0` is the empty interval.
                next => {
                    if next.is_none() && digits(unsigned)? != 0 {
                        return None;
                    }
                    days_negative = sign == Some(true);
                    parts.add(word, Unit::Day)?;
                    continue;
                }
            };
            words.next();
            match unit {
                Unit::Year => years_negative = sign == Some(true),
                Unit::Month if years_negative && sign.is_none() => {
                    parts.months -= digits(unsigned)?;
                    continue;
                }
                Unit::Day => days_negative = sign == Some(true),
                _ => {}
            }
            parts.add(word, unit)?;
        }
    }
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::PgInterval;
    use postgres::types::{FromSql, Type};

    const HOUR: i64 = 3_600_000_000;

    fn iv(months: i32, days: i32, microseconds: i64) -> PgInterval {
        PgInterval {
            months,
            days,
            microseconds,
        }
    }

    /// Each value in the styles `postgres`, `postgres_verbose`, `iso_8601` and `sql_standard`,
    /// as PostgreSQL 17 prints them.
    #[test]
    fn parses_every_interval_style() {
        let t = 4 * HOUR + 5 * 60_000_000 + 6_700_000;
        let cases = [
            (
                iv(14, 3, t),
                [
                    "1 year 2 mons 3 days 04:05:06.7",
                    "@ 1 year 2 mons 3 days 4 hours 5 mins 6.7 secs",
                    "P1Y2M3DT4H5M6.7S",
                    "+1-2 +3 +4:05:06.7",
                ],
            ),
            (
                iv(14, -3, t),
                [
                    "1 year 2 mons -3 days +04:05:06.7",
                    "@ 1 year 2 mons -3 days 4 hours 5 mins 6.7 secs",
                    "P1Y2M-3DT4H5M6.7S",
                    "+1-2 -3 +4:05:06.7",
                ],
            ),
            (
                iv(0, -3, -t),
                [
                    "-3 days -04:05:06.7",
                    "@ 3 days 4 hours 5 mins 6.7 secs ago",
                    "P-3DT-4H-5M-6.7S",
                    "-3 4:05:06.7",
                ],
            ),
            (
                iv(-14, 0, 0),
                ["-1 years -2 mons", "@ 1 year 2 mons ago", "P-1Y-2M", "-1-2"],
            ),
            (iv(0, 0, 0), ["00:00:00", "@ 0", "PT0S", "0"]),
            (
                iv(0, 0, -500_000),
                ["-00:00:00.5", "@ 0.5 secs ago", "PT-0.5S", "-0:00:00.5"],
            ),
            (iv(0, 1, 0), ["1 day", "@ 1 day", "P1D", "1 0:00:00"]),
        ];
        for (expected, texts) in cases {
            for text in texts {
                assert_eq!(text.parse::<PgInterval>().unwrap(), expected, "{text}");
            }
            assert_eq!(expected.to_string(), texts[0]);
        }
    }

    /// Vertica writes the sign of a day-to-second interval once.
    #[test]
    fn parses_vertica_text() {
        for (text, expected) in [
            ("-1 day 02:00:00", iv(0, -1, -2 * HOUR)),
            ("1 day 02:00:00", iv(0, 1, 2 * HOUR)),
            ("90 mins", iv(0, 0, 3 * HOUR / 2)),
            ("-1 year 2 mons", iv(-14, 0, 0)),
        ] {
            assert_eq!(text.parse::<PgInterval>().unwrap(), expected, "{text}");
        }
    }

    #[test]
    fn rejects_other_text() {
        for bad in [
            "",
            "@",
            "x",
            "3",
            "1 fortnight",
            "1:2",
            "1:2:3:4",
            "1:2:-3",
            "P",
            "P1",
            "P1H",
            "PT1D",
            "ago 1 day",
            "1 day ago 2",
            "1.5 days",
            "0.1234567 secs",
            "99999999999 days",
            "9999999999999:00:00",
        ] {
            assert!(bad.parse::<PgInterval>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reads_the_binary_format() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&(-HOUR).to_be_bytes());
        raw.extend_from_slice(&3_i32.to_be_bytes());
        raw.extend_from_slice(&(-14_i32).to_be_bytes());
        assert!(PgInterval::accepts(&Type::INTERVAL));
        assert!(!PgInterval::accepts(&Type::TIME));
        assert_eq!(
            PgInterval::from_sql(&Type::INTERVAL, &raw).unwrap(),
            iv(-14, 3, -HOUR)
        );
        assert!(PgInterval::from_sql(&Type::INTERVAL, &raw[1..]).is_err());
    }

    #[test]
    fn extreme_and_infinite_values_round_trip() {
        for value in [
            iv(i32::MAX, i32::MAX, i64::MAX - 1),
            iv(i32::MIN, i32::MIN, i64::MIN + 1),
            PgInterval::INFINITY,
            PgInterval::NEG_INFINITY,
        ] {
            assert_eq!(value.to_string().parse::<PgInterval>().unwrap(), value);
        }
        assert_eq!(PgInterval::INFINITY.to_string(), "infinity");
        assert_eq!(PgInterval::NEG_INFINITY.to_string(), "-infinity");
    }
}
