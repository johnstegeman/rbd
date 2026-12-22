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

/// The current time as an RFC 3339 UTC timestamp with millisecond precision.
pub fn now_rfc3339_millis() -> String {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    format_rfc3339_millis(since_epoch)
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
}
