//! Range partitioning on SQL Server `uniqueidentifier` columns (#443).
//!
//! SQL Server does not compare GUIDs the way they read. Writing a GUID as
//! `b0b1b2b3-b4b5-b6b7-b8b9-b10b11b12b13b14b15` (bytes in display order), it compares
//! `b10..b15` first, then `b8 b9`, then `b7 b6`, `b5 b4` and last `b3 b2 b1 b0`, each byte
//! unsigned. Mapping a GUID to the `u128` with its bytes in that order gives a key whose
//! integer order is SQL Server's order, so a `[MIN, MAX]` range can be split evenly in key
//! space and the split points turned back into GUID literals.

use anyhow::anyhow;
use uuid_old::Uuid;

/// Display-order byte positions, most significant first, in SQL Server's GUID ordering.
const SORT_ORDER: [usize; 16] = [10, 11, 12, 13, 14, 15, 8, 9, 7, 6, 5, 4, 3, 2, 1, 0];

/// The range of a partition column found by the MIN/MAX query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsSQLPartitionRange {
    /// An integer (or truncated float) column.
    Int(i64, i64),
    /// A `uniqueidentifier` column, as sort keys (see [`guid_sort_key`]).
    Guid(u128, u128),
}

/// The key of a GUID (bytes in display order) whose integer order is SQL Server's order.
pub fn guid_sort_key(bytes: &[u8; 16]) -> u128 {
    SORT_ORDER
        .iter()
        .fold(0u128, |key, &i| (key << 8) | u128::from(bytes[i]))
}

/// The GUID (bytes in display order) with sort key `key`; the inverse of [`guid_sort_key`].
pub fn guid_from_sort_key(key: u128) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    for (rank, &i) in SORT_ORDER.iter().enumerate() {
        bytes[i] = (key >> (8 * (15 - rank))) as u8;
    }
    bytes
}

/// Parse a GUID string (with or without braces) into its sort key.
pub fn parse_guid_key(s: &str) -> anyhow::Result<u128> {
    let trimmed = s.trim();
    let inner = trimmed
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(trimmed);
    let uuid = Uuid::parse_str(inner).map_err(|e| anyhow!("invalid GUID {s:?}: {e}"))?;
    Ok(guid_sort_key(uuid.as_bytes()))
}

/// The GUID literal (lowercase, hyphenated) of a sort key.
pub fn format_guid_key(key: u128) -> String {
    Uuid::from_bytes(guid_from_sort_key(key)).to_string()
}

/// `num + 1` sort keys splitting `[min, max]` into `num` ranges of (almost) equal width. The
/// first is `min` and the last `max`: range `i` is `[bounds[i], bounds[i + 1])`, except the
/// last, which includes `max`.
pub fn guid_split_bounds(min: u128, max: u128, num: usize) -> Vec<u128> {
    assert!(num > 0 && min <= max);
    let num = num as u128;
    let span = max - min;
    let (step, rem) = (span / num, span % num);
    // min + span * i / num, without overflowing: rem * i < num * num.
    (0..=num).map(|i| min + step * i + rem * i / num).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guid(s: &str) -> [u8; 16] {
        *Uuid::parse_str(s).unwrap().as_bytes()
    }

    #[test]
    fn sort_key_round_trips() {
        for s in [
            "00000000-0000-0000-0000-000000000000",
            "ffffffff-ffff-ffff-ffff-ffffffffffff",
            "86b494cc-96b2-11eb-9298-3e22fbb9fe9d",
            "01234567-89ab-cdef-0123-456789abcdef",
        ] {
            let key = parse_guid_key(s).unwrap();
            assert_eq!(format_guid_key(key), s);
            assert_eq!(guid_from_sort_key(guid_sort_key(&guid(s))), guid(s));
        }
        for key in [0, 1, u128::MAX, 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210] {
            assert_eq!(guid_sort_key(&guid_from_sort_key(key)), key);
        }
    }

    #[test]
    fn parses_braces_and_case_and_rejects_garbage() {
        let key = parse_guid_key("86b494cc-96b2-11eb-9298-3e22fbb9fe9d").unwrap();
        assert_eq!(
            parse_guid_key("{86B494CC-96B2-11EB-9298-3E22FBB9FE9D}").unwrap(),
            key
        );
        assert!(parse_guid_key("not-a-guid").is_err());
        assert!(parse_guid_key("").is_err());
    }

    /// A GUID with 0x01 in display byte `p` and zeros elsewhere.
    fn single_byte(p: usize) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        bytes[p] = 1;
        bytes
    }

    #[test]
    fn byte_significance_matches_sql_server() {
        // `SELECT p FROM (VALUES ...) ORDER BY CAST(g AS uniqueidentifier)` over the 16
        // GUIDs `single_byte(p)` returns this order on SQL Server 2025 (17.0.5075.4).
        let sql_server_order = [0, 1, 2, 3, 4, 5, 6, 7, 9, 8, 15, 14, 13, 12, 11, 10];
        let mut ours: Vec<usize> = (0..16).collect();
        ours.sort_by_key(|&p| guid_sort_key(&single_byte(p)));
        assert_eq!(ours, sql_server_order);
    }

    #[test]
    fn ordering_matches_sql_server() {
        // In SQL Server's ORDER BY order (checked on SQL Server 2025): bytes compare
        // unsigned, and the last group outweighs everything before it.
        let sorted = [
            "ff000000-0000-0000-0000-000000000000",
            "00000000-ffff-0000-0000-000000000000",
            "00000000-0000-ff00-0000-000000000000",
            "00000000-0000-00ff-0000-000000000000",
            "00000000-0000-0000-00ff-000000000000",
            "00000000-0000-0000-ff00-000000000000",
            "00000000-0000-0000-0000-000000000001",
            "00000000-0000-0000-0000-7f0000000000",
            "00000000-0000-0000-0000-800000000000",
            "c053bcd9-f35f-432b-9d8b-ffa043784915",
        ];
        let keys: Vec<u128> = sorted.iter().map(|s| parse_guid_key(s).unwrap()).collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]), "{keys:x?}");
    }

    #[test]
    fn splits_evenly_and_keeps_the_ends() {
        assert_eq!(guid_split_bounds(0, 100, 4), vec![0, 25, 50, 75, 100]);
        assert_eq!(guid_split_bounds(10, 10, 3), vec![10, 10, 10, 10]);
        assert_eq!(guid_split_bounds(0, 10, 3), vec![0, 3, 6, 10]);
        assert_eq!(guid_split_bounds(5, 9, 1), vec![5, 9]);

        let full = guid_split_bounds(0, u128::MAX, 4);
        assert_eq!(full.len(), 5);
        assert_eq!(full[0], 0);
        assert_eq!(full[2], u128::MAX / 2);
        assert_eq!(full[4], u128::MAX);
        let widths: Vec<u128> = full.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(widths.iter().all(|&w| w.abs_diff(widths[0]) <= 1));

        let bounds = guid_split_bounds(u128::MAX - 7, u128::MAX, 7);
        assert!(bounds.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(*bounds.last().unwrap(), u128::MAX);
    }
}
