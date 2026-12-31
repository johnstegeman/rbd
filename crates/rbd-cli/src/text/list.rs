//! List, ready and blocked rows (§3 of the text-output design).
//!
//! One row per digest: the terminal layout carries the derived-state glyph and
//! colours, the plain layout spells the derived state as a word. Trimming to
//! the terminal width drops labels, then assignee, then ellipsis-truncates the
//! title; the id, priority and type are never dropped.

use rbd_core::{BlockedIssue, Digest};

use super::ansi::{code, paint, priority_role, Role, RESET};
use super::glyph::{glyph, plain_word, role_of, state_of_digest, State};
use super::markdown::stored_for_output;
use super::style::Capabilities;
use super::width::{display_width, truncate};

/// One `list` or `ready` row for a digest.
pub fn render_row(digest: &Digest, caps: &Capabilities) -> String {
    let state = state_of_digest(&digest.status, &digest.blocked_by);
    render_row_within(digest, state, caps, 0)
}

/// A row that leaves `extra` display cells free on the right for a suffix
/// appended by the caller (`blocked`'s reasons), so the finished line fits the
/// terminal width.
fn render_row_within(digest: &Digest, state: State, caps: &Capabilities, extra: usize) -> String {
    let title = stored_for_output(&digest.title, caps);
    let type_ = stored_for_output(&digest.type_, caps);
    let assignee = digest
        .assignee
        .as_deref()
        .map(|name| stored_for_output(name, caps));
    let labels = labels_field(digest, caps);
    let sep = if caps.glyphs { "- " } else { "" };

    let mut keep_labels = labels.is_some();
    let mut keep_assignee = assignee.is_some();
    loop {
        let mut pieces = prefix_pieces(
            digest,
            state,
            caps,
            &type_,
            assignee.as_deref().filter(|_| keep_assignee),
            labels.as_deref().filter(|_| keep_labels),
        );
        let title_piece = format!("{sep}{title}");
        let full_width = display_width(&join_plain(&pieces)) + 1 + display_width(&title_piece);
        if let Some(limit) = caps.width.map(|width| width.saturating_sub(extra)) {
            if full_width > limit {
                if keep_labels {
                    keep_labels = false;
                    continue;
                }
                if keep_assignee {
                    keep_assignee = false;
                    continue;
                }
                // Id, priority and type are never dropped: when the prefix
                // alone fills the row, the title is ellipsised to one cell and
                // the row overflows rather than losing a datum.
                let fixed = display_width(&join_plain(&pieces)) + 1 + display_width(sep);
                let budget = limit.saturating_sub(fixed).max(1);
                pieces.push((format!("{sep}{}", truncate(&title, budget)), None));
                return paint_row(&pieces, state, caps);
            }
        }
        pieces.push((title_piece, None));
        return paint_row(&pieces, state, caps);
    }
}

/// One `blocked` row: the row plus its reasons, as today's datum set. The
/// reasons are measured first and their width is reserved, so trimming the
/// row still leaves the finished line within the terminal width.
/// One `blocked` row: the row plus its reasons, as today's datum set. The
/// reasons are measured first and their width is reserved, so trimming the
/// row still leaves the finished line within the terminal width.
///
/// Unlike a digest, a `blocked` entry's state comes from the reasons
/// `blocked_issues` returned: `blocked_by` holds only direct blockers, direct
/// waits and pending gates, so an issue held by an `ancestor` (or
/// `deferred_ancestor`) alone would otherwise render as `○ open` on the very
/// list that says it is blocked.
pub fn render_blocked_row(issue: &BlockedIssue, caps: &Capabilities) -> String {
    let state = blocked_state(issue);
    if issue.reasons.is_empty() {
        return render_row_within(&issue.digest, state, caps, 0);
    }
    let reasons: Vec<String> = issue
        .reasons
        .iter()
        .map(|reason| {
            format!(
                "{}: {}",
                stored_for_output(&reason.kind, caps),
                stored_for_output(&reason.id, caps)
            )
        })
        .collect();
    let suffix = format!(" ({})", reasons.join(", "));
    let extra = display_width(&suffix);
    format!(
        "{}{suffix}",
        render_row_within(&issue.digest, state, caps, extra)
    )
}

/// The state of a `blocked` row: `gated` when any reason is a pending gate,
/// `blocked` when there is any reason at all, else the digest's derived state.
fn blocked_state(issue: &BlockedIssue) -> State {
    if issue.reasons.iter().any(|reason| reason.kind == "gate") {
        State::Gated
    } else if !issue.reasons.is_empty() {
        State::Blocked
    } else {
        state_of_digest(&issue.digest.status, &issue.digest.blocked_by)
    }
}

/// The `[labels]` field, space-separated inside the brackets, or `None` when
/// the digest has no labels.
fn labels_field(digest: &Digest, caps: &Capabilities) -> Option<String> {
    if digest.labels.is_empty() {
        return None;
    }
    let joined = digest
        .labels
        .iter()
        .map(|label| stored_for_output(label, caps))
        .collect::<Vec<_>>()
        .join(" ");
    Some(format!("[{joined}]"))
}

/// Every field before the title, each with its palette role when it has one.
fn prefix_pieces(
    digest: &Digest,
    state: State,
    caps: &Capabilities,
    type_: &str,
    assignee: Option<&str>,
    labels: Option<&str>,
) -> Vec<(String, Option<Role>)> {
    let priority = digest.priority;
    let priority_role = priority_role(priority);
    let mut pieces = Vec::new();
    if caps.glyphs {
        pieces.push((glyph(state).to_string(), role_of(state)));
        pieces.push((digest.id.clone(), None));
        pieces.push((format!("[P{priority}]"), priority_role));
        pieces.push((format!("[{type_}]"), None));
    } else {
        pieces.push((digest.id.clone(), None));
        // Glyphs off: the state word is painted only where colour is on.
        pieces.push((plain_word(state).to_string(), role_of(state)));
        pieces.push((format!("p{priority}"), priority_role));
        pieces.push((type_.to_string(), None));
    }
    if let Some(assignee) = assignee {
        pieces.push((format!("@{assignee}"), None));
    }
    if let Some(labels) = labels {
        pieces.push((labels.to_string(), None));
    }
    pieces
}

/// The pieces joined with single spaces, unpainted.
fn join_plain(pieces: &[(String, Option<Role>)]) -> String {
    pieces
        .iter()
        .map(|(text, _)| text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Paint the pieces; a closed row on a terminal is dimmed and muted as a
/// whole line.
fn paint_row(pieces: &[(String, Option<Role>)], state: State, caps: &Capabilities) -> String {
    if state == State::Closed && caps.color {
        return format!(
            "{}{}{}{RESET}",
            code(Role::Dim),
            code(Role::Muted),
            join_plain(pieces)
        );
    }
    pieces
        .iter()
        .map(|(text, role)| match *role {
            Some(role) => paint(caps.color, role, text),
            None => text.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbd_core::{Digest, Reason};

    fn digest(status: &str, blocked_by: &[&str]) -> Digest {
        Digest {
            id: "rbd-a1b2".into(),
            title: "Fix the thing".into(),
            status: status.into(),
            priority: 2,
            type_: "task".into(),
            assignee: Some("ada".into()),
            parent: None,
            blocked_by: blocked_by.iter().map(|s| s.to_string()).collect(),
            labels: vec!["alpha".into(), "beta".into()],
            updated_at: "2026-12-31T09:15:00.000Z".into(),
            wisp: false,
        }
    }
    fn term(width: usize) -> Capabilities {
        Capabilities {
            color: true,
            glyphs: true,
            width: Some(width),
            markdown: true,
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

    #[test]
    fn plain_row_spells_the_derived_state() {
        assert_eq!(
            render_row(&digest("open", &[]), &pipe()),
            "rbd-a1b2 open p2 task @ada [alpha beta] Fix the thing"
        );
        assert_eq!(
            render_row(&digest("open", &["rbd-cc11"]), &pipe()),
            "rbd-a1b2 blocked p2 task @ada [alpha beta] Fix the thing"
        );
        assert_eq!(
            render_row(&digest("open", &["gate-12345678"]), &pipe()),
            "rbd-a1b2 gated p2 task @ada [alpha beta] Fix the thing"
        );
        assert_eq!(
            render_row(&digest("closed", &[]), &pipe()),
            "rbd-a1b2 closed p2 task @ada [alpha beta] Fix the thing"
        );
    }
    #[test]
    fn terminal_row_carries_glyph_and_badge() {
        let row = render_row(&digest("open", &[]), &term(100));
        // The glyph, the id and the type tag are unpainted; the priority badge
        // carries its palette role (§1.3).
        assert!(
            row.starts_with(
                "○ rbd-a1b2 \x1b[38;2;230;180;80m[P2]\x1b[0m [task] @ada [alpha beta] - Fix the thing"
            ),
            "{row}"
        );
    }
    #[test]
    fn narrow_rows_drop_labels_then_assignee_then_truncate_title() {
        let labels_gone = render_row(&digest("open", &[]), &term(50));
        assert!(
            labels_gone.contains("[task]") && !labels_gone.contains("[alpha beta]"),
            "{labels_gone}"
        );
        let assignee_gone = render_row(&digest("open", &[]), &term(40));
        assert!(!assignee_gone.contains("@ada"), "{assignee_gone}");
        let trimmed = render_row(&digest("open", &[]), &term(30));
        assert!(trimmed.ends_with('…'), "{trimmed}");
        assert!(
            trimmed.contains("rbd-a1b2") && trimmed.contains("[P2]") && trimmed.contains("[task]"),
            "{trimmed}"
        );
        assert!(display_width(&trimmed) <= 30, "{trimmed}");
    }
    #[test]
    fn wide_title_is_truncated_on_display_cells() {
        let mut d = digest("open", &[]);
        d.title = "日本語のタイトル".into();
        let row = render_row(&d, &term(30));
        assert!(display_width(&row) <= 30, "{row}");
    }
    #[test]
    fn closed_rows_are_dimmed() {
        let row = render_row(&digest("closed", &[]), &term(100));
        assert!(row.contains("\x1b[2m"), "{row}");
        assert!(row.ends_with("\x1b[0m"), "{row}");
    }
    #[test]
    fn prefix_alone_over_the_width_keeps_the_fields_and_an_ellipsis() {
        let row = render_row(&digest("open", &[]), &term(18));
        assert!(row.contains("rbd-a1b2"), "{row}");
        assert!(row.contains("[P2]"), "{row}");
        assert!(row.contains("[task]"), "{row}");
        assert!(row.ends_with('…'), "{row}");
        assert!(!row.contains("Fix"), "{row}");
    }
    #[test]
    fn blocked_row_appends_the_reasons_in_both_modes() {
        let issue = BlockedIssue {
            digest: digest("open", &["rbd-cc11"]),
            reasons: vec![Reason {
                kind: "blocker".into(),
                id: "rbd-cc11".into(),
            }],
        };
        assert_eq!(
            render_blocked_row(&issue, &pipe()),
            "rbd-a1b2 blocked p2 task @ada [alpha beta] Fix the thing (blocker: rbd-cc11)"
        );
        // The blocked (derived) glyph is ● in the fail colour.
        let term_row = render_blocked_row(&issue, &term(100));
        assert!(
            term_row.starts_with("\x1b[38;2;240;113;120m●\x1b[0m "),
            "{term_row}"
        );
        assert!(term_row.ends_with(" (blocker: rbd-cc11)"), "{term_row}");

        // The suffix width is reserved before trimming: the finished line fits.
        let narrow = render_blocked_row(&issue, &term(60));
        assert!(display_width(&narrow) <= 60, "{narrow}");
        assert!(narrow.ends_with(" (blocker: rbd-cc11)"), "{narrow}");
        assert!(narrow.ends_with(" (blocker: rbd-cc11)"), "{narrow}");
    }

    #[test]
    fn ancestor_blocked_row_shows_blocked_not_open() {
        // `blocked_by` carries direct blockers only, so an issue held by an
        // ancestor alone arrives with none and an `ancestor` reason; the row
        // still has to show the blocked glyph, not `○ open`.
        let issue = BlockedIssue {
            digest: digest("open", &[]),
            reasons: vec![Reason {
                kind: "ancestor".into(),
                id: "rbd-pp11".into(),
            }],
        };
        assert_eq!(
            render_blocked_row(&issue, &pipe()),
            "rbd-a1b2 blocked p2 task @ada [alpha beta] Fix the thing (ancestor: rbd-pp11)"
        );
        let term_row = render_blocked_row(&issue, &term(100));
        assert!(
            term_row.starts_with("\x1b[38;2;240;113;120m●\x1b[0m "),
            "{term_row}"
        );
        assert!(term_row.ends_with(" (ancestor: rbd-pp11)"), "{term_row}");
    }

    #[test]
    fn gate_reason_row_shows_gated() {
        let issue = BlockedIssue {
            digest: digest("open", &[]),
            reasons: vec![Reason {
                kind: "gate".into(),
                id: "gate-12345678".into(),
            }],
        };
        assert_eq!(
            render_blocked_row(&issue, &pipe()),
            "rbd-a1b2 gated p2 task @ada [alpha beta] Fix the thing (gate: gate-12345678)"
        );
        let term_row = render_blocked_row(&issue, &term(100));
        assert!(
            term_row.starts_with("\x1b[38;2;89;194;255m⊘\x1b[0m "),
            "{term_row}"
        );

        // A gate reason wins over the other reasons.
        let mixed = BlockedIssue {
            digest: digest("open", &[]),
            reasons: vec![
                Reason {
                    kind: "ancestor".into(),
                    id: "rbd-pp11".into(),
                },
                Reason {
                    kind: "gate".into(),
                    id: "gate-12345678".into(),
                },
            ],
        };
        assert_eq!(
            render_blocked_row(&mixed, &pipe()),
            "rbd-a1b2 gated p2 task @ada [alpha beta] Fix the thing (ancestor: rbd-pp11, gate: gate-12345678)"
        );
    }

    #[test]
    fn reasonless_blocked_row_falls_back_to_the_digest_state() {
        let issue = BlockedIssue {
            digest: digest("open", &["rbd-cc11"]),
            reasons: Vec::new(),
        };
        assert_eq!(
            render_blocked_row(&issue, &pipe()),
            "rbd-a1b2 blocked p2 task @ada [alpha beta] Fix the thing"
        );
    }
}
