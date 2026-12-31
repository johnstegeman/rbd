//! Text dates (§1.7 of the text-output design).
//!
//! `show` prints the UTC day; comments print a relative age. A timestamp that
//! does not parse is printed verbatim, so stored text is never lost.

/// The UTC day of an RFC 3339 timestamp as `YYYY-MM-DD`; verbatim when unparseable.
pub fn date_only(timestamp: &str) -> String {
    match rbd_core::parse_rfc3339_millis(timestamp) {
        Some(ms) => rbd_core::format_rfc3339_millis(ms)[..10].to_string(),
        None => timestamp.to_string(),
    }
}

/// The age of `timestamp` relative to `now_ms` (Unix milliseconds):
/// `just now`, `Nm ago`, `Nh ago`, `Nd ago`, then the UTC day from 30 days.
/// A timestamp that does not parse is printed verbatim.
pub fn relative(timestamp: &str, now_ms: u128) -> String {
    let Some(ms) = rbd_core::parse_rfc3339_millis(timestamp) else {
        return timestamp.to_string();
    };
    let elapsed = now_ms.saturating_sub(ms);
    if elapsed < 60_000 {
        "just now".to_string()
    } else if elapsed < 3_600_000 {
        format!("{}m ago", elapsed / 60_000)
    } else if elapsed < 86_400_000 {
        format!("{}h ago", elapsed / 3_600_000)
    } else if elapsed < 30 * 86_400_000 {
        format!("{}d ago", elapsed / 86_400_000)
    } else {
        date_only(timestamp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_only_is_the_utc_day() {
        assert_eq!(date_only("2026-12-31T09:15:00.000Z"), "2026-12-31");
        assert_eq!(date_only("garbage"), "garbage");
    }

    #[test]
    fn relative_walks_its_thresholds() {
        let t = "2026-12-31T09:15:00.000Z";
        let base = rbd_core::parse_rfc3339_millis(t).expect("parse");
        assert_eq!(relative(t, base + 30_000), "just now");
        assert_eq!(relative(t, base + 5 * 60_000), "5m ago");
        assert_eq!(relative(t, base + 3 * 3_600_000), "3h ago");
        assert_eq!(relative(t, base + 2 * 86_400_000), "2d ago");
        assert_eq!(relative(t, base + 40 * 86_400_000), "2026-12-31");
        assert_eq!(relative(t, base - 60_000), "just now");
        assert_eq!(relative("garbage", base), "garbage");
    }
}
