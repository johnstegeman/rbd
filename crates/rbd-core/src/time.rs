//! Timestamps (implementation spec section 4): RFC 3339 UTC with millisecond
//! precision and fixed width, e.g. `2026-12-22T17:52:01.123Z`.

use std::time::{SystemTime, UNIX_EPOCH};

/// Format milliseconds since the Unix epoch as an RFC 3339 UTC timestamp with
/// millisecond precision and fixed width.
pub fn format_rfc3339_millis(unix_millis: u128) -> String {
    let millis_of_day = (unix_millis % 86_400_000) as u64;
    let days = (unix_millis / 86_400_000) as i64;
    let (year, month, day) = civil_from_days(days);
    let hour = millis_of_day / 3_600_000;
    let minute = (millis_of_day / 60_000) % 60;
    let second = (millis_of_day / 1_000) % 60;
    let milli = millis_of_day % 1_000;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

/// The current time as milliseconds since the Unix epoch.
pub fn now_unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

/// The current time as an RFC 3339 UTC timestamp with millisecond precision.
pub fn now_rfc3339_millis() -> String {
    format_rfc3339_millis(now_unix_millis())
}

/// Days since 1970-01-01 to a proleptic Gregorian (year, month, day), by
/// Howard Hinnant's `civil_from_days`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// The fields of the fixed `YYYY-MM-DDTHH:MM:SS` prefix of an RFC 3339
/// timestamp that both parsers read, already range-checked.
struct Stamp {
    year: i64,
    month: u32,
    day: u32,
    hour: u64,
    minute: u64,
    second: u64,
}

/// The value of the ASCII digits at `range` in `bytes`, folded by hand (no
/// UTF-8 conversion, so nothing to fail): `None` when the slice is short or
/// holds anything but a digit.
fn number(bytes: &[u8], range: std::ops::Range<usize>) -> Option<u64> {
    let digits = bytes.get(range)?;
    let mut value: u64 = 0;
    for &byte in digits {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u64::from(byte - b'0');
    }
    Some(value)
}

/// Parse and range-check the fixed `YYYY-MM-DDTHH:MM:SS` prefix both RFC 3339
/// parsers share: the four `-`/`:` separators at their fixed positions, the
/// digit fields, and the calendar and clock ranges. `None` when any of them
/// is wrong or `bytes` is shorter than 19 bytes. The separator at index 10
/// is the caller's check (`T`, or `t` for the general parser). `second_60`
/// says whether a leap second (60) is accepted: the general parser does, the
/// strict one rejects anything over 59.
fn stamp_prefix(bytes: &[u8], second_60: bool) -> Option<Stamp> {
    if bytes.len() < 19 {
        return None;
    }
    let separators = [(4, b'-'), (7, b'-'), (13, b':'), (16, b':')];
    if separators.iter().any(|&(index, byte)| bytes[index] != byte) {
        return None;
    }
    let year = number(bytes, 0..4)? as i64;
    let month = number(bytes, 5..7)? as u32;
    let day = number(bytes, 8..10)? as u32;
    let hour = number(bytes, 11..13)?;
    let minute = number(bytes, 14..16)?;
    let second = number(bytes, 17..19)?;
    let max_second = if second_60 { 60 } else { 59 };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > max_second
    {
        return None;
    }
    Some(Stamp {
        year,
        month,
        day,
        hour,
        minute,
        second,
    })
}

/// Parse a fixed-width RFC 3339 UTC timestamp with millisecond precision —
/// the exact shape [`format_rfc3339_millis`] writes — back to milliseconds
/// since the Unix epoch. `None` for anything else: no offset form, no space
/// separator, no fraction wider or narrower than three digits, no second 60.
pub fn parse_rfc3339_millis(text: &str) -> Option<u128> {
    let bytes = text.as_bytes();
    if bytes.len() != 24 {
        return None;
    }
    if bytes[10] != b'T' || bytes[19] != b'.' || bytes[23] != b'Z' {
        return None;
    }
    let stamp = stamp_prefix(bytes, false)?;
    let milli = number(bytes, 20..23)?;
    let days = days_from_civil(stamp.year, stamp.month, stamp.day);
    if days < 0 {
        return None;
    }
    let millis_of_day = ((stamp.hour * 60 + stamp.minute) * 60 + stamp.second) * 1_000 + milli;
    Some(days as u128 * 86_400_000 + millis_of_day as u128)
}

/// Parse a general RFC 3339 timestamp — any fraction width, and `Z` or `±HH:MM`
/// offset — to milliseconds since the Unix epoch in UTC. Fractions beyond
/// milliseconds are truncated, never rounded.
///
/// Deliberately looser than [`parse_rfc3339_millis`]: the `T` and `Z`
/// separators may be lowercase (`t`, `z`) and second 60 is accepted. `None`
/// for malformed input, a missing offset, a space instead of `T`, or any
/// instant before 1970-01-01.
pub fn parse_rfc3339_any_millis(text: &str) -> Option<u128> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || (bytes[10] != b'T' && bytes[10] != b't') {
        return None;
    }
    let stamp = stamp_prefix(bytes, true)?;
    let mut index = 19;
    let mut milli = 0u64;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let fraction_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        let digits = &bytes[fraction_start..index];
        if digits.is_empty() {
            return None;
        }
        // The place values of the at most three fraction digits that count.
        const WEIGHTS: [u64; 3] = [100, 10, 1];
        for (position, digit) in digits.iter().take(WEIGHTS.len()).enumerate() {
            milli += u64::from(digit - b'0') * WEIGHTS[position];
        }
    }
    let offset_byte = *bytes.get(index)?;
    let offset_seconds: i64 = match offset_byte {
        b'Z' | b'z' => {
            if index + 1 != bytes.len() {
                return None;
            }
            0
        }
        b'+' | b'-' => {
            if bytes.len() != index + 6 || bytes[index + 3] != b':' {
                return None;
            }
            let offset_hours = number(bytes, index + 1..index + 3)?;
            let offset_minutes = number(bytes, index + 4..index + 6)?;
            if offset_hours > 23 || offset_minutes > 59 {
                return None;
            }
            let sign = if offset_byte == b'-' { -1 } else { 1 };
            sign * (offset_hours as i64 * 3_600 + offset_minutes as i64 * 60)
        }
        _ => return None,
    };
    let days = days_from_civil(stamp.year, stamp.month, stamp.day);
    let time_of_day = ((stamp.hour * 60 + stamp.minute) * 60 + stamp.second) as i64;
    let seconds = days * 86_400 + time_of_day - offset_seconds;
    if seconds < 0 {
        return None;
    }
    Some(seconds as u128 * 1_000 + milli as u128)
}

/// Days since 1970-01-01 from a proleptic Gregorian (year, month, day), the
/// inverse of [`civil_from_days`] (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = (year - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_instants_with_fixed_millisecond_width() {
        assert_eq!(format_rfc3339_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            format_rfc3339_millis(1_762_432_321_001),
            "2025-11-06T12:32:01.001Z"
        );
        // A leap day and the end of a year.
        assert_eq!(
            format_rfc3339_millis(1_709_164_800_000),
            "2024-02-29T00:00:00.000Z"
        );
        assert_eq!(
            format_rfc3339_millis(1_735_689_599_999),
            "2024-12-31T23:59:59.999Z"
        );
    }

    #[test]
    fn every_formatted_timestamp_has_the_same_width() {
        for millis in [
            0u128,
            1,
            999,
            1_000,
            1_762_432_321_123,
            1_709_164_800_000,
            4_102_444_800_000, // 2100-01-01
        ] {
            let text = format_rfc3339_millis(millis);
            assert_eq!(text.len(), 24, "{text}");
            assert!(text.ends_with('Z'), "{text}");
            assert_eq!(&text[23..], "Z");
            assert_eq!(&text[19..20], ".");
        }
    }

    #[test]
    fn now_is_well_formed() {
        let now = now_rfc3339_millis();
        assert_eq!(now.len(), 24, "{now}");
        assert!(now.contains('T') && now.ends_with('Z'));
    }

    #[test]
    fn parses_every_formatted_timestamp_back_to_its_millis() {
        for millis in [
            0u128,
            1,
            999,
            1_000,
            1_762_432_321_123,
            1_709_164_800_000,
            4_102_448_800_000,
        ] {
            let text = format_rfc3339_millis(millis);
            assert_eq!(parse_rfc3339_millis(&text), Some(millis), "{text}");
        }
    }

    #[test]
    fn rejects_anything_but_the_fixed_width_shape() {
        for bad in [
            "",
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:00:00.000+00:00",
            "2026-01-01 00:00:00.000Z",
            "2026-13-01T00:00:00.000Z",
            "2026-01-00T00:00:00.000Z",
            "2026-01-01T24:00:00.000Z",
            "2026-01-01T00:60:00.000Z",
            "2026-01-01T00:00:60.000Z",
            "not-a-timestamp-at-allZ",
        ] {
            assert_eq!(parse_rfc3339_millis(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn parses_general_rfc3339_into_utc_milliseconds() {
        let utc = |text: &str| parse_rfc3339_any_millis(text).map(format_rfc3339_millis);
        assert_eq!(
            utc("2026-12-28T18:55:54Z").as_deref(),
            Some("2026-12-28T18:55:54.000Z")
        );
        assert_eq!(
            utc("2026-12-28T18:55:54.987654321Z").as_deref(),
            Some("2026-12-28T18:55:54.987Z")
        );
        assert_eq!(
            utc("2026-12-28T18:55:54.999999999Z").as_deref(),
            Some("2026-12-28T18:55:54.999Z")
        );
        assert_eq!(
            utc("2026-12-28T18:55:54.5Z").as_deref(),
            Some("2026-12-28T18:55:54.500Z")
        );
        assert_eq!(
            utc("2026-12-28T23:30:00-02:00").as_deref(),
            Some("2026-12-29T01:30:00.000Z")
        );
        assert_eq!(
            utc("2026-12-28T01:30:00+02:00").as_deref(),
            Some("2026-12-27T23:30:00.000Z")
        );
        assert_eq!(
            utc("2026-12-28T18:55:54.5-02:00").as_deref(),
            Some("2026-12-28T20:55:54.500Z")
        );
    }

    #[test]
    fn rejects_anything_that_is_not_a_complete_rfc3339_timestamp() {
        for bad in [
            "",
            "2026-12-28T18:55:54",
            "2026-12-28T18:55:54.5",
            "2026-12-28 18:55:54Z",
            "not-a-timestamp-at-allZ",
            "2026-13-01T00:00:00Z",
            "2026-12-28T18:55:54.XYZ",
            "2026-12-28T18:55:54.Z",
            "1969-12-31T23:59:59Z",
            "0001-01-01T00:00:00Z",
            "2026-12-28T18:55:54+24:00",
            "2026-12-28T18:55:54+02:60",
            "2026-12-28T18:55:54Zx",
            "2026-12-28T18:55:54+0200",
        ] {
            assert_eq!(parse_rfc3339_any_millis(bad), None, "{bad:?}");
        }
    }
}
