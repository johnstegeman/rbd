//! `prime` (`docs/design/remaining-commands.md` section 6): the session
//! context an agent loads once per session.
//!
//! It is read-only and deterministic: no clock, no timestamps in the text, and
//! it states the checkout kind (`where`'s `kind` string). It counts `Issue`
//! nodes only — wisps never count and never appear — and its pending-gate
//! count follows `gate list`: pending gates on closed issues are excluded.
//!
//! Full mode prints the sections in the contract's order (`# rbd active`,
//! workspace line, counts line, `## Your claims`, `## Ready`, `## Memories`,
//! `## Rules`); empty sections are omitted. `--budget` (default
//! [`DEFAULT_PRIME_BUDGET`] characters, measured over the whole emitted text
//! including the `(N ...)` markers) trims later sections first by dropping
//! rows: memories, then ready, then claims. `--lean` ignores `--budget` and
//! caps at [`LEAN_CAP`] characters.

use std::collections::BTreeSet;

use relate::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::gates::list_gates;
use crate::issues::{list_issues, params, run, text, Digest, ListFilter};
use crate::memories::list_memories;
use crate::readiness::{blocked_issues, ready_issues};

/// The default full-mode budget in characters (`remaining-commands.md`
/// section 6).
pub const DEFAULT_PRIME_BUDGET: usize = 6000;

/// The hard cap on lean-mode output in characters.
pub const LEAN_CAP: usize = 700;

/// How many ready digests full mode shows before the `(N more: rbd ready)`
/// marker.
const READY_LIMIT: usize = 10;

/// How many ready digests lean mode shows.
const LEAN_READY_LIMIT: usize = 3;

/// How many characters of memory rows full mode shows in total.
const MEMORIES_CHAR_CAP: usize = 4000;

/// The fixed full-mode Rules text: the five items of section 6 and nothing
/// that names git, commits, pushing or any owner workflow.
pub const RULES_FULL: &str = "track work in rbd; claim an issue before starting it \
(rbd claim <id>); close it with a reason (rbd close <id> --reason ...); record durable \
facts with rbd remember; do not edit files under .rbd/.";

/// The fixed lean-mode Rules text: the same five items on one line.
pub const RULES_LEAN: &str = "rules: track work in rbd; claim an issue before starting it \
(rbd claim <id>); close it with a reason (rbd close <id> --reason ...); record durable \
facts with rbd remember; do not edit files under .rbd/.";

/// The workspace facts `prime` states: the store path, the issue prefix and
/// the checkout kind (`where`'s `kind` string, e.g. `primary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrimeWorkspace {
    pub store: String,
    pub prefix: String,
    pub kind: String,
}

/// The options of one `prime` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimeOptions {
    pub lean: bool,
    pub budget: usize,
}

/// The counts line: `Issue` nodes only, and pending gates on closed issues are
/// not counted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrimeCounts {
    pub open: i64,
    pub ready: i64,
    pub blocked: i64,
    pub in_progress: i64,
    pub gates_pending: i64,
}

/// One memory row shown by `prime`: the key and the text with newlines
/// collapsed to spaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrimeMemory {
    pub key: String,
    pub text: String,
}

/// The memories section: the rows shown and how many were not shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrimeMemories {
    pub shown: Vec<PrimeMemory>,
    pub omitted: usize,
}

/// What full mode omitted from the sections that carry no field of their own
/// in the JSON shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrimeOmitted {
    pub ready: usize,
}

/// The `prime` result: the JSON data and the exact text output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrimeOutput {
    pub mode: String,
    pub workspace: PrimeWorkspace,
    pub counts: PrimeCounts,
    pub claimed: Vec<Digest>,
    pub ready: Vec<Digest>,
    pub memories: PrimeMemories,
    pub omitted: PrimeOmitted,
    pub text: String,
}

/// Build the session context inside the caller's read transaction.
///
/// `Your claims` is `in_progress` issues whose `claimed_by` is `actor`, in
/// `list` order. `Ready` is at most [`READY_LIMIT`] ready digests in `ready`
/// order. `Memories` is the newest `updated_at` first (then key), newlines
/// collapsed to spaces, at most [`MEMORIES_CHAR_CAP`] characters in total.
/// `--budget` trims later sections first by dropping rows (memories, then
/// ready, then claims) and appending the section's `(N ...)` marker; `--lean`
/// ignores `--budget` and caps the text at [`LEAN_CAP`] characters (dropping
/// ready rows first, then claim ids, and finally cutting the text at the cap).
pub fn prime(
    conn: &mut Connection,
    opts: &PrimeOptions,
    workspace: &PrimeWorkspace,
    actor: &str,
) -> Result<PrimeOutput> {
    let ready_all = ready_issues(conn, &ListFilter::default())?;
    let blocked = blocked_issues(conn)?;
    let in_progress = list_issues(
        conn,
        &ListFilter {
            status: Some("in_progress".to_string()),
            ..ListFilter::default()
        },
    )?;
    let claimed_ids = claimed_by(conn, actor)?;
    let claimed: Vec<Digest> = in_progress
        .iter()
        .filter(|digest| claimed_ids.contains(&digest.id))
        .cloned()
        .collect();

    // Ready and blocked partition the open issues (a reason is what makes an
    // open issue blocked), so the open count needs no query of its own.
    let counts = PrimeCounts {
        open: (ready_all.len() + blocked.len()) as i64,
        ready: ready_all.len() as i64,
        blocked: blocked.len() as i64,
        in_progress: in_progress.len() as i64,
        gates_pending: list_gates(conn, None, false)?.len() as i64,
    };

    let memories_all: Vec<PrimeMemory> = list_memories(conn, None)?
        .into_iter()
        .map(|memory| PrimeMemory {
            key: memory.key,
            text: collapse_newlines(&memory.text),
        })
        .collect();

    if opts.lean {
        Ok(lean_output(
            workspace,
            counts,
            claimed,
            ready_all,
            memories_all,
            opts,
        ))
    } else {
        Ok(full_output(
            workspace,
            counts,
            claimed,
            ready_all,
            memories_all,
            opts,
        ))
    }
}

/// The full-mode result: the rows are trimmed (memories, then ready, then
/// claims) until the text fits `opts.budget` or no rows are left (the fixed
/// lines stay, even when they alone exceed the budget).
fn full_output(
    workspace: &PrimeWorkspace,
    counts: PrimeCounts,
    claimed: Vec<Digest>,
    ready_all: Vec<Digest>,
    memories_all: Vec<PrimeMemory>,
    opts: &PrimeOptions,
) -> PrimeOutput {
    let claimed_total = claimed.len();
    let ready_total = ready_all.len();
    let memories_total = memories_all.len();

    let mut ready = ready_all;
    ready.truncate(READY_LIMIT);
    let memories = cap_memories(&memories_all);

    let mut rows = FullRows {
        claimed,
        ready,
        memories,
        claimed_total,
        ready_total,
        memories_total,
    };
    let mut text = render_full(workspace, &counts, &rows);
    while text.chars().count() > opts.budget {
        if !rows.memories.is_empty() {
            rows.memories.pop();
        } else if !rows.ready.is_empty() {
            rows.ready.pop();
        } else if !rows.claimed.is_empty() {
            rows.claimed.pop();
        } else {
            break;
        }
        text = render_full(workspace, &counts, &rows);
    }

    PrimeOutput {
        mode: "full".to_string(),
        workspace: workspace.clone(),
        counts,
        omitted: PrimeOmitted {
            ready: rows.ready_total - rows.ready.len(),
        },
        memories: PrimeMemories {
            shown: rows.memories.clone(),
            omitted: rows.memories_total - rows.memories.len(),
        },
        claimed: rows.claimed.clone(),
        ready: rows.ready.clone(),
        text,
    }
}

/// The lean-mode result: no memories, at most [`LEAN_READY_LIMIT`] ready
/// digests, claim ids only, one rules line; `opts.budget` is ignored.
fn lean_output(
    workspace: &PrimeWorkspace,
    counts: PrimeCounts,
    claimed: Vec<Digest>,
    ready_all: Vec<Digest>,
    memories_all: Vec<PrimeMemory>,
    _opts: &PrimeOptions,
) -> PrimeOutput {
    let ready_total = ready_all.len();
    let mut ready = ready_all;
    ready.truncate(LEAN_READY_LIMIT);
    let mut claimed = claimed;

    let mut text = render_lean(workspace, &counts, &claimed, &ready);
    while text.chars().count() > LEAN_CAP {
        if !ready.is_empty() {
            ready.pop();
        } else if !claimed.is_empty() {
            claimed.pop();
        } else {
            // The fixed lines alone are over the cap (an extraordinarily long
            // store path): cut the text at the cap so the hard limit holds.
            text = text.chars().take(LEAN_CAP).collect();
            break;
        }
        text = render_lean(workspace, &counts, &claimed, &ready);
    }

    PrimeOutput {
        mode: "lean".to_string(),
        workspace: workspace.clone(),
        counts,
        omitted: PrimeOmitted {
            ready: ready_total - ready.len(),
        },
        memories: PrimeMemories {
            shown: Vec::new(),
            omitted: memories_all.len(),
        },
        claimed,
        ready,
        text,
    }
}

/// The rows full mode may drop while trimming to the budget.
struct FullRows {
    claimed: Vec<Digest>,
    ready: Vec<Digest>,
    memories: Vec<PrimeMemory>,
    claimed_total: usize,
    ready_total: usize,
    memories_total: usize,
}

/// The full text: the header, the workspace and counts lines, then each
/// non-empty section in contract order, with a blank line before every `##`
/// heading. Every section with omitted rows carries its `(N ...)` marker.
fn render_full(workspace: &PrimeWorkspace, counts: &PrimeCounts, rows: &FullRows) -> String {
    let mut out = String::new();
    out.push_str("# rbd active\n");
    out.push_str(&workspace_and_counts(workspace, counts));

    if rows.claimed_total > 0 {
        out.push_str("\n## Your claims\n");
        for digest in &rows.claimed {
            out.push_str(&digest_row(digest));
            out.push('\n');
        }
        let omitted = rows.claimed_total - rows.claimed.len();
        if omitted > 0 {
            out.push_str(&format!(
                "({omitted} more: rbd list --status in_progress)\n"
            ));
        }
    }

    if rows.ready_total > 0 {
        out.push_str("\n## Ready\n");
        for digest in &rows.ready {
            out.push_str(&digest_row(digest));
            out.push('\n');
        }
        let omitted = rows.ready_total - rows.ready.len();
        if omitted > 0 {
            out.push_str(&format!("({omitted} more: rbd ready)\n"));
        }
    }

    if rows.memories_total > 0 {
        out.push_str("\n## Memories\n");
        for memory in &rows.memories {
            out.push_str(&format!("{}: {}\n", memory.key, memory.text));
        }
        let omitted = rows.memories_total - rows.memories.len();
        if omitted > 0 {
            out.push_str(&format!("({omitted} memories not shown: rbd memories)\n"));
        }
    }

    out.push_str("\n## Rules\n");
    out.push_str(RULES_FULL);
    out.push('\n');
    out
}

/// The lean text: the workspace and counts lines, the claim ids when there are
/// any, the ready digest rows, then the one-line rules text.
fn render_lean(
    workspace: &PrimeWorkspace,
    counts: &PrimeCounts,
    claimed: &[Digest],
    ready: &[Digest],
) -> String {
    let mut out = workspace_and_counts(workspace, counts);
    if !claimed.is_empty() {
        let ids: Vec<&str> = claimed.iter().map(|digest| digest.id.as_str()).collect();
        out.push_str(&format!("claims: {}\n", ids.join(", ")));
    }
    for digest in ready {
        out.push_str(&format!("ready: {}\n", digest_row(digest)));
    }
    out.push_str(RULES_LEAN);
    out.push('\n');
    out
}

/// The workspace and counts lines (each terminated by a newline): the
/// workspace line carries `where`'s `kind` string.
fn workspace_and_counts(workspace: &PrimeWorkspace, counts: &PrimeCounts) -> String {
    format!(
        "workspace: {} in {} (store {})\n\
         counts: {} open ({} ready, {} blocked), {} in progress, {} pending gates\n",
        workspace.prefix,
        workspace.kind,
        workspace.store,
        counts.open,
        counts.ready,
        counts.blocked,
        counts.in_progress,
        counts.gates_pending
    )
}

/// The digest row of `prime`: `<id> P<n> <type> <title>` (section 6).
fn digest_row(digest: &Digest) -> String {
    format!(
        "{} P{} {} {}",
        digest.id, digest.priority, digest.type_, digest.title
    )
}

/// Keep the leading memory rows whose rendered length fits
/// [`MEMORIES_CHAR_CAP`]; the first row always fits (a memory text is at most
/// 2,048 bytes).
fn cap_memories(memories: &[PrimeMemory]) -> Vec<PrimeMemory> {
    let mut shown = Vec::new();
    let mut used = 0usize;
    for memory in memories {
        let row_chars = memory.key.chars().count() + 2 + memory.text.chars().count() + 1;
        if used + row_chars > MEMORIES_CHAR_CAP {
            break;
        }
        used += row_chars;
        shown.push(memory.clone());
    }
    shown
}

/// Collapse newlines in memory text to single spaces (section 6).
fn collapse_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(' ');
            }
            '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

/// The ids of the `in_progress` issues whose `claimed_by` is `actor`.
fn claimed_by(conn: &mut Connection, actor: &str) -> Result<BTreeSet<String>> {
    let rows = run(
        conn,
        "MATCH (i:Issue {status: 'in_progress'}) WHERE i.claimed_by = $actor RETURN i.name",
        params(&[("actor", text(actor))]),
    )?;
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(crate::issues::opt_str))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(id: &str, type_: &str, title: &str) -> Digest {
        Digest {
            id: id.to_string(),
            title: title.to_string(),
            status: "open".to_string(),
            priority: 2,
            type_: type_.to_string(),
            assignee: None,
            parent: None,
            blocked_by: Vec::new(),
            labels: Vec::new(),
            updated_at: "2026-12-22T17:52:01.123Z".to_string(),
            wisp: false,
        }
    }

    fn workspace(store: &str) -> PrimeWorkspace {
        PrimeWorkspace {
            store: store.to_string(),
            prefix: "rbd".to_string(),
            kind: "primary".to_string(),
        }
    }

    fn counts() -> PrimeCounts {
        PrimeCounts {
            open: 5,
            ready: 3,
            blocked: 2,
            in_progress: 2,
            gates_pending: 1,
        }
    }

    #[test]
    fn full_mode_trims_memories_then_ready_then_claims() {
        let workspace = workspace("/example/.rbd");
        let claimed = vec![
            digest("rbd-aaaa", "task", "Claim one"),
            digest("rbd-bbbb", "task", "Claim two"),
        ];
        let ready = vec![
            digest("rbd-cccc", "task", "Ready one"),
            digest("rbd-dddd", "task", "Ready two"),
            digest("rbd-eeee", "task", "Ready three"),
        ];
        let memories = vec![
            PrimeMemory {
                key: "first-fact".to_string(),
                text: "x".repeat(120),
            },
            PrimeMemory {
                key: "second-fact".to_string(),
                text: "y".repeat(120),
            },
        ];
        let mut opts = PrimeOptions {
            lean: false,
            budget: 100_000,
        };
        let mut out = full_output(
            &workspace,
            counts(),
            claimed.clone(),
            ready.clone(),
            memories.clone(),
            &opts,
        );
        assert_eq!(
            (out.memories.shown.len(), out.ready.len(), out.claimed.len()),
            (2, 3, 2)
        );

        // Budget one character under the text: later sections go first, one
        // row at a time (memories, then ready, then claims), and the markers
        // count as text.
        let mut steps = 0;
        while steps < 20 {
            steps += 1;
            opts.budget = out.text.chars().count() - 1;
            let next = full_output(
                &workspace,
                counts(),
                claimed.clone(),
                ready.clone(),
                memories.clone(),
                &opts,
            );
            if next.memories.shown.len() < out.memories.shown.len() {
                // Memories trim first, whatever else is shown.
            } else if next.ready.len() < out.ready.len() {
                assert_eq!(
                    out.memories.shown.len(),
                    0,
                    "ready rows trim only after every memory row is gone"
                );
            } else if next.claimed.len() < out.claimed.len() {
                assert_eq!(
                    out.memories.shown.len(),
                    0,
                    "claim rows trim only after every memory row is gone"
                );
                assert_eq!(
                    out.ready.len(),
                    0,
                    "claim rows trim only after every ready row is gone"
                );
            } else {
                break; // only the fixed text is left
            }
            out = next;
        }
        assert_eq!(
            (out.memories.shown.len(), out.ready.len(), out.claimed.len()),
            (0, 0, 0)
        );
        assert_eq!(out.memories.omitted, 2);
        assert_eq!(out.omitted.ready, 3);
        assert!(out
            .text
            .contains("(2 more: rbd list --status in_progress)\n"));
        assert!(out.text.contains("(3 more: rbd ready)\n"));
        assert!(out.text.contains("(2 memories not shown: rbd memories)\n"));
    }

    #[test]
    fn lean_mode_ignores_the_budget_and_caps_at_the_lean_cap() {
        let claimed = vec![
            digest("rbd-aaaa", "task", "Claim one"),
            digest("rbd-bbbb", "task", "Claim two"),
        ];
        let ready = vec![
            digest("rbd-cccc", "task", "Ready one"),
            digest("rbd-dddd", "task", "Ready two"),
            digest("rbd-eeee", "task", "Ready three"),
        ];
        let memories = vec![PrimeMemory {
            key: "first-fact".to_string(),
            text: "text".to_string(),
        }];
        let opts = PrimeOptions {
            lean: true,
            budget: 1,
        };

        // `--lean` ignores `--budget`, shows no memories and keeps all short rows.
        let out = lean_output(
            &workspace("/example/.rbd"),
            counts(),
            claimed.clone(),
            ready.clone(),
            memories.clone(),
            &opts,
        );
        assert_eq!(out.mode, "lean");
        assert!(out.memories.shown.is_empty());
        assert_eq!(out.memories.omitted, 1);
        assert_eq!(out.ready.len(), 3);
        assert_eq!(out.claimed.len(), 2);
        assert!(out.text.chars().count() > 1);
        assert!(out.text.chars().count() <= LEAN_CAP);

        // A long store path pushes the text over the cap: ready rows drop
        // first, then claim ids; the cap still holds.
        let long = format!("/{}", "x".repeat(280));
        let out = lean_output(
            &workspace(&long),
            counts(),
            claimed.clone(),
            ready.clone(),
            memories.clone(),
            &opts,
        );
        assert_eq!(out.ready.len(), 2, "one ready row is dropped to fit");
        assert_eq!(out.omitted.ready, 1);
        assert_eq!(out.claimed.len(), 2);
        assert!(out.text.chars().count() <= LEAN_CAP);

        // Nothing else can fit: all rows go, and the fixed text alone is over
        // the cap, so the text is cut at the cap.
        let huge = format!("/{}", "x".repeat(600));
        let out = lean_output(&workspace(&huge), counts(), claimed, ready, memories, &opts);
        assert!(out.ready.is_empty());
        assert!(out.claimed.is_empty());
        assert_eq!(out.omitted.ready, 3);
        assert_eq!(out.text.chars().count(), LEAN_CAP);
    }

    #[test]
    fn newlines_collapse_to_single_spaces() {
        assert_eq!(collapse_newlines("a\nb"), "a b");
        assert_eq!(collapse_newlines("a\r\nb"), "a b");
        assert_eq!(collapse_newlines("a\n\nb"), "a  b");
        assert_eq!(collapse_newlines("no newline"), "no newline");
    }

    #[test]
    fn the_rules_text_mentions_no_owner_workflow() {
        for rules in [RULES_FULL, RULES_LEAN] {
            let lower = rules.to_lowercase();
            for banned in ["git", "commit", "push"] {
                assert!(!lower.contains(banned), "{rules}");
            }
        }
    }
}
