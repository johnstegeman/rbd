//! The `show` renderer (§2 of the text-output design).
//!
//! One header line, the two meta lines, then the blank-line separated
//! sections: DESCRIPTION, DESIGN, NOTES, ACCEPTANCE CRITERIA, a multi-line
//! CLOSE REASON, LABELS, METADATA, the edge sections, COMMENTS. Every stored
//! body is indented two spaces in both modes.
use std::collections::{BTreeMap, BTreeSet};

use rbd_core::{FullIssue, TargetKind, TargetSummary};

use super::ansi::{paint, Role};
use super::comments;
use super::date::date_only;
use super::glyph::{glyph, role_of, state_of_digest, State};
use super::markdown::{render as render_markdown, stored_for_output};
use super::style::Capabilities;
use super::width::wrap;

/// Every id the printed edge sections read: deduplicated, sorted. Those are
/// the ids `show`'s text mode reads target summaries for.
///
/// The `ON` edge is a Comment's attachment to its issue (kept in
/// `FullIssue.edges.on` for the JSON): §2 prints comments under `COMMENTS`
/// and never as an edge section, so those ids are not read either. The parent
/// needs no clause of its own: it is the `PARENT_OF` inbound side, which the
/// `PARENT` section prints.
pub fn referenced_ids(issue: &FullIssue) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for &(_, edge_type, _) in EDGE_SECTIONS {
        let Some(sides) = issue.edges.sides(edge_type) else {
            continue;
        };
        for edge in sides.outbound.iter().chain(sides.inbound.iter()) {
            ids.insert(edge.id.clone());
        }
    }
    ids.into_iter().collect()
}

/// Which side of an edge type a section prints.
#[derive(Clone, Copy)]
enum Side {
    Out,
    In,
    Both,
}

/// The edge sections in the order §2 fixes, with the `Edges` sides they read.
/// `ON` is a Comment's attachment to its issue and is never an edge section.
const EDGE_SECTIONS: &[(&str, &str, Side)] = &[
    ("BLOCKED BY", "BLOCKS", Side::In),
    ("BLOCKS", "BLOCKS", Side::Out),
    ("WAITS FOR", "WAITS_FOR", Side::Out),
    ("WAITED ON BY", "WAITS_FOR", Side::In),
    ("PARENT", "PARENT_OF", Side::In),
    ("CHILDREN", "PARENT_OF", Side::Out),
    ("RELATED", "RELATED", Side::Both),
    ("DISCOVERED FROM", "DISCOVERED_FROM", Side::Out),
    ("DISCOVERED", "DISCOVERED_FROM", Side::In),
    ("GATES", "GATES", Side::Out),
    ("GATED BY", "GATES", Side::In),
];

/// One issue as its lines, unindented at top level except for section bodies
/// and edge rows.
pub fn render(
    issue: &FullIssue,
    targets: &BTreeMap<String, TargetSummary>,
    now_ms: u128,
    caps: &Capabilities,
) -> Vec<String> {
    let mut lines = vec![
        header(issue, caps),
        identity_line(issue, caps),
        dates_line(issue, caps),
    ];

    // A single-line close reason is a meta line; a multi-line one is a section
    // in the body position, after ACCEPTANCE CRITERIA and before LABELS.
    let reason_lines: Vec<&str> = issue
        .close_reason
        .as_deref()
        .map(|reason| reason.lines().collect())
        .unwrap_or_default();
    let multi_line_reason = if reason_lines.len() > 1 {
        issue.close_reason.as_deref()
    } else {
        if let Some(reason) = reason_lines.first() {
            lines.push(format!("Close reason: {}", stored_for_output(reason, caps)));
        }
        None
    };
    if let Some(external) = &issue.external_ref {
        lines.push(format!("External: {}", stored_for_output(external, caps)));
    }

    // DESCRIPTION is always printed; `(none)` when there is no text.
    lines.push(String::new());
    lines.push(heading("DESCRIPTION", caps));
    match issue
        .description
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        Some(text) => lines.extend(body(text, caps)),
        None => lines.push(format!("  {}", paint(caps.color, Role::Muted, "(none)"))),
    }
    for (label, value) in [
        ("DESIGN", &issue.design),
        ("NOTES", &issue.notes),
        ("ACCEPTANCE CRITERIA", &issue.acceptance),
    ] {
        if let Some(text) = value.as_deref().filter(|text| !text.trim().is_empty()) {
            lines.push(String::new());
            lines.push(heading(label, caps));
            lines.extend(body(text, caps));
        }
    }
    if let Some(reason) = multi_line_reason {
        lines.push(String::new());
        lines.push(heading("CLOSE REASON", caps));
        lines.extend(body(reason, caps));
    }
    if !issue.labels.is_empty() {
        lines.push(String::new());
        lines.push(format!(
            "{}: {}",
            paint(caps.color, Role::Bold, "LABELS"),
            issue
                .labels
                .iter()
                .map(|label| stored_for_output(label, caps))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !issue.metadata.is_empty() {
        lines.push(String::new());
        lines.push(heading("METADATA", caps));
        for (key, value) in &issue.metadata {
            lines.push(format!(
                "  {}: {}",
                stored_for_output(key, caps),
                stored_for_output(value, caps)
            ));
        }
    }
    for &(label, edge_type, side) in EDGE_SECTIONS {
        let sides = issue.edges.sides(edge_type);
        let entries: Vec<&str> = sides
            .map(|sides| match side {
                Side::Out => sides.outbound.iter().map(|edge| edge.id.as_str()).collect(),
                Side::In => sides.inbound.iter().map(|edge| edge.id.as_str()).collect(),
                Side::Both => sides
                    .outbound
                    .iter()
                    .chain(sides.inbound.iter())
                    .map(|edge| edge.id.as_str())
                    .collect(),
            })
            .unwrap_or_default();
        if entries.is_empty() {
            continue;
        }
        lines.push(String::new());
        lines.push(heading(label, caps));
        for id in entries {
            lines.push(edge_row(id, targets, caps));
        }
    }
    if let Some(comments) = &issue.comments {
        if !comments.is_empty() {
            lines.push(String::new());
            lines.push(heading("COMMENTS", caps));
            for (index, comment) in comments.iter().enumerate() {
                if index > 0 {
                    lines.push(String::new());
                }
                lines.extend(comments::render(comment, now_ms, caps));
            }
        }
    }
    lines
}

/// `{marker} {id} · {title}   [P{priority} · {STATE}{ · GATED| · BLOCKED}]`.
///
/// The glyph is the derived state (§1.4) and only printed where glyphs are on,
/// so the piped header has no marker; the badge spells the stored status word
/// and appends the suffix in both modes.
fn header(issue: &FullIssue, caps: &Capabilities) -> String {
    let marker = if caps.glyphs {
        let derived = state_of_digest(&issue.status, &issue.blocked_by);
        let glyph_text = match role_of(derived) {
            Some(role) => paint(caps.color, role, glyph(derived)),
            None => glyph(derived).to_string(),
        };
        format!("{glyph_text} ")
    } else {
        String::new()
    };
    format!(
        "{marker}{} · {}   {}",
        paint(caps.color, Role::Accent, &issue.id),
        stored_for_output(&issue.title, caps),
        badge(issue, caps)
    )
}

/// The header's `[P{priority} · {STATE}...]` badge.
fn badge(issue: &FullIssue, caps: &Capabilities) -> String {
    let priority_role = match issue.priority {
        0 => Some(Role::P0),
        1 => Some(Role::P1),
        2 => Some(Role::P2),
        _ => None,
    };
    let priority = format!("P{}", issue.priority);
    let priority = match priority_role {
        Some(role) => paint(caps.color, role, &priority),
        None => priority,
    };
    let stored = stored_for_output(&issue.status, caps).to_uppercase();
    let stored = match role_of(state_of_digest(&issue.status, &[])) {
        Some(role) => paint(caps.color, role, &stored),
        None => stored,
    };
    let suffix = if issue.status == "open" {
        match state_of_digest(&issue.status, &issue.blocked_by) {
            State::Gated => " · GATED",
            State::Blocked => " · BLOCKED",
            _ => "",
        }
    } else {
        ""
    };
    format!("[{priority} · {stored}{suffix}]")
}

/// `Created by: … · Claimed by: … · Assignee: … · Type: …`, absent fields left out.
fn identity_line(issue: &FullIssue, caps: &Capabilities) -> String {
    let mut parts = vec![format!(
        "Created by: {}",
        stored_for_output(&issue.created_by, caps)
    )];
    if let Some(claimed_by) = &issue.claimed_by {
        parts.push(format!(
            "Claimed by: {}",
            stored_for_output(claimed_by, caps)
        ));
    }
    if let Some(assignee) = &issue.assignee {
        parts.push(format!("Assignee: {}", stored_for_output(assignee, caps)));
    }
    parts.push(format!("Type: {}", stored_for_output(&issue.type_, caps)));
    parts.join(" · ")
}

/// `Created: … · Claimed: … · Updated: … · Closed: …`; the UTC day on a
/// terminal, the stored stamps when piped (§1.7).
fn dates_line(issue: &FullIssue, caps: &Capabilities) -> String {
    let date = |stamp: &str| {
        let stamp = stored_for_output(stamp, caps);
        if caps.width.is_some() {
            date_only(&stamp)
        } else {
            stamp
        }
    };
    let mut parts = vec![format!("Created: {}", date(&issue.created_at))];
    if let Some(claimed_at) = &issue.claimed_at {
        parts.push(format!("Claimed: {}", date(claimed_at)));
    }
    parts.push(format!("Updated: {}", date(&issue.updated_at)));
    if let Some(closed_at) = &issue.closed_at {
        parts.push(format!("Closed: {}", date(closed_at)));
    }
    parts.join(" · ")
}

/// A section heading: bold on a styled output, plain uppercase otherwise.
fn heading(text: &str, caps: &Capabilities) -> String {
    paint(caps.color, Role::Bold, text)
}

/// A stored body as indented lines: light markdown on a terminal, wrapped to
/// the terminal width with the two-space indent counting, verbatim when piped.
fn body(text: &str, caps: &Capabilities) -> Vec<String> {
    let source = stored_for_output(text, caps);
    let rendered = render_markdown(&source, caps.markdown, caps.color).join("\n");
    match caps.width {
        Some(width) => wrap(&rendered, width, 2),
        None => rendered
            .lines()
            .map(|line| {
                if line.is_empty() {
                    String::new()
                } else {
                    format!("  {line}")
                }
            })
            .collect(),
    }
}

/// `  {marker} {id} {title}`: the target's stored status (glyph when glyphs
/// are on, the stored word when not), no title for a Gate, `?`/`missing` for
/// an id nobody finds (§2.1).
fn edge_row(id: &str, targets: &BTreeMap<String, TargetSummary>, caps: &Capabilities) -> String {
    let shown = stored_for_output(id, caps);
    let Some(summary) = targets.get(id) else {
        let marker = if caps.glyphs { "?" } else { "missing" };
        return format!("  {marker} {shown}");
    };
    let (marker, titled) = match summary.kind {
        TargetKind::Issue => {
            let marker = if caps.glyphs {
                glyph(state_of_digest(&summary.state, &[])).to_string()
            } else {
                stored_for_output(&summary.state, caps)
            };
            (marker, true)
        }
        // A gate has no title: `⊘`/`✓` while pending/passed, the word when piped.
        TargetKind::Gate => {
            let (glyph_text, word) = match summary.state.as_str() {
                "pending" => (glyph(State::Gated), "pending"),
                "passed" => (glyph(State::Closed), "passed"),
                other => ("", other),
            };
            let marker = if caps.glyphs && !glyph_text.is_empty() {
                glyph_text.to_string()
            } else {
                stored_for_output(word, caps)
            };
            (marker, false)
        }
    };
    if titled && !summary.title.is_empty() {
        format!(
            "  {marker} {shown} {}",
            stored_for_output(&summary.title, caps)
        )
    } else {
        format!("  {marker} {shown}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbd_core::{Comment, EdgeRef, Edges, TargetKind};

    fn plain() -> Capabilities {
        Capabilities {
            color: false,
            glyphs: false,
            width: None,
            markdown: false,
        }
    }

    /// Glyphs on, no SGR: a terminal's status glyphs and words.
    fn glyphs() -> Capabilities {
        Capabilities {
            color: false,
            glyphs: true,
            width: None,
            markdown: false,
        }
    }

    /// A full styled terminal, 80 columns wide.
    fn styled_terminal() -> Capabilities {
        Capabilities {
            color: true,
            glyphs: true,
            width: Some(80),
            markdown: true,
        }
    }

    fn issue() -> FullIssue {
        FullIssue {
            id: "rbd-a1b2".to_string(),
            title: "Fix the thing".to_string(),
            status: "open".to_string(),
            priority: 2,
            type_: "bug".to_string(),
            assignee: None,
            labels: Vec::new(),
            metadata: BTreeMap::new(),
            created_at: "2026-12-30T09:15:00.000Z".to_string(),
            updated_at: "2026-12-31T09:15:00.000Z".to_string(),
            created_by: "ada".to_string(),
            closed_at: None,
            close_reason: None,
            description: None,
            design: None,
            acceptance: None,
            notes: None,
            external_ref: None,
            claimed_by: None,
            claimed_at: None,
            parent: None,
            blocked_by: Vec::new(),
            edges: Edges::default(),
            comment_count: 0,
            comments: None,
        }
    }

    fn edge(id: &str) -> EdgeRef {
        EdgeRef {
            id: id.to_string(),
            created_at: None,
            created_by: None,
            metadata: None,
        }
    }

    fn summary(state: &str, title: &str) -> TargetSummary {
        TargetSummary {
            kind: TargetKind::Issue,
            state: state.to_string(),
            title: title.to_string(),
        }
    }

    fn gate(state: &str) -> TargetSummary {
        TargetSummary {
            kind: TargetKind::Gate,
            state: state.to_string(),
            title: String::new(),
        }
    }

    fn targets(pairs: &[(&str, TargetSummary)]) -> BTreeMap<String, TargetSummary> {
        pairs
            .iter()
            .map(|(id, summary)| (id.to_string(), summary.clone()))
            .collect()
    }

    fn render_plain(issue: &FullIssue) -> Vec<String> {
        render(issue, &BTreeMap::new(), 0, &plain())
    }

    /// Everything from the DESCRIPTION heading on, as string slices.
    fn body(lines: &[String]) -> Vec<&str> {
        assert_eq!(lines[3], "", "a blank line before DESCRIPTION: {lines:?}");
        assert_eq!(lines[4], "DESCRIPTION", "{lines:?}");
        lines[4..].iter().map(String::as_str).collect()
    }

    #[test]
    fn header_meta_and_empty_description_when_piped() {
        let lines = render_plain(&issue());
        assert_eq!(
            lines,
            [
                "rbd-a1b2 · Fix the thing   [P2 · OPEN]",
                "Created by: ada · Type: bug",
                "Created: 2026-12-30T09:15:00.000Z · Updated: 2026-12-31T09:15:00.000Z",
                "",
                "DESCRIPTION",
                "  (none)",
            ]
        );
    }

    #[test]
    fn terminal_header_carries_the_derived_glyph_and_day_dates() {
        let caps = Capabilities {
            width: Some(80),
            ..glyphs()
        };
        let lines = render(&issue(), &BTreeMap::new(), 0, &caps);
        assert_eq!(lines[0], "○ rbd-a1b2 · Fix the thing   [P2 · OPEN]");
        assert_eq!(lines[2], "Created: 2026-12-30 · Updated: 2026-12-31");
    }

    #[test]
    fn derived_header_state_and_badge_suffixes() {
        let gate_id = "gate-12345678";
        let caps = Capabilities {
            width: Some(80),
            ..glyphs()
        };

        let mut gated = issue();
        gated.blocked_by = vec![gate_id.to_string()];
        assert_eq!(
            render(&gated, &BTreeMap::new(), 0, &caps)[0],
            "⊘ rbd-a1b2 · Fix the thing   [P2 · OPEN · GATED]"
        );
        // The suffix is printed in both modes, so a pipe keeps it without a marker.
        assert_eq!(
            render_plain(&gated)[0],
            "rbd-a1b2 · Fix the thing   [P2 · OPEN · GATED]"
        );

        let mut blocked = issue();
        blocked.blocked_by = vec!["rbd-cc11".to_string()];
        assert_eq!(
            render(&blocked, &BTreeMap::new(), 0, &caps)[0],
            "● rbd-a1b2 · Fix the thing   [P2 · OPEN · BLOCKED]"
        );

        // A pending gate and a blocker: gated wins.
        let mut both = issue();
        both.blocked_by = vec!["rbd-cc11".to_string(), gate_id.to_string()];
        assert_eq!(
            render(&both, &BTreeMap::new(), 0, &caps)[0],
            "⊘ rbd-a1b2 · Fix the thing   [P2 · OPEN · GATED]"
        );

        // A stored status wins over blocked_by and carries no suffix.
        let mut in_progress = issue();
        in_progress.status = "in_progress".to_string();
        in_progress.blocked_by = vec![gate_id.to_string()];
        assert_eq!(
            render(&in_progress, &BTreeMap::new(), 0, &caps)[0],
            "◐ rbd-a1b2 · Fix the thing   [P2 · IN_PROGRESS]"
        );

        let mut closed = issue();
        closed.status = "closed".to_string();
        assert_eq!(
            render(&closed, &BTreeMap::new(), 0, &caps)[0],
            "✓ rbd-a1b2 · Fix the thing   [P2 · CLOSED]"
        );
        assert_eq!(
            render_plain(&closed)[0],
            "rbd-a1b2 · Fix the thing   [P2 · CLOSED]"
        );
    }

    #[test]
    fn meta_lines_omit_absent_fields_and_keep_their_order() {
        let mut it = issue();
        it.claimed_by = Some("grace".to_string());
        it.assignee = Some("bob".to_string());
        it.claimed_at = Some("2026-12-30T10:00:00.000Z".to_string());
        it.closed_at = Some("2026-12-31T10:00:00.000Z".to_string());
        it.external_ref = Some("https://example.test/1".to_string());
        it.close_reason = Some("done".to_string());
        let lines = render_plain(&it);
        assert_eq!(
            lines[1],
            "Created by: ada · Claimed by: grace · Assignee: bob · Type: bug"
        );
        assert_eq!(
            lines[2],
            "Created: 2026-12-30T09:15:00.000Z · Claimed: 2026-12-30T10:00:00.000Z · \
             Updated: 2026-12-31T09:15:00.000Z · Closed: 2026-12-31T10:00:00.000Z"
        );
        assert_eq!(lines[3], "Close reason: done");
        assert_eq!(lines[4], "External: https://example.test/1");
        assert_eq!(lines[5], "");
        assert_eq!(lines[6], "DESCRIPTION");

        // Terminal dates are the UTC day.
        let caps = Capabilities {
            width: Some(80),
            ..glyphs()
        };
        let lines = render(&it, &BTreeMap::new(), 0, &caps);
        assert_eq!(
            lines[2],
            "Created: 2026-12-30 · Claimed: 2026-12-30 · Updated: 2026-12-31 · Closed: 2026-12-31"
        );
    }

    #[test]
    fn body_sections_in_order_and_only_when_present() {
        let mut it = issue();
        it.description = Some("Body text".to_string());
        it.design = Some("Design text".to_string());
        it.notes = Some("Notes text".to_string());
        it.acceptance = Some("Acceptance text".to_string());
        assert_eq!(
            body(&render_plain(&it)),
            [
                "DESCRIPTION",
                "  Body text",
                "",
                "DESIGN",
                "  Design text",
                "",
                "NOTES",
                "  Notes text",
                "",
                "ACCEPTANCE CRITERIA",
                "  Acceptance text",
            ]
        );

        // A whitespace-only section is absent; an absent description is `(none)`.
        let mut it = issue();
        it.design = Some("  \n\t".to_string());
        it.acceptance = Some("Acceptance text".to_string());
        assert_eq!(
            body(&render_plain(&it)),
            [
                "DESCRIPTION",
                "  (none)",
                "",
                "ACCEPTANCE CRITERIA",
                "  Acceptance text",
            ]
        );
    }

    #[test]
    fn labels_and_metadata_are_omitted_when_empty_and_metadata_is_in_key_order() {
        let mut it = issue();
        it.labels = vec!["alpha".to_string(), "beta".to_string()];
        it.metadata.insert("z".to_string(), "1".to_string());
        it.metadata.insert("a".to_string(), "2".to_string());
        assert_eq!(
            body(&render_plain(&it)),
            [
                "DESCRIPTION",
                "  (none)",
                "",
                "LABELS: alpha, beta",
                "",
                "METADATA",
                "  a: 2",
                "  z: 1",
            ]
        );
    }

    #[test]
    fn close_reason_section_sits_after_acceptance_and_before_labels() {
        let mut it = issue();
        it.acceptance = Some("Acceptance text".to_string());
        it.labels = vec!["alpha".to_string()];
        it.close_reason = Some("first line\nsecond line".to_string());
        let lines = render_plain(&it);
        assert!(
            !lines.iter().any(|line| line.starts_with("Close reason:")),
            "{lines:?}"
        );
        assert_eq!(
            body(&lines),
            [
                "DESCRIPTION",
                "  (none)",
                "",
                "ACCEPTANCE CRITERIA",
                "  Acceptance text",
                "",
                "CLOSE REASON",
                "  first line",
                "  second line",
                "",
                "LABELS: alpha",
            ]
        );
    }

    #[test]
    fn edge_sections_in_spec_order_with_rows_when_piped() {
        let mut it = issue();
        it.edges.blocks.inbound = vec![edge("rbd-bbbb")];
        it.edges.blocks.outbound = vec![edge("rbd-cccc")];
        it.edges.waits_for.outbound = vec![edge("rbd-dddd")];
        it.edges.waits_for.inbound = vec![edge("rbd-eeee")];
        it.edges.parent_of.inbound = vec![edge("rbd-ffff")];
        it.edges.parent_of.outbound = vec![edge("rbd-gggg")];
        it.edges.related.outbound = vec![edge("rbd-hhhh"), edge("rbd-zzzz")];
        it.edges.related.inbound = vec![edge("rbd-iiii")];
        it.edges.discovered_from.outbound = vec![edge("rbd-jjjj")];
        it.edges.discovered_from.inbound = vec![edge("rbd-kkkk")];
        it.edges.gates.outbound = vec![edge("gate-11111111")];
        it.edges.gates.inbound = vec![edge("gate-22222222")];
        let targets = targets(&[
            ("rbd-bbbb", summary("open", "Blocker")),
            ("rbd-cccc", summary("closed", "Blocked")),
            ("rbd-dddd", summary("open", "Waiting")),
            ("rbd-eeee", summary("in_progress", "Waited on")),
            ("rbd-ffff", summary("open", "Parent")),
            ("rbd-gggg", summary("open", "Child")),
            ("rbd-hhhh", summary("open", "Related out")),
            ("rbd-iiii", summary("open", "Related in")),
            ("rbd-jjjj", summary("open", "Discovered from")),
            ("rbd-kkkk", summary("open", "Discovered")),
            ("gate-11111111", gate("pending")),
            ("gate-22222222", gate("passed")),
        ]);

        let lines = render(&it, &targets, 0, &plain());
        let start = lines
            .iter()
            .position(|line| line == "DESCRIPTION")
            .expect("DESCRIPTION");
        let sections: Vec<&str> = lines[start..].iter().map(String::as_str).collect();
        assert_eq!(
            sections,
            [
                "DESCRIPTION",
                "  (none)",
                "",
                "BLOCKED BY",
                "  open rbd-bbbb Blocker",
                "",
                "BLOCKS",
                "  closed rbd-cccc Blocked",
                "",
                "WAITS FOR",
                "  open rbd-dddd Waiting",
                "",
                "WAITED ON BY",
                "  in_progress rbd-eeee Waited on",
                "",
                "PARENT",
                "  open rbd-ffff Parent",
                "",
                "CHILDREN",
                "  open rbd-gggg Child",
                "",
                "RELATED",
                "  open rbd-hhhh Related out",
                "  missing rbd-zzzz",
                "  open rbd-iiii Related in",
                "",
                "DISCOVERED FROM",
                "  open rbd-jjjj Discovered from",
                "",
                "DISCOVERED",
                "  open rbd-kkkk Discovered",
                "",
                "GATES",
                "  pending gate-11111111",
                "",
                "GATED BY",
                "  passed gate-22222222",
            ]
        );
    }

    #[test]
    fn edge_rows_use_glyphs_and_gate_words_when_glyphs_are_on() {
        let mut it = issue();
        it.edges.blocks.inbound = vec![edge("rbd-bbbb")];
        it.edges.gates.outbound = vec![edge("gate-11111111")];
        it.edges.gates.inbound = vec![edge("gate-22222222")];
        it.edges.related.outbound = vec![edge("rbd-zzzz")];
        let targets = targets(&[
            ("rbd-bbbb", summary("closed", "Blocker")),
            ("gate-11111111", gate("pending")),
            // A gate has no title: the summary's title is ignored.
            (
                "gate-22222222",
                TargetSummary {
                    kind: TargetKind::Gate,
                    state: "passed".to_string(),
                    title: "ignored".to_string(),
                },
            ),
        ]);
        let caps = Capabilities {
            width: Some(80),
            ..glyphs()
        };
        let lines = render(&it, &targets, 0, &caps);
        let rows: Vec<&str> = lines
            .iter()
            .filter(|line| line.starts_with("  ") && *line != "  (none)")
            .map(String::as_str)
            .collect();
        assert_eq!(
            rows,
            [
                "  ✓ rbd-bbbb Blocker",
                "  ? rbd-zzzz",
                "  ⊘ gate-11111111",
                "  ✓ gate-22222222",
            ]
        );
    }

    #[test]
    fn edge_rows_strip_controls_from_the_id() {
        let mut it = issue();
        it.edges.blocks.inbound = vec![edge("rbd-b\u{0007}bb")];
        it.edges.related.outbound = vec![edge("rbd-c\u{001b}cc")];
        let targets = targets(&[("rbd-b\u{0007}bb", summary("closed", "Blocker"))]);
        let caps = Capabilities {
            width: Some(80),
            ..plain()
        };
        let lines = render(&it, &targets, 0, &caps);
        let rows: Vec<&str> = lines
            .iter()
            .filter(|line| line.starts_with("  ") && *line != "  (none)")
            .map(String::as_str)
            .collect();
        assert_eq!(rows, ["  closed rbd-bbb Blocker", "  missing rbd-ccc"]);

        // Piped, the stored bytes pass through verbatim, ESC included.
        let piped = Capabilities {
            color: false,
            glyphs: false,
            width: None,
            markdown: false,
        };
        let piped_rows: Vec<String> = render(&it, &targets, 0, &piped)
            .into_iter()
            .filter(|line| line.starts_with("  ") && line != "  (none)")
            .collect();
        assert_eq!(
            piped_rows,
            [
                "  closed rbd-b\u{0007}bb Blocker",
                "  missing rbd-c\u{001b}cc",
            ]
        );
    }

    #[test]
    fn comments_section_prints_only_when_there_are_comments() {
        let mut it = issue();
        it.comments = Some(Vec::new());
        let lines = render_plain(&it);
        assert!(
            !lines.iter().any(|line| line == "COMMENTS"),
            "no comments, no heading: {lines:?}"
        );

        it.comments = Some(vec![
            Comment {
                id: "cmt-1".to_string(),
                issue: "rbd-a1b2".to_string(),
                author: "ada".to_string(),
                created_at: "2026-12-31T09:15:00.000Z".to_string(),
                text: "first comment".to_string(),
            },
            Comment {
                id: "cmt-2".to_string(),
                issue: "rbd-a1b2".to_string(),
                author: "grace".to_string(),
                created_at: "2026-12-31T09:20:00.000Z".to_string(),
                text: "first line\nsecond line".to_string(),
            },
        ]);
        let lines = render(&it, &BTreeMap::new(), 0, &plain());
        let start = lines
            .iter()
            .position(|line| line == "COMMENTS")
            .expect("COMMENTS");
        assert_eq!(
            &lines[start..],
            [
                "COMMENTS",
                "2026-12-31T09:15:00.000Z ada: first comment",
                "  first comment",
                "",
                "2026-12-31T09:20:00.000Z grace: first line",
                "  first line",
                "  second line",
            ]
        );
    }

    #[test]
    fn body_wraps_at_the_width_with_the_indent_counting() {
        let caps = Capabilities {
            width: Some(12),
            ..glyphs()
        };
        let mut it = issue();
        it.description = Some("one two three four five six".to_string());
        let lines = render(&it, &BTreeMap::new(), 0, &caps);
        assert_eq!(lines[4], "DESCRIPTION");
        assert_eq!(lines[5..], ["  one two", "  three four", "  five six"]);
    }

    #[test]
    fn a_fenced_block_in_a_body_keeps_its_indentation_and_spaces_on_a_terminal() {
        // §1.6: the content of a fenced block is left as stored, so the code's
        // own indentation and its runs of spaces survive the wrap; a fenced
        // line wider than the block is broken by whole characters.
        let caps = Capabilities {
            color: true,
            glyphs: true,
            width: Some(40),
            markdown: true,
        };
        let mut it = issue();
        it.description = Some(
            "```\n    let x  =  1;\n    abcdefghijklmnopqrstuvwxyz0123456789\n```".to_string(),
        );
        let lines = render(&it, &BTreeMap::new(), 0, &caps);
        assert_eq!(lines[4], "\x1b[1mDESCRIPTION\x1b[0m");
        assert_eq!(
            lines[5..],
            [
                "  ```",
                "      let x  =  1;",
                "      abcdefghijklmnopqrstuvwxyz01234567",
                "      89",
                "  ```",
            ]
        );
    }

    #[test]
    fn a_nested_bullet_keeps_its_indent_under_the_block_indent() {
        // A terminal renders markdown (column-0 bullets only), then wraps: the
        // indented `  - child` is not a bullet and keeps its two spaces, and
        // its continuation aligns to them.
        let caps = Capabilities {
            width: Some(20),
            markdown: true,
            ..glyphs()
        };
        let mut it = issue();
        it.description = Some("- parent\n  - child one two three four five".to_string());
        let lines = render(&it, &BTreeMap::new(), 0, &caps);
        assert_eq!(
            lines[5..],
            ["  • parent", "    - child one two", "    three four five",]
        );
    }

    #[test]
    fn markdown_renders_in_bodies_on_a_terminal_only() {
        let mut it = issue();
        it.description = Some("- a\n# h\n`x`".to_string());
        assert_eq!(
            render_plain(&it)[5..],
            ["  - a", "  # h", "  `x`"],
            "piped bodies stay as stored"
        );
        let terminal = Capabilities {
            width: Some(80),
            markdown: true,
            ..glyphs()
        };
        assert_eq!(
            render(&it, &BTreeMap::new(), 0, &terminal)[5..],
            ["  • a", "  h", "  x"]
        );
    }

    #[test]
    fn control_characters_are_dropped_on_the_terminal_path_and_kept_when_piped() {
        let mut it = issue();
        it.description = Some("a\x1b[31mb".to_string());
        assert_eq!(render_plain(&it)[5], "  a\x1b[31mb");
        let terminal = Capabilities {
            width: Some(80),
            ..glyphs()
        };
        assert_eq!(render(&it, &BTreeMap::new(), 0, &terminal)[5], "  a[31mb");
    }

    #[test]
    fn a_styled_header_paints_the_marker_id_status_and_priority_and_bold_headings() {
        let caps = styled_terminal();
        let lines = render(&issue(), &BTreeMap::new(), 0, &caps);
        assert_eq!(
            lines[0],
            "○ \x1b[38;2;89;194;255mrbd-a1b2\x1b[0m · Fix the thing   \
             [\x1b[38;2;230;180;80mP2\x1b[0m · OPEN]"
        );
        assert_eq!(lines[4], "\x1b[1mDESCRIPTION\x1b[0m");
        assert_eq!(lines[5], "  \x1b[38;2;108;118;128m(none)\x1b[0m");

        let mut blocked = issue();
        blocked.status = "blocked".to_string();
        blocked.priority = 0;
        blocked.labels = vec!["alpha".to_string()];
        let lines = render(&blocked, &BTreeMap::new(), 0, &caps);
        assert_eq!(
            lines[0],
            "\x1b[38;2;240;113;120m●\x1b[0m \x1b[38;2;89;194;255mrbd-a1b2\x1b[0m · Fix the thing   \
             [\x1b[1;38;2;240;113;120mP0\x1b[0m · \x1b[38;2;240;113;120mBLOCKED\x1b[0m]"
        );
        assert_eq!(
            lines[lines
                .iter()
                .position(|line| line.contains("LABELS"))
                .expect("LABELS")],
            "\x1b[1mLABELS\x1b[0m: alpha"
        );
    }

    #[test]
    fn comments_are_relative_on_a_terminal_and_byte_for_byte_when_piped() {
        let mut it = issue();
        it.comments = Some(vec![Comment {
            id: "cmt-1".to_string(),
            issue: "rbd-a1b2".to_string(),
            author: "ada".to_string(),
            created_at: "2026-12-31T09:15:00.000Z".to_string(),
            text: "- a bullet".to_string(),
        }]);
        let now = rbd_core::parse_rfc3339_millis("2026-12-31T09:15:00.000Z").expect("stamp")
            + 2 * 3_600_000;
        let caps = Capabilities {
            width: Some(80),
            markdown: true,
            ..glyphs()
        };
        let lines = render(&it, &BTreeMap::new(), now, &caps);
        let start = lines
            .iter()
            .position(|line| line == "COMMENTS")
            .expect("COMMENTS");
        assert_eq!(
            &lines[start..],
            ["COMMENTS", "ada · 2h ago", "  • a bullet"]
        );
    }

    #[test]
    fn referenced_ids_collects_every_printed_edge_id_sorted_and_deduplicated() {
        let mut it = issue();
        it.edges.blocks.outbound = vec![edge("rbd-cccc"), edge("rbd-bbbb")];
        it.edges.blocks.inbound = vec![edge("rbd-bbbb")];
        it.edges.waits_for.outbound = vec![edge("rbd-llll")];
        // The parent is read through the PARENT_OF inbound side the PARENT
        // section prints, not through a clause of its own.
        it.parent = Some("rbd-ffff".to_string());
        it.edges.parent_of.inbound = vec![edge("rbd-ffff")];
        assert_eq!(
            referenced_ids(&it),
            ["rbd-bbbb", "rbd-cccc", "rbd-ffff", "rbd-llll"]
        );
        assert!(referenced_ids(&issue()).is_empty());
    }

    #[test]
    fn an_on_edge_prints_no_section_and_reads_no_target() {
        // The `ON` edge is a comment attachment (§2): never an edge section,
        // and its ids are not read either.
        let mut it = issue();
        it.edges.on.outbound = vec![edge("rbd-llll")];
        it.edges.on.inbound = vec![edge("cmt-12345678")];
        let targets = targets(&[("rbd-llll", summary("open", "On out"))]);
        let lines = render(&it, &targets, 0, &plain());
        assert!(
            !lines
                .iter()
                .any(|line| line == "ON" || line.contains("On out")),
            "no ON section: {lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.contains("cmt-12345678")),
            "no comment row: {lines:?}"
        );
        assert!(referenced_ids(&it).is_empty(), "{:?}", referenced_ids(&it));
    }

    #[test]
    fn stored_strings_drop_controls_on_the_styled_path_and_stay_verbatim_when_piped() {
        let mut it = issue();
        it.title = "Fix \x1b[31mthing".to_string();
        it.created_by = "ada\x1b[31m".to_string();
        it.assignee = Some("bob\x1b[7m".to_string());
        it.type_ = "bug\x1b[31m".to_string();
        it.close_reason = Some("done\x1b[31m".to_string());
        it.external_ref = Some("https://example.test/\x1b[31m1".to_string());
        it.labels = vec!["alpha\x1b[31m".to_string()];
        it.metadata
            .insert("k\x1b[1m".to_string(), "v\x1b[31m".to_string());
        it.edges.blocks.inbound = vec![edge("rbd-bbbb")];
        let targets = targets(&[("rbd-bbbb", summary("open", "Blocker\x1b[31m"))]);

        // Styled: every stored field lost its escape byte; our own SGR stays.
        let lines = render(&it, &targets, 0, &styled_terminal());
        let joined = lines.join("\n");
        for expected in [
            "Fix [31mthing",
            "Created by: ada[31m",
            "\x1b[38;2;230;180;80mP2\x1b[0m · OPEN]",
            "Assignee: bob[7m",
            "Close reason: done[31m",
            "External: https://example.test/[31m1",
            "\x1b[1mLABELS\x1b[0m: alpha[31m",
            "  k[1m: v[31m",
            "  ○ rbd-bbbb Blocker[31m",
        ] {
            assert!(
                joined.contains(expected),
                "missing {expected:?} in:\n{joined}"
            );
        }
        assert!(!joined.contains("\x1b[31m"), "{joined}");
        assert!(!joined.contains("\x1b[7m"), "{joined}");

        // Piped: the stored bytes are printed as stored.
        let piped = render(&it, &targets, 0, &plain()).join("\n");
        for expected in [
            "Fix \x1b[31mthing",
            "Created by: ada\x1b[31m · Assignee: bob\x1b[7m · Type: bug\x1b[31m",
            "Close reason: done\x1b[31m",
            "External: https://example.test/\x1b[31m1",
            "LABELS: alpha\x1b[31m",
            "  k\x1b[1m: v\x1b[31m",
            "  open rbd-bbbb Blocker\x1b[31m",
        ] {
            assert!(
                piped.contains(expected),
                "missing {expected:?} in:\n{piped}"
            );
        }
    }
}
