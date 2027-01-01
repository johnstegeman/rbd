//! The `stats` renderer (§4 of the text-output design).
//!
//! A terminal prints the headed blocks of counts (`ISSUES`, `FRONTIER`,
//! `BY TYPE`, `GATES`, `COMMENTS`, `MEMORIES`, `WISPS`), each block's labels
//! padded to the widest label in the block plus two spaces and separated by a
//! blank line; a pipe keeps today's `key: value` lines unchanged.

use rbd_core::Stats;

use super::ansi::{paint, Role};
use super::markdown::stored_for_output;
use super::style::Capabilities;
use super::width::display_width;

/// The stats as their lines.
pub fn render(stats: &Stats, caps: &Capabilities) -> Vec<String> {
    if caps.width.is_none() {
        return piped(stats);
    }
    let issues = &stats.issues;
    // by_type's types are stored strings; the terminal block reads them
    // largest count first, then by name.
    let mut by_type: Vec<(String, i64)> = stats
        .by_type
        .iter()
        .map(|(name, count)| (stored_for_output(name, caps), *count))
        .collect();
    by_type.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let blocks = [
        labelled_block(
            "ISSUES",
            &[
                ("open", issues.open),
                ("in_progress", issues.in_progress),
                ("blocked", issues.blocked),
                ("deferred", issues.deferred),
                ("closed", issues.closed),
                ("total", issues.total),
            ],
            caps,
        ),
        labelled_block(
            "FRONTIER",
            &[
                ("ready", stats.ready),
                ("blocked_by_reasons", stats.blocked_by_reasons),
            ],
            caps,
        ),
        if by_type.is_empty() {
            bare_block("BY TYPE", "(none)", caps)
        } else {
            let rows: Vec<(&str, i64)> = by_type
                .iter()
                .map(|(name, count)| (name.as_str(), *count))
                .collect();
            labelled_block("BY TYPE", &rows, caps)
        },
        labelled_block("GATES", &[("pending", stats.gates_pending)], caps),
        bare_block("COMMENTS", &stats.comments.to_string(), caps),
        bare_block("MEMORIES", &stats.memories.to_string(), caps),
        labelled_block(
            "WISPS",
            &[("open", stats.wisps.open), ("closed", stats.wisps.closed)],
            caps,
        ),
    ];
    let mut lines = Vec::new();
    for block in blocks {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(block);
    }
    lines
}

/// Today's `key: value` lines, byte for byte.
fn piped(stats: &Stats) -> Vec<String> {
    let issues = &stats.issues;
    let mut lines = vec![format!(
        "issues: open={} in_progress={} blocked={} deferred={} closed={} total={}",
        issues.open,
        issues.in_progress,
        issues.blocked,
        issues.deferred,
        issues.closed,
        issues.total
    )];
    lines.push(format!("ready: {}", stats.ready));
    lines.push(format!("blocked_by_reasons: {}", stats.blocked_by_reasons));
    let pairs: Vec<String> = stats
        .by_type
        .iter()
        .map(|(type_, count)| format!("{type_}={count}"))
        .collect();
    if pairs.is_empty() {
        lines.push("by_type:".to_string());
    } else {
        lines.push(format!("by_type: {}", pairs.join(" ")));
    }
    lines.push(format!("gates_pending: {}", stats.gates_pending));
    lines.push(format!("comments: {}", stats.comments));
    lines.push(format!("memories: {}", stats.memories));
    lines.push(format!(
        "wisps: open={} closed={}",
        stats.wisps.open, stats.wisps.closed
    ));
    lines
}

/// A headed block of `(label, count)` rows padded to the widest label plus
/// two spaces.
fn labelled_block(heading: &str, rows: &[(&str, i64)], caps: &Capabilities) -> Vec<String> {
    let widest = rows
        .iter()
        .map(|(label, _)| display_width(label))
        .max()
        .unwrap_or(0);
    let mut lines = vec![paint(caps.color, Role::Bold, heading)];
    for (label, count) in rows {
        let pad = widest + 2 - display_width(label);
        lines.push(format!("  {label}{}{count}", " ".repeat(pad)));
    }
    lines
}

/// A headed block holding one bare value, indented two spaces.
fn bare_block(heading: &str, value: &str, caps: &Capabilities) -> Vec<String> {
    vec![paint(caps.color, Role::Bold, heading), format!("  {value}")]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbd_core::{IssueCounts, WispCounts};

    fn term() -> Capabilities {
        Capabilities {
            color: false,
            glyphs: true,
            width: Some(80),
            markdown: true,
        }
    }
    fn styled() -> Capabilities {
        Capabilities {
            color: true,
            ..term()
        }
    }
    fn pipe() -> Capabilities {
        Capabilities {
            color: false,
            glyphs: false,
            width: None,
            markdown: false,
        }
    }
    fn stats_with_open(open: i64, in_progress: i64, by_type: &[(&str, i64)]) -> Stats {
        Stats {
            issues: IssueCounts {
                open,
                in_progress,
                blocked: 0,
                deferred: 0,
                closed: 0,
                total: open + in_progress,
            },
            ready: 0,
            blocked_by_reasons: 0,
            by_type: by_type
                .iter()
                .map(|(name, count)| (name.to_string(), *count))
                .collect(),
            gates_pending: 0,
            comments: 0,
            memories: 0,
            wisps: WispCounts { open: 0, closed: 0 },
        }
    }

    #[test]
    fn terminal_blocks_pad_to_the_widest_label() {
        let s = stats_with_open(3, 1, &[("task", 10), ("bug", 5)]);
        let text = render(&s, &term()).join("\n");
        assert!(
            text.contains("ISSUES\n  open         3\n  in_progress  1"),
            "{text}"
        );
        assert!(text.contains("BY TYPE\n  task  10\n  bug   5"), "{text}");
        let empty = stats_with_open(0, 0, &[]);
        assert!(
            render(&empty, &term())
                .join("\n")
                .contains("BY TYPE\n  (none)"),
            "{:?}",
            render(&empty, &term())
        );
    }

    #[test]
    fn terminal_headings_are_bold_uppercase() {
        let s = stats_with_open(1, 0, &[]);
        let lines = render(&s, &styled());
        assert_eq!(lines[0], "\x1b[1mISSUES\x1b[0m");
        assert!(
            lines.contains(&"\x1b[1mBY TYPE\x1b[0m".to_string()),
            "{lines:?}"
        );
    }

    #[test]
    fn piped_keeps_todays_key_value_lines() {
        let mut s = stats_with_open(3, 1, &[("task", 10), ("bug", 5)]);
        s.ready = 2;
        s.blocked_by_reasons = 1;
        s.gates_pending = 4;
        s.comments = 6;
        s.memories = 7;
        s.wisps = WispCounts { open: 8, closed: 9 };
        assert_eq!(
            render(&s, &pipe()),
            [
                "issues: open=3 in_progress=1 blocked=0 deferred=0 closed=0 total=4",
                "ready: 2",
                "blocked_by_reasons: 1",
                "by_type: bug=5 task=10",
                "gates_pending: 4",
                "comments: 6",
                "memories: 7",
                "wisps: open=8 closed=9",
            ]
        );
        let empty = stats_with_open(0, 0, &[]);
        assert!(
            render(&empty, &pipe()).contains(&"by_type:".to_string()),
            "{:?}",
            render(&empty, &pipe())
        );
    }
}
