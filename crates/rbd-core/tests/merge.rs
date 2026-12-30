//! The merge rules over in-memory note snapshots (design sections 2.1, 2.3 and
//! 6): the scalar rule with its `updated_at` clock and tie-break, `updated_at`
//! as the merge's clock that is never a conflict, the edge-entry set rule with
//! the per-property scalar rule for entries on both sides, the `labels` set
//! rule, and the append-only `conflicts.jsonl` records the merge produces.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use rbd_core::{
    append_conflict, canonical_text, conflicts_path, merge_notes, read_conflicts, ConflictRecord,
    Note, Prop,
};
use serde_json::json;

const T1: &str = "2026-01-01T00:00:00.001Z";
const T2: &str = "2026-01-01T00:00:00.002Z";
const T3: &str = "2026-01-01T00:00:00.003Z";

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A fresh directory under the system temp dir, unique per call so tests in
/// one binary can run in parallel.
fn temp_dir(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rbd-merge-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    root
}

fn text(value: &str) -> Prop {
    Prop::Text(value.to_string())
}

fn list(items: &[&str]) -> Prop {
    Prop::List(items.iter().map(|item| item.to_string()).collect())
}

/// One note with the given properties and no edges. Every test note is the
/// One note with the given label, id and properties, and no edges.
fn labelled_note(label: &str, name: &str, props: &[(&str, Prop)]) -> Note {
    Note {
        label: label.to_string(),
        name: name.to_string(),
        props: props
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
        edges: BTreeMap::new(),
    }
}

/// One note with the given properties and no edges. Every test note is the
/// same Issue `rbd-abc` unless it says otherwise.
fn note(props: &[(&str, Prop)]) -> Note {
    labelled_note("Issue", "rbd-abc", props)
}

/// The note with one outgoing edge, its key the label-qualified ref the note
/// writes.
fn with_edge(mut note: Note, edge_type: &str, target: &str, props: &[(&str, Prop)]) -> Note {
    note.edges.insert(
        (edge_type.to_string(), target.to_string()),
        props
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    );
    note
}

fn prop<'a>(note: &'a Note, key: &str) -> Option<&'a Prop> {
    note.props.get(key)
}

// --- the scalar rule (design 2.1 rules 1 and 2) ----------------------------

#[test]
fn one_sided_field_change_wins_without_a_record() {
    let base = note(&[("title", text("old")), ("updated_at", text(T1))]);
    let ours = note(&[("title", text("new")), ("updated_at", text(T2))]);
    let theirs = note(&[("title", text("old")), ("updated_at", text(T1))]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    assert_eq!(prop(&merged, "title"), Some(&text("new")));
    assert!(records.is_empty(), "{records:?}");
}

#[test]
fn later_updated_at_wins_a_field_changed_on_both_sides() {
    let base = note(&[("title", text("base")), ("updated_at", text(T1))]);
    let ours = note(&[("title", text("A")), ("updated_at", text(T1))]);
    let theirs = note(&[("title", text("B")), ("updated_at", text(T2))]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    assert_eq!(prop(&merged, "title"), Some(&text("B")));
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.field.as_deref(), Some("title"));
    assert_eq!(record.id, "rbd-abc");
    assert_eq!(record.kept, json!("B"));
    assert_eq!(record.lost, json!("A"));
    assert_eq!(record.at, "", "the caller fills the timestamp");
    assert_eq!(record.sync, "", "the caller fills the sync sha");
    assert_eq!(record.actor, "", "the caller fills the actor");
    assert_eq!(
        record.detail,
        json!({"clocks": {"ours": T1, "theirs": T2}}),
        "the record carries both sides' note clocks"
    );

    // The same sides swapped still settle on the later clock: the clocks in
    // the record swap with the sides, the decision does not.
    let (merged, records) = merge_notes(Some(&base), &theirs, &ours);
    assert_eq!(prop(&merged, "title"), Some(&text("B")));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kept, json!("B"));
    assert_eq!(records[0].lost, json!("A"));
    assert_eq!(
        records[0].detail,
        json!({"clocks": {"ours": T2, "theirs": T1}})
    );
}

#[test]
fn equal_clocks_tie_break_by_the_larger_canonical_text() {
    let base = note(&[("title", text("base")), ("updated_at", text(T1))]);
    let ours = note(&[("title", text("A")), ("updated_at", text(T2))]);
    let theirs = note(&[("title", text("B")), ("updated_at", text(T2))]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);
    assert_eq!(prop(&merged, "title"), Some(&text("B")));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kept, json!("B"));
    assert_eq!(records[0].lost, json!("A"));

    // Null (an absent value) is the smallest of all.
    let removed_by_ours = note(&[("updated_at", text(T2))]);
    let set_by_theirs = note(&[("title", text("Z")), ("updated_at", text(T2))]);
    let (merged, records) = merge_notes(Some(&base), &removed_by_ours, &set_by_theirs);
    assert_eq!(prop(&merged, "title"), Some(&text("Z")));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kept, json!("Z"));
    assert_eq!(records[0].lost, json!(null));

    // And the other way round: whichever side removed it still loses.
    let (merged, records) = merge_notes(Some(&base), &set_by_theirs, &removed_by_ours);
    assert_eq!(prop(&merged, "title"), Some(&text("Z")));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kept, json!("Z"));
    assert_eq!(records[0].lost, json!(null));
}

#[test]
fn missing_updated_at_is_the_oldest_clock() {
    let base = note(&[("title", text("base")), ("updated_at", text(T1))]);
    let ours = note(&[("title", text("A"))]);
    let theirs = note(&[("title", text("B")), ("updated_at", text(T1))]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    assert_eq!(prop(&merged, "title"), Some(&text("B")));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kept, json!("B"));
    assert_eq!(records[0].lost, json!("A"));
}

// --- updated_at is the clock of the merge (design 2.1 rule 4) --------------

#[test]
fn updated_at_is_the_max_and_never_a_conflict() {
    let base = note(&[("title", text("t")), ("updated_at", text(T1))]);
    let ours = note(&[("title", text("t2")), ("updated_at", text(T3))]);
    let theirs = note(&[("title", text("t")), ("updated_at", text(T2))]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);
    assert_eq!(prop(&merged, "updated_at"), Some(&text(T3)));
    assert!(records.is_empty(), "{records:?}");

    // The max of the two, not the winner's clock: ours is the older side here.
    let (merged, records) = merge_notes(Some(&base), &theirs, &ours);
    assert_eq!(prop(&merged, "updated_at"), Some(&text(T3)));
    assert!(records.is_empty(), "{records:?}");

    // Both frontmatter clocks newer than the base's: still no record.
    let base = note(&[("updated_at", text(T1))]);
    let ours = note(&[("updated_at", text(T2))]);
    let theirs = note(&[("updated_at", text(T3))]);
    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);
    assert_eq!(prop(&merged, "updated_at"), Some(&text(T3)));
    assert!(records.is_empty(), "{records:?}");

    // Nobody has one: the property stays absent.
    let (merged, records) = merge_notes(Some(&base), &note(&[]), &note(&[]));
    assert_eq!(prop(&merged, "updated_at"), None);
    assert!(records.is_empty(), "{records:?}");
}

// --- the status group (design 2.1 rule 3) ---------------------------------

#[test]
fn status_group_is_taken_as_one_unit() {
    let base = note(&[("status", text("open")), ("updated_at", text(T1))]);
    let ours = note(&[
        ("status", text("closed")),
        ("closed_at", text(T3)),
        ("close_reason", text("done")),
        ("updated_at", text(T3)),
    ]);
    let theirs = note(&[("status", text("in_progress")), ("updated_at", text(T2))]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    assert_eq!(prop(&merged, "status"), Some(&text("closed")));
    assert_eq!(prop(&merged, "closed_at"), Some(&text(T3)));
    assert_eq!(prop(&merged, "close_reason"), Some(&text("done")));
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.field.as_deref(), Some("status"));
    assert_eq!(record.id, "rbd-abc");
    assert_eq!(record.kept, json!("closed"));
    assert_eq!(record.lost, json!("in_progress"));
    assert_eq!(record.detail, json!({"clocks": {"ours": T3, "theirs": T2}}));

    // Side order does not change the answer: the later clock still chooses the
    // whole group, and nothing of the loser's group (no `closed_at`) arrives.
    let (merged, records) = merge_notes(Some(&base), &theirs, &ours);
    assert_eq!(prop(&merged, "status"), Some(&text("closed")));
    assert_eq!(prop(&merged, "closed_at"), Some(&text(T3)));
    assert_eq!(prop(&merged, "close_reason"), Some(&text("done")));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kept, json!("closed"));
    assert_eq!(records[0].lost, json!("in_progress"));
    assert_eq!(
        records[0].detail,
        json!({"clocks": {"ours": T2, "theirs": T3}})
    );

    // The losing side's companions do not survive the choice: the later side
    // set `deferred` and nothing of the closing side's `closed_at` or
    // `close_reason` comes with the status.
    let deferred = note(&[("status", text("deferred")), ("updated_at", text(T3))]);
    let closing = note(&[
        ("status", text("closed")),
        ("closed_at", text(T2)),
        ("close_reason", text("done")),
        ("updated_at", text(T2)),
    ]);
    let (merged, records) = merge_notes(Some(&base), &deferred, &closing);
    assert_eq!(prop(&merged, "status"), Some(&text("deferred")));
    assert_eq!(prop(&merged, "closed_at"), None);
    assert_eq!(prop(&merged, "close_reason"), None);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kind, "field");
    assert_eq!(records[0].field.as_deref(), Some("status"));
    assert_eq!(records[0].kept, json!("deferred"));
    assert_eq!(records[0].lost, json!("closed"));
    // One side's group never borrows the other's `closed_at`: reopening takes
    // the whole group, so the closed issue comes out with no close metadata.
    let closed = note(&[
        ("status", text("closed")),
        ("closed_at", text(T1)),
        ("close_reason", text("done")),
        ("updated_at", text(T1)),
    ]);
    let reopened = note(&[("status", text("open")), ("updated_at", text(T2))]);
    let (merged, records) = merge_notes(Some(&closed), &reopened, &closed);
    assert_eq!(prop(&merged, "status"), Some(&text("open")));
    assert_eq!(prop(&merged, "closed_at"), None);
    assert_eq!(prop(&merged, "close_reason"), None);
    assert!(records.is_empty(), "{records:?}");
}

#[test]
fn gate_state_group_is_taken_as_one_unit() {
    let base = labelled_note(
        "Gate",
        "rbd-g1",
        &[("state", text("pending")), ("updated_at", text(T1))],
    );
    let ours = labelled_note(
        "Gate",
        "rbd-g1",
        &[
            ("state", text("passed")),
            ("checked_at", text(T3)),
            ("updated_at", text(T3)),
        ],
    );
    let theirs = labelled_note(
        "Gate",
        "rbd-g1",
        &[("state", text("failed")), ("updated_at", text(T2))],
    );

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    assert_eq!(prop(&merged, "state"), Some(&text("passed")));
    assert_eq!(prop(&merged, "checked_at"), Some(&text(T3)));
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.field.as_deref(), Some("state"));
    assert_eq!(record.id, "rbd-g1");
    assert_eq!(record.kept, json!("passed"));
    assert_eq!(record.lost, json!("failed"));
    assert_eq!(record.detail, json!({"clocks": {"ours": T3, "theirs": T2}}));
    // The losing gate's `checked_at` does not come along: the later side's
    // `state` group is the whole answer.
    let failed = labelled_note(
        "Gate",
        "rbd-g1",
        &[("state", text("failed")), ("updated_at", text(T3))],
    );
    let passed = labelled_note(
        "Gate",
        "rbd-g1",
        &[
            ("state", text("passed")),
            ("checked_at", text(T2)),
            ("updated_at", text(T2)),
        ],
    );
    let (merged, records) = merge_notes(Some(&base), &failed, &passed);
    assert_eq!(prop(&merged, "state"), Some(&text("failed")));
    assert_eq!(prop(&merged, "checked_at"), None);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kept, json!("failed"));
    assert_eq!(records[0].lost, json!("passed"));
}

// --- the typed gate scalars (ADR 0020, design ruling 11) -------------------

#[test]
fn gate_timeout_and_await_id_merge_as_plain_scalars() {
    // A timer gate changed on both sides: `timeout` is a plain scalar under
    // sync.md rules 5 and 7, so the later note clock wins it and a `field`
    // record is appended. The status group (`state`, `checked_at`) still moves
    // whole, beside the new scalar.
    let base = labelled_note(
        "Gate",
        "rbd-g1",
        &[
            ("state", text("pending")),
            ("type", text("timer")),
            ("timeout", text("30m")),
            ("updated_at", text(T1)),
        ],
    );
    let ours = labelled_note(
        "Gate",
        "rbd-g1",
        &[
            ("state", text("pending")),
            ("type", text("timer")),
            ("timeout", text("15m")),
            ("updated_at", text(T3)),
        ],
    );
    let theirs = labelled_note(
        "Gate",
        "rbd-g1",
        &[
            ("state", text("pending")),
            ("type", text("timer")),
            ("timeout", text("45m")),
            ("updated_at", text(T2)),
        ],
    );

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    assert_eq!(
        prop(&merged, "timeout"),
        Some(&text("15m")),
        "the later note clock wins the timeout"
    );
    assert_eq!(prop(&merged, "type"), Some(&text("timer")));
    assert_eq!(prop(&merged, "state"), Some(&text("pending")));
    assert_eq!(prop(&merged, "updated_at"), Some(&text(T3)));
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.id, "rbd-g1");
    assert_eq!(record.field.as_deref(), Some("timeout"));
    assert_eq!(record.kept, json!("15m"));
    assert_eq!(record.lost, json!("45m"));
    assert_eq!(record.detail, json!({"clocks": {"ours": T3, "theirs": T2}}));
    // Swapped sides settle on the same note.
    assert_eq!(
        merge_notes(Some(&base), &theirs, &ours).0,
        merged,
        "the merge converges whichever side is ours"
    );

    // Our side resolved the gate while both sides changed the timeout: the
    // status group still comes whole from the later clock's side and the
    // timeout follows the same later clock as its own plain scalar.
    let base = labelled_note(
        "Gate",
        "rbd-g1",
        &[
            ("state", text("pending")),
            ("type", text("timer")),
            ("timeout", text("30m")),
            ("updated_at", text(T1)),
        ],
    );
    let ours = labelled_note(
        "Gate",
        "rbd-g1",
        &[
            ("state", text("passed")),
            ("type", text("timer")),
            ("timeout", text("15m")),
            ("checked_at", text(T3)),
            ("updated_at", text(T3)),
        ],
    );
    let theirs = labelled_note(
        "Gate",
        "rbd-g1",
        &[
            ("state", text("failed")),
            ("type", text("timer")),
            ("timeout", text("45m")),
            ("checked_at", text(T2)),
            ("updated_at", text(T2)),
        ],
    );

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    assert_eq!(prop(&merged, "state"), Some(&text("passed")));
    assert_eq!(
        prop(&merged, "checked_at"),
        Some(&text(T3)),
        "the status group comes whole from the later clock's side"
    );
    assert_eq!(prop(&merged, "timeout"), Some(&text("15m")));
    assert_eq!(prop(&merged, "updated_at"), Some(&text(T3)));
    let fields: Vec<(&str, &serde_json::Value, &serde_json::Value)> = records
        .iter()
        .filter(|record| record.kind == "field")
        .map(|record| {
            (
                record.field.as_deref().unwrap_or(""),
                &record.kept,
                &record.lost,
            )
        })
        .collect();
    assert_eq!(
        fields,
        vec![
            ("state", &json!("passed"), &json!("failed")),
            ("timeout", &json!("15m"), &json!("45m")),
        ],
        "{records:?}"
    );

    // Two sides created the same Gate id on different clones: an add/add with
    // different `created_at` is an id collision. `await_id` is a plain scalar
    // with an empty base, so the later note clock wins it with a `field`
    // record; the identity comes from the earlier side, and the id_collision
    // record carries both originals once the driver fills them.
    let ours = labelled_note(
        "Gate",
        "rbd-g2",
        &[
            ("created_at", text(T2)),
            ("created_by", text("grace")),
            ("type", text("gh:pr")),
            ("state", text("pending")),
            ("await_id", text("10")),
            ("updated_at", text(T2)),
        ],
    );
    let theirs = labelled_note(
        "Gate",
        "rbd-g2",
        &[
            ("created_at", text(T1)),
            ("created_by", text("ada")),
            ("type", text("gh:pr")),
            ("state", text("pending")),
            ("await_id", text("42")),
            ("updated_at", text(T1)),
        ],
    );

    let (merged, records) = merge_notes(None, &ours, &theirs);

    assert_eq!(
        prop(&merged, "created_at"),
        Some(&text(T1)),
        "the identity comes from the earlier created_at"
    );
    assert_eq!(prop(&merged, "created_by"), Some(&text("ada")));
    assert_eq!(prop(&merged, "type"), Some(&text("gh:pr")));
    assert_eq!(
        prop(&merged, "await_id"),
        Some(&text("10")),
        "the later note clock wins the await_id on an add/add"
    );
    assert_eq!(prop(&merged, "updated_at"), Some(&text(T2)));
    let field = records
        .iter()
        .find(|record| record.kind == "field")
        .unwrap_or_else(|| panic!("a field record for await_id: {records:?}"));
    assert_eq!(field.id, "rbd-g2");
    assert_eq!(field.field.as_deref(), Some("await_id"));
    assert_eq!(field.kept, json!("10"));
    assert_eq!(field.lost, json!("42"));
    assert_eq!(field.detail, json!({"clocks": {"ours": T2, "theirs": T1}}));
    let collided = records
        .iter()
        .find(|record| record.kind == "id_collision")
        .unwrap_or_else(|| panic!("an id_collision record: {records:?}"));
    assert_eq!(collided.id, "rbd-g2");
    assert_eq!(
        collided.detail,
        json!({}),
        "the driver fills both original notes"
    );
    // Swapped sides settle on the same note.
    let (swapped, records) = merge_notes(None, &theirs, &ours);
    assert_eq!(
        swapped, merged,
        "the add/add converges whichever side is ours"
    );
    assert!(
        records.iter().any(|record| record.kind == "id_collision"),
        "{records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.kind == "field" && record.kept == json!("10")),
        "{records:?}"
    );
}

// --- the claim group (design 2.2) ------------------------------------------

#[test]
fn one_side_claim_change_wins() {
    // Only ours claimed: its claim (and its `in_progress`) is the result, with
    // no record.
    let base = note(&[("status", text("open")), ("updated_at", text(T1))]);
    let claimed = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T2)),
        ("updated_at", text(T2)),
    ]);

    let (merged, records) = merge_notes(Some(&base), &claimed, &base);
    assert_eq!(prop(&merged, "claimed_by"), Some(&text("ada")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T2)));
    assert_eq!(prop(&merged, "status"), Some(&text("in_progress")));
    assert!(records.is_empty(), "{records:?}");

    // Only theirs released: the release is the result.
    let held = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T1)),
        ("updated_at", text(T1)),
    ]);
    let released = note(&[("status", text("open")), ("updated_at", text(T2))]);
    let (merged, records) = merge_notes(Some(&held), &held, &released);
    assert_eq!(prop(&merged, "claimed_by"), None);
    assert_eq!(prop(&merged, "claimed_at"), None);
    assert_eq!(prop(&merged, "status"), Some(&text("open")));
    assert!(records.is_empty(), "{records:?}");

    // Neither side changed the claim: the base's claim stands.
    let (merged, records) = merge_notes(Some(&held), &held, &held);
    assert_eq!(prop(&merged, "claimed_by"), Some(&text("ada")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T1)));
    assert!(records.is_empty(), "{records:?}");
}

#[test]
fn both_new_claims_keep_the_earlier_claimed_at_and_record_the_loser() {
    let base = note(&[("status", text("open")), ("updated_at", text(T1))]);
    let ours = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T2)),
        ("updated_at", text(T2)),
    ]);
    let theirs = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("grace")),
        ("claimed_at", text(T3)),
        ("updated_at", text(T3)),
    ]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    assert_eq!(prop(&merged, "claimed_by"), Some(&text("ada")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T2)));
    assert_eq!(prop(&merged, "status"), Some(&text("in_progress")));
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "claim");
    assert_eq!(record.field.as_deref(), Some("claimed_at"));
    assert_eq!(record.id, "rbd-abc");
    assert_eq!(record.kept, json!(T2));
    assert_eq!(record.lost, json!(T3));
    assert_eq!(
        record.detail,
        json!({
            "clocks": {"ours": T2, "theirs": T3},
            "claimed_by": {"ours": "ada", "theirs": "grace"},
        })
    );

    // The later note clock does not decide this one, and the sides swapped
    // settle on the same claim.
    let (merged, records) = merge_notes(Some(&base), &theirs, &ours);
    assert_eq!(prop(&merged, "claimed_by"), Some(&text("ada")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T2)));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kept, json!(T2));
    assert_eq!(records[0].lost, json!(T3));
    assert_eq!(
        records[0].detail,
        json!({
            "clocks": {"ours": T3, "theirs": T2},
            "claimed_by": {"ours": "grace", "theirs": "ada"},
        })
    );
}

#[test]
fn equal_claimed_at_keeps_the_smaller_claimed_by() {
    let base = note(&[("status", text("open")), ("updated_at", text(T1))]);
    let ours = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("grace")),
        ("claimed_at", text(T2)),
        ("updated_at", text(T2)),
    ]);
    let theirs = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T2)),
        ("updated_at", text(T2)),
    ]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    assert_eq!(prop(&merged, "claimed_by"), Some(&text("ada")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T2)));
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "claim");
    assert_eq!(record.field.as_deref(), Some("claimed_at"));
    // The record's field is `claimed_at`, so its kept/lost are the two claims'
    // equal timestamps; the detail names the actor that lost.
    assert_eq!(record.kept, json!(T2));
    assert_eq!(record.lost, json!(T2));
    assert_eq!(
        record.detail,
        json!({
            "clocks": {"ours": T2, "theirs": T2},
            "claimed_by": {"ours": "grace", "theirs": "ada"},
        })
    );

    // Swapped sides keep the same actor.
    let (merged, records) = merge_notes(Some(&base), &theirs, &ours);
    assert_eq!(prop(&merged, "claimed_by"), Some(&text("ada")));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kind, "claim");
}

#[test]
fn a_new_claim_beats_a_release_and_records_claim_over_release() {
    // The base has ada holding the claim. Ours released it; theirs released
    // and claimed again as grace.
    let base = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T1)),
        ("updated_at", text(T1)),
    ]);
    let released = note(&[("status", text("open")), ("updated_at", text(T3))]);
    let reclaimed = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("grace")),
        ("claimed_at", text(T2)),
        ("updated_at", text(T2)),
    ]);

    let (merged, records) = merge_notes(Some(&base), &released, &reclaimed);

    assert_eq!(prop(&merged, "claimed_by"), Some(&text("grace")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T2)));
    // Ours was the later side, so its `open` won the status group; the claim
    // that survived is normalised back to `in_progress`.
    assert_eq!(prop(&merged, "status"), Some(&text("in_progress")));
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "claim_over_release");
    assert_eq!(record.field.as_deref(), Some("claimed_at"));
    assert_eq!(record.id, "rbd-abc");
    assert_eq!(record.kept, json!(T2));
    assert_eq!(record.lost, json!(null));
    assert_eq!(
        record.detail,
        json!({
            "clocks": {"ours": T3, "theirs": T2},
            "claimed_by": {"ours": null, "theirs": "grace"},
        })
    );

    // Swapped sides: the claim still wins, the status is theirs' `open`
    // normalised, and the record names the sides as they came.
    let (merged, records) = merge_notes(Some(&base), &reclaimed, &released);
    assert_eq!(prop(&merged, "claimed_by"), Some(&text("grace")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T2)));
    assert_eq!(prop(&merged, "status"), Some(&text("in_progress")));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kind, "claim_over_release");
    assert_eq!(
        records[0].detail,
        json!({
            "clocks": {"ours": T2, "theirs": T3},
            "claimed_by": {"ours": "grace", "theirs": null},
        })
    );
}

#[test]
fn a_claim_with_open_status_becomes_in_progress() {
    // `update --status open` leaves the claim fields alone: the merged note
    // has a claim on an `open` issue and is normalised back to `in_progress`.
    let base = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T1)),
        ("updated_at", text(T1)),
    ]);
    let ours = note(&[
        ("status", text("open")),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T1)),
        ("updated_at", text(T2)),
    ]);

    let (merged, records) = merge_notes(Some(&base), &ours, &base);

    assert_eq!(prop(&merged, "status"), Some(&text("in_progress")));
    assert_eq!(prop(&merged, "claimed_by"), Some(&text("ada")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T1)));
    assert!(records.is_empty(), "{records:?}");
}

#[test]
fn in_progress_without_a_claim_becomes_open() {
    // `update --status in_progress` sets the status without a claim.
    let base = note(&[("status", text("open")), ("updated_at", text(T1))]);
    let ours = note(&[("status", text("in_progress")), ("updated_at", text(T2))]);

    let (merged, records) = merge_notes(Some(&base), &ours, &base);

    assert_eq!(prop(&merged, "status"), Some(&text("open")));
    assert_eq!(prop(&merged, "claimed_by"), None);
    assert_eq!(prop(&merged, "claimed_at"), None);
    assert!(records.is_empty(), "{records:?}");

    // A `closed` issue keeps its claim: every other combination is left.
    let held = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T1)),
        ("updated_at", text(T1)),
    ]);
    let closed = note(&[
        ("status", text("closed")),
        ("closed_at", text(T2)),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T1)),
        ("updated_at", text(T2)),
    ]);
    let (merged, records) = merge_notes(Some(&held), &closed, &held);
    assert_eq!(prop(&merged, "status"), Some(&text("closed")));
    assert_eq!(prop(&merged, "closed_at"), Some(&text(T2)));
    assert_eq!(prop(&merged, "claimed_by"), Some(&text("ada")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T1)));
    assert!(records.is_empty(), "{records:?}");
}

#[test]
fn close_versus_claim_is_last_write_on_status() {
    let base = note(&[("status", text("open")), ("updated_at", text(T1))]);
    let closed = note(&[
        ("status", text("closed")),
        ("closed_at", text(T2)),
        ("close_reason", text("done")),
        ("updated_at", text(T2)),
    ]);
    let claimed = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("grace")),
        ("claimed_at", text(T3)),
        ("updated_at", text(T3)),
    ]);

    // The claim is the later write: its status group stands, and the claim is
    // kept, so the issue is in progress with no close metadata.
    let (merged, records) = merge_notes(Some(&base), &closed, &claimed);
    assert_eq!(prop(&merged, "status"), Some(&text("in_progress")));
    assert_eq!(prop(&merged, "closed_at"), None);
    assert_eq!(prop(&merged, "close_reason"), None);
    assert_eq!(prop(&merged, "claimed_by"), Some(&text("grace")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T3)));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kind, "field");
    assert_eq!(records[0].field.as_deref(), Some("status"));
    assert_eq!(records[0].kept, json!("in_progress"));
    assert_eq!(records[0].lost, json!("closed"));

    // The close is the later write: `closed` stands, and a closed issue keeps
    // the claim the claim group chose.
    let later_close = note(&[
        ("status", text("closed")),
        ("closed_at", text(T3)),
        ("close_reason", text("done")),
        ("updated_at", text(T3)),
    ]);
    let earlier_claim = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("grace")),
        ("claimed_at", text(T2)),
        ("updated_at", text(T2)),
    ]);
    let (merged, records) = merge_notes(Some(&base), &later_close, &earlier_claim);
    assert_eq!(prop(&merged, "status"), Some(&text("closed")));
    assert_eq!(prop(&merged, "closed_at"), Some(&text(T3)));
    assert_eq!(prop(&merged, "close_reason"), Some(&text("done")));
    assert_eq!(prop(&merged, "claimed_by"), Some(&text("grace")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T2)));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kind, "field");
    assert_eq!(records[0].field.as_deref(), Some("status"));
    assert_eq!(records[0].kept, json!("closed"));
    assert_eq!(records[0].lost, json!("in_progress"));
}

// --- add/add (design 2.4) --------------------------------------------------

#[test]
fn add_add_with_the_same_identity_merges_without_a_record() {
    // A repeated sync of the same created note: both sides carry the same
    // `created_at` and `created_by`, so this is the same note created twice
    // and the normal rules merge it.
    let ours = note(&[
        ("created_at", text(T1)),
        ("created_by", text("ada")),
        ("title", text("same")),
        ("updated_at", text(T2)),
    ]);
    let theirs = note(&[
        ("created_at", text(T1)),
        ("created_by", text("ada")),
        ("title", text("same")),
        ("updated_at", text(T2)),
    ]);

    let (merged, records) = merge_notes(None, &ours, &theirs);

    assert_eq!(prop(&merged, "title"), Some(&text("same")));
    assert_eq!(prop(&merged, "created_at"), Some(&text(T1)));
    assert_eq!(prop(&merged, "created_by"), Some(&text("ada")));
    assert!(records.is_empty(), "{records:?}");

    // Differing content still merges by the normal rules (a `field` record
    // for the title), and never records an id collision.
    let theirs = note(&[
        ("created_at", text(T1)),
        ("created_by", text("ada")),
        ("title", text("theirs")),
        ("updated_at", text(T3)),
    ]);
    let (merged, records) = merge_notes(None, &ours, &theirs);
    assert_eq!(prop(&merged, "title"), Some(&text("theirs")));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kind, "field");
    assert_eq!(records[0].field.as_deref(), Some("title"));
}

#[test]
fn add_add_with_different_identity_records_an_id_collision() {
    // Ours was created later but updated earlier; theirs has the earlier
    // `created_at`, so theirs keeps the identity while ours wins the title on
    // the later `updated_at`.
    let ours = note(&[
        ("created_at", text(T2)),
        ("created_by", text("grace")),
        ("title", text("ours")),
        ("updated_at", text(T2)),
    ]);
    let theirs = note(&[
        ("created_at", text(T1)),
        ("created_by", text("ada")),
        ("title", text("theirs")),
        ("updated_at", text(T1)),
    ]);

    let (merged, records) = merge_notes(None, &ours, &theirs);

    assert_eq!(
        prop(&merged, "created_at"),
        Some(&text(T1)),
        "the identity comes from the earlier created_at"
    );
    assert_eq!(prop(&merged, "created_by"), Some(&text("ada")));
    assert_eq!(
        prop(&merged, "title"),
        Some(&text("ours")),
        "everything else merges by the normal rules with an empty base"
    );
    assert_eq!(prop(&merged, "updated_at"), Some(&text(T2)));

    // Only the title is a field conflict: `created_at` and `created_by` are
    // the identity, never a scalar conflict of their own.
    let fields: Vec<&str> = records
        .iter()
        .filter(|record| record.kind == "field")
        .filter_map(|record| record.field.as_deref())
        .collect();
    assert_eq!(fields, vec!["title"], "{records:?}");

    let collided = records
        .iter()
        .find(|record| record.kind == "id_collision")
        .unwrap_or_else(|| panic!("an id_collision record: {records:?}"));
    assert_eq!(collided.id, "rbd-abc");
    assert_eq!(collided.field, None);
    assert_eq!(collided.kept, json!(null));
    assert_eq!(collided.lost, json!(null));
    assert_eq!(collided.detail, json!({}), "the driver fills the originals");
    assert_eq!(collided.at, "", "the caller fills the timestamp");
    assert_eq!(collided.sync, "", "the caller fills the sync sha");
    assert_eq!(collided.actor, "", "the caller fills the actor");

    // Swapped sides settle on the same note and the same identity.
    let (swapped, records) = merge_notes(None, &theirs, &ours);
    assert_eq!(prop(&swapped, "created_at"), Some(&text(T1)));
    assert_eq!(prop(&swapped, "created_by"), Some(&text("ada")));
    assert_eq!(prop(&swapped, "title"), Some(&text("ours")));
    assert!(
        records.iter().any(|record| record.kind == "id_collision"),
        "{records:?}"
    );
}

#[test]
fn id_collision_equal_created_at_keeps_the_larger_created_by() {
    let ours = note(&[
        ("created_at", text(T1)),
        ("created_by", text("ada")),
        ("title", text("same")),
        ("updated_at", text(T2)),
    ]);
    let theirs = note(&[
        ("created_at", text(T1)),
        ("created_by", text("grace")),
        ("title", text("same")),
        ("updated_at", text(T2)),
    ]);

    let (merged, records) = merge_notes(None, &ours, &theirs);

    assert_eq!(prop(&merged, "created_at"), Some(&text(T1)));
    assert_eq!(
        prop(&merged, "created_by"),
        Some(&text("grace")),
        "an equal created_at tie breaks by the larger created_by"
    );
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kind, "id_collision");

    // Whichever side is ours, the larger created_by keeps the identity.
    let (swapped, _) = merge_notes(None, &theirs, &ours);
    assert_eq!(prop(&swapped, "created_at"), Some(&text(T1)));
    assert_eq!(prop(&swapped, "created_by"), Some(&text("grace")));
}

#[test]
fn add_add_of_a_child_id_records_an_id_collision_under_the_child_name() {
    let ours = labelled_note(
        "Issue",
        "rbd-abc.1",
        &[
            ("created_at", text(T2)),
            ("created_by", text("grace")),
            ("title", text("ours")),
            ("updated_at", text(T2)),
        ],
    );
    let theirs = labelled_note(
        "Issue",
        "rbd-abc.1",
        &[
            ("created_at", text(T1)),
            ("created_by", text("ada")),
            ("title", text("theirs")),
            ("updated_at", text(T1)),
        ],
    );

    let (merged, records) = merge_notes(None, &ours, &theirs);

    assert_eq!(merged.label, "Issue");
    assert_eq!(merged.name, "rbd-abc.1");
    assert_eq!(prop(&merged, "created_at"), Some(&text(T1)));
    assert_eq!(prop(&merged, "created_by"), Some(&text("ada")));
    let collided = records
        .iter()
        .find(|record| record.kind == "id_collision")
        .unwrap_or_else(|| panic!("an id_collision record: {records:?}"));
    assert_eq!(collided.id, "rbd-abc.1");
}

#[test]
fn id_collision_takes_the_label_and_name_from_the_identity_side() {
    let ours = labelled_note(
        "Wisp",
        "rbd-w2",
        &[
            ("created_at", text(T2)),
            ("created_by", text("grace")),
            ("updated_at", text(T2)),
        ],
    );
    let theirs = labelled_note(
        "Wisp",
        "rbd-w1",
        &[
            ("created_at", text(T1)),
            ("created_by", text("ada")),
            ("updated_at", text(T1)),
        ],
    );

    let (merged, records) = merge_notes(None, &ours, &theirs);

    assert_eq!(merged.label, "Wisp");
    assert_eq!(merged.name, "rbd-w1");
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kind, "id_collision");
    assert_eq!(records[0].id, "rbd-w1");
}

#[test]
fn an_add_add_claim_with_no_base_claim_is_kept_without_a_release_record() {
    // With no base there was no claim to release: the side with no claim did
    // not release one, so the claiming side wins as the one side that changed
    // the claim, and no `claim_over_release` record is written.
    let ours = note(&[
        ("created_at", text(T1)),
        ("created_by", text("ada")),
        ("status", text("in_progress")),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T2)),
        ("updated_at", text(T2)),
    ]);
    let theirs = note(&[
        ("created_at", text(T1)),
        ("created_by", text("ada")),
        ("status", text("open")),
        ("updated_at", text(T3)),
    ]);

    let (merged, records) = merge_notes(None, &ours, &theirs);

    assert_eq!(prop(&merged, "claimed_by"), Some(&text("ada")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T2)));
    // The later side's `open` won the status group, and the kept claim is
    // normalised back to `in_progress`.
    assert_eq!(prop(&merged, "status"), Some(&text("in_progress")));
    assert!(
        records
            .iter()
            .all(|record| record.kind != "claim_over_release"),
        "no release happened: {records:?}"
    );
}

// --- edges (design 2.3) ----------------------------------------------------

/// The three properties every edge in this file carries.
fn edge_props(metadata: &str) -> Vec<(&str, Prop)> {
    vec![
        ("created_at", text(T1)),
        ("created_by", text("ada")),
        ("metadata", text(metadata)),
    ]
}

#[test]
fn an_edge_removed_by_one_side_is_absent() {
    // Removal by either side wins over a concurrent property change of the
    // same entry: theirs dropped the edge, ours changed its metadata.
    let base = with_edge(
        note(&[("updated_at", text(T1))]),
        "BLOCKS",
        "Issue/rbd-x",
        &edge_props("base"),
    );
    let ours = with_edge(
        note(&[("updated_at", text(T2))]),
        "BLOCKS",
        "Issue/rbd-x",
        &edge_props("ours"),
    );
    let theirs = note(&[("updated_at", text(T2))]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    assert!(
        merged.edges.is_empty(),
        "the edge is gone: {:?}",
        merged.edges
    );
    assert!(records.is_empty(), "{records:?}");
}

#[test]
fn an_edge_new_on_one_side_is_kept() {
    // A dotted child target keeps its full label-qualified ref.
    let base = note(&[("updated_at", text(T1))]);
    let ours = with_edge(
        note(&[("updated_at", text(T2))]),
        "PARENT_OF",
        "Issue/rbd-abc.1",
        &edge_props("from ours"),
    );
    let theirs = note(&[("updated_at", text(T1))]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    let key = ("PARENT_OF".to_string(), "Issue/rbd-abc.1".to_string());
    let edge = merged.edges.get(&key).expect("the new edge is kept");
    assert_eq!(edge.get("metadata"), Some(&text("from ours")));
    assert!(records.is_empty(), "{records:?}");
}

#[test]
fn an_edge_added_on_both_sides_with_different_properties_follows_the_scalar_rule() {
    let base = note(&[("updated_at", text(T1))]);
    let ours = with_edge(
        note(&[("updated_at", text(T1))]),
        "BLOCKS",
        "Issue/rbd-x",
        &edge_props("from ours"),
    );
    let theirs = with_edge(
        note(&[("updated_at", text(T2))]),
        "BLOCKS",
        "Issue/rbd-x",
        &edge_props("from theirs"),
    );

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    let key = ("BLOCKS".to_string(), "Issue/rbd-x".to_string());
    let edge = merged.edges.get(&key).expect("the edge is kept");
    assert_eq!(edge.get("metadata"), Some(&text("from theirs")));
    // created_at and created_by are immutable: equal on both sides, kept as
    // they are, and never a record of their own.
    assert_eq!(edge.get("created_at"), Some(&text(T1)));
    assert_eq!(edge.get("created_by"), Some(&text("ada")));
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.field.as_deref(), Some("metadata"));
    assert_eq!(record.id, "rbd-abc");
    assert_eq!(record.kept, json!("from theirs"));
    assert_eq!(record.lost, json!("from ours"));
    assert_eq!(
        record.detail,
        json!({
            "edge": "BLOCKS->Issue/rbd-x",
            "clocks": {"ours": T1, "theirs": T2},
        })
    );

    // The same sides swapped still settle on the later clock.
    let (merged, records) = merge_notes(Some(&base), &theirs, &ours);
    let key = ("BLOCKS".to_string(), "Issue/rbd-x".to_string());
    let edge = merged.edges.get(&key).expect("the edge is kept");
    assert_eq!(edge.get("metadata"), Some(&text("from theirs")));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].kept, json!("from theirs"));
    assert_eq!(records[0].lost, json!("from ours"));
}

#[test]
fn an_edge_created_at_and_created_by_are_immutable() {
    // The base's created_at stands even though one side rewrote it.
    let base = with_edge(
        note(&[("updated_at", text(T1))]),
        "BLOCKS",
        "Issue/rbd-x",
        &edge_props("base"),
    );
    let mut ours_props = edge_props("base");
    ours_props[0] = ("created_at", text(T2));
    ours_props[1] = ("created_by", text("bob"));
    let ours = with_edge(
        note(&[("updated_at", text(T2))]),
        "BLOCKS",
        "Issue/rbd-x",
        &ours_props,
    );
    let theirs = base.clone();

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    let key = ("BLOCKS".to_string(), "Issue/rbd-x".to_string());
    let edge = merged.edges.get(&key).expect("the edge is kept");
    assert_eq!(edge.get("created_at"), Some(&text(T1)));
    assert_eq!(edge.get("created_by"), Some(&text("ada")));
    assert!(records.is_empty(), "{records:?}");
}

// --- labels (design 2.3) ---------------------------------------------------

#[test]
fn labels_merge_as_a_set() {
    let base = note(&[("labels", list(&["a", "b"])), ("updated_at", text(T1))]);
    let ours = note(&[("labels", list(&["a", "c"])), ("updated_at", text(T2))]);
    let theirs = note(&[("labels", list(&["a", "b", "d"])), ("updated_at", text(T2))]);

    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);

    // `a` is unchanged, `b` was removed by ours (removal wins), `c` and `d`
    // are new on one side each, and the result is sorted.
    assert_eq!(prop(&merged, "labels"), Some(&list(&["a", "c", "d"])));
    assert!(records.is_empty(), "{records:?}");

    // A label new on one side only is kept.
    let base = note(&[("labels", list(&["a"])), ("updated_at", text(T1))]);
    let ours = note(&[("labels", list(&["a", "b"])), ("updated_at", text(T2))]);
    let theirs = note(&[("labels", list(&["a"])), ("updated_at", text(T1))]);
    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);
    assert_eq!(prop(&merged, "labels"), Some(&list(&["a", "b"])));
    assert!(records.is_empty(), "{records:?}");

    // Removing the last label leaves no `labels` property, as the store writes
    // an empty label set.
    let base = note(&[("labels", list(&["a"])), ("updated_at", text(T1))]);
    let ours = note(&[("updated_at", text(T2))]);
    let theirs = note(&[("labels", list(&["a"])), ("updated_at", text(T1))]);
    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);
    assert_eq!(prop(&merged, "labels"), None);
    assert!(records.is_empty(), "{records:?}");
}

// --- tie-break total order, immutable identity and claim normalisation ------

#[test]
fn equal_clocks_tie_break_is_total_across_prop_shapes() {
    // `Text("1")` and `Int(1)` share a canonical text; the shape rank makes
    // the order total so swapped sides still settle on the same value.
    let base = note(&[("priority", Prop::Int(0)), ("updated_at", text(T1))]);
    let ours = note(&[("priority", Prop::Int(1)), ("updated_at", text(T2))]);
    let theirs = note(&[("priority", text("1")), ("updated_at", text(T2))]);

    for (a, b) in [(&ours, &theirs), (&theirs, &ours)] {
        let (merged, records) = merge_notes(Some(&base), a, b);
        assert_eq!(prop(&merged, "priority"), Some(&Prop::Int(1)));
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0].kept, json!(1));
        assert_eq!(records[0].lost, json!("1"));
    }
}

#[test]
fn created_at_and_created_by_are_immutable_with_a_base() {
    let base = note(&[
        ("created_at", text(T1)),
        ("created_by", text("ada")),
        ("updated_at", text(T1)),
    ]);
    // One side rewrote both, the other did not: the base stands, no record.
    let ours = note(&[
        ("created_at", text(T2)),
        ("created_by", text("bob")),
        ("updated_at", text(T2)),
    ]);
    let (merged, records) = merge_notes(Some(&base), &ours, &base);
    assert_eq!(prop(&merged, "created_at"), Some(&text(T1)));
    assert_eq!(prop(&merged, "created_by"), Some(&text("ada")));
    assert!(records.is_empty(), "{records:?}");

    // Both sides rewrote them with different values: still the base, no
    // conflict record.
    let theirs = note(&[
        ("created_at", text(T3)),
        ("created_by", text("grace")),
        ("updated_at", text(T3)),
    ]);
    let (merged, records) = merge_notes(Some(&base), &ours, &theirs);
    assert_eq!(prop(&merged, "created_at"), Some(&text(T1)));
    assert_eq!(prop(&merged, "created_by"), Some(&text("ada")));
    assert!(records.is_empty(), "{records:?}");

    // With no base value the scalar rule settles it, so a property one side
    // added is kept.
    let no_identity = note(&[("title", text("t")), ("updated_at", text(T1))]);
    let added = note(&[
        ("created_at", text(T2)),
        ("title", text("t")),
        ("updated_at", text(T2)),
    ]);
    let (merged, records) = merge_notes(Some(&no_identity), &added, &no_identity);
    assert_eq!(prop(&merged, "created_at"), Some(&text(T2)));
    assert!(records.is_empty(), "{records:?}");
}

#[test]
fn an_id_collision_falls_back_to_the_other_sides_identity_property() {
    // Ours has `created_at`; theirs (the identity side, earlier because its
    // `created_at` is absent) does not. The merged note keeps ours' value for
    // the key the identity side lacks instead of dropping it.
    let ours = note(&[
        ("created_at", text(T1)),
        ("created_by", text("ada")),
        ("title", text("ours")),
        ("updated_at", text(T2)),
    ]);
    let theirs = note(&[
        ("created_by", text("grace")),
        ("title", text("theirs")),
        ("updated_at", text(T1)),
    ]);

    let (merged, records) = merge_notes(None, &ours, &theirs);

    assert_eq!(prop(&merged, "created_by"), Some(&text("grace")));
    assert_eq!(
        prop(&merged, "created_at"),
        Some(&text(T1)),
        "the key the identity side lacks comes from the other side"
    );
    assert!(
        records.iter().any(|record| record.kind == "id_collision"),
        "{records:?}"
    );
}

#[test]
fn an_absent_created_at_counts_as_the_earliest() {
    // Ours was created at T1; theirs has no created_at. An absent value is the
    // earliest, so theirs keeps the identity (its `created_by` "ada" wins).
    let ours = note(&[
        ("created_at", text(T1)),
        ("created_by", text("grace")),
        ("title", text("ours")),
        ("updated_at", text(T2)),
    ]);
    let theirs = note(&[
        ("created_by", text("ada")),
        ("title", text("theirs")),
        ("updated_at", text(T1)),
    ]);

    let (merged, records) = merge_notes(None, &ours, &theirs);

    assert_eq!(prop(&merged, "created_by"), Some(&text("ada")));
    assert!(
        records.iter().any(|record| record.kind == "id_collision"),
        "{records:?}"
    );

    // The sides swapped settle on the same identity.
    let (swapped, _) = merge_notes(None, &theirs, &ours);
    assert_eq!(prop(&swapped, "created_by"), Some(&text("ada")));
}

#[test]
fn a_claim_is_identified_by_claimed_at_in_the_normalisation() {
    // A hand-written note with `claimed_at` only: the claim is present (the
    // same key `is_new_claim` uses), so an `open` issue becomes `in_progress`.
    let base = note(&[("status", text("open")), ("updated_at", text(T1))]);
    let claimed_at_only = note(&[
        ("status", text("open")),
        ("claimed_at", text(T2)),
        ("updated_at", text(T2)),
    ]);
    let (merged, records) = merge_notes(Some(&base), &claimed_at_only, &base);
    assert_eq!(prop(&merged, "status"), Some(&text("in_progress")));
    assert_eq!(prop(&merged, "claimed_at"), Some(&text(T2)));
    assert_eq!(prop(&merged, "claimed_by"), None);
    assert!(records.is_empty(), "{records:?}");

    // A stray `claimed_by` with no `claimed_at` is not a claim: the status is
    // left as it is.
    let claimed_by_only = note(&[
        ("status", text("open")),
        ("claimed_by", text("ada")),
        ("updated_at", text(T2)),
    ]);
    let (merged, records) = merge_notes(Some(&base), &claimed_by_only, &base);
    assert_eq!(prop(&merged, "status"), Some(&text("open")));
    assert_eq!(prop(&merged, "claimed_by"), Some(&text("ada")));
    assert!(records.is_empty(), "{records:?}");
}

#[test]
fn a_status_group_changed_on_both_sides_with_the_same_deciding_key_takes_the_later_clock() {
    // Both sides closed the issue, so the deciding key agrees and only the
    // companions differ: the later side's group stands whole and there is no
    // conflict to record.
    let base = note(&[("status", text("open")), ("updated_at", text(T1))]);
    let ours = note(&[
        ("status", text("closed")),
        ("closed_at", text(T2)),
        ("close_reason", text("done")),
        ("updated_at", text(T2)),
    ]);
    let theirs = note(&[
        ("status", text("closed")),
        ("closed_at", text(T3)),
        ("close_reason", text("later")),
        ("updated_at", text(T3)),
    ]);

    for (a, b) in [(&ours, &theirs), (&theirs, &ours)] {
        let (merged, records) = merge_notes(Some(&base), a, b);
        assert_eq!(prop(&merged, "status"), Some(&text("closed")));
        assert_eq!(prop(&merged, "closed_at"), Some(&text(T3)));
        assert_eq!(prop(&merged, "close_reason"), Some(&text("later")));
        assert!(records.is_empty(), "{records:?}");
    }
}

#[test]
fn a_claim_group_changed_on_both_sides_without_a_new_claim_follows_the_note_clock() {
    // Both sides changed the claim's details but neither made a new claim
    // (`claimed_at` is still the base's): rule 2's side order chooses, with no
    // record, since the two sides agree there is no new claim to report.
    let base = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("ada")),
        ("claimed_at", text(T1)),
        ("updated_at", text(T1)),
    ]);
    let ours = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("grace")),
        ("claimed_at", text(T1)),
        ("updated_at", text(T2)),
    ]);
    let theirs = note(&[
        ("status", text("in_progress")),
        ("claimed_by", text("bob")),
        ("claimed_at", text(T1)),
        ("updated_at", text(T3)),
    ]);

    for (a, b) in [(&ours, &theirs), (&theirs, &ours)] {
        let (merged, records) = merge_notes(Some(&base), a, b);
        assert_eq!(prop(&merged, "claimed_by"), Some(&text("bob")));
        assert_eq!(prop(&merged, "claimed_at"), Some(&text(T1)));
        assert_eq!(prop(&merged, "status"), Some(&text("in_progress")));
        assert!(records.is_empty(), "{records:?}");
    }
}

// --- canonical_text --------------------------------------------------------

#[test]
fn canonical_text_renders_each_prop_shape() {
    assert_eq!(canonical_text(None), None);
    assert_eq!(canonical_text(Some(&text("hi"))), Some("hi".to_string()));
    assert_eq!(canonical_text(Some(&Prop::Int(3))), Some("3".to_string()));
    assert_eq!(
        canonical_text(Some(&list(&["a", "b"]))),
        Some("a, b".to_string())
    );
}

// --- conflicts.jsonl (design section 6) ------------------------------------

fn field_record(kind: &str) -> ConflictRecord {
    ConflictRecord {
        at: "2026-01-01T00:00:00.000Z".to_string(),
        sync: "1111111111111111111111111111111111111111".to_string(),
        actor: "ada".to_string(),
        kind: kind.to_string(),
        id: "rbd-abc".to_string(),
        field: Some("title".to_string()),
        kept: json!("B"),
        lost: json!("A"),
        detail: json!({}),
    }
}

#[test]
fn conflicts_jsonl_is_appended_and_read_back() {
    let store = temp_dir("conflicts");
    std::fs::create_dir_all(&store).expect("create the temp store");

    assert_eq!(conflicts_path(&store), store.join("conflicts.jsonl"));
    assert_eq!(
        read_conflicts(&store).expect("a store with no conflicts.jsonl"),
        Vec::new()
    );

    let first = field_record("field");
    let second = ConflictRecord {
        kind: "delete_modify".to_string(),
        field: None,
        kept: json!({"path": "Issue/rbd-x.md"}),
        lost: json!(null),
        detail: json!({"edge": "BLOCKS->Issue/rbd-x"}),
        ..first.clone()
    };
    append_conflict(&store, &first).expect("append the first record");
    append_conflict(&store, &second).expect("append the second record");

    assert_eq!(
        read_conflicts(&store).expect("read the records back"),
        vec![first.clone(), second.clone()]
    );

    // One JSON object per line, each ending in a newline, appended in order.
    let raw = std::fs::read_to_string(conflicts_path(&store)).expect("read the file");
    assert!(raw.ends_with('\n'), "{raw:?}");
    let lines: Vec<&str> = raw.lines().collect();
    assert_eq!(lines.len(), 2, "{raw:?}");
    for key in [
        "at", "sync", "actor", "kind", "id", "field", "kept", "lost", "detail",
    ] {
        assert!(
            lines[0].contains(&format!("\"{key}\"")),
            "the record shape carries `{key}`: {}",
            lines[0]
        );
    }
    let _ = std::fs::remove_dir_all(&store);
}

#[test]
fn a_malformed_conflicts_line_is_an_unexpected_error() {
    let store = temp_dir("malformed");
    std::fs::create_dir_all(&store).expect("create the temp store");
    std::fs::write(conflicts_path(&store), "{\"kind\": \n").expect("write the bad line");

    let err = read_conflicts(&store).expect_err("a malformed line is a failure");

    assert_eq!(err.exit_code(), 1, "{err:?}");
    assert!(
        err.message().contains("conflicts.jsonl"),
        "the message names the file: {}",
        err.message()
    );
    let _ = std::fs::remove_dir_all(&store);
}

#[test]
fn a_batch_append_writes_every_line_and_a_mark_reads_only_what_follows() {
    use rbd_core::conflicts::{append_conflicts, read_conflicts_since, ConflictsMark};

    let store = temp_dir("batch-conflicts");
    std::fs::create_dir_all(&store).expect("create the temp store");

    // An empty batch writes nothing and creates no file.
    append_conflicts(&store, &[]).expect("append nothing");
    assert!(
        !conflicts_path(&store).exists(),
        "an empty batch creates no file"
    );

    let first = field_record("field");
    let second = ConflictRecord {
        kind: "delete_modify".to_string(),
        field: None,
        kept: json!({"path": "Issue/rbd-x.md"}),
        lost: json!(null),
        detail: json!({"edge": "BLOCKS->Issue/rbd-x"}),
        ..first.clone()
    };
    let third = ConflictRecord {
        kind: "bad_id".to_string(),
        field: None,
        kept: json!(null),
        lost: json!(null),
        detail: json!({"dropped": "Issue/RBD-X.md", "text": "note"}),
        ..first.clone()
    };
    append_conflicts(&store, &[first.clone(), second.clone()]).expect("append the first batch");
    let mark = ConflictsMark::take(&store).expect("take a mark");
    append_conflicts(&store, std::slice::from_ref(&third)).expect("append the second batch");

    // The mark sees only the record appended after it; the full read sees all.
    assert_eq!(
        read_conflicts_since(&store, &mark).expect("read the records since the mark"),
        vec![third.clone()]
    );
    assert_eq!(
        read_conflicts(&store).expect("read all records"),
        vec![first, second, third]
    );

    // One JSON object per line, each ending in a newline, LF on every platform.
    let raw = std::fs::read_to_string(conflicts_path(&store)).expect("read the file");
    assert!(raw.ends_with('\n'), "{raw:?}");
    assert_eq!(raw.lines().count(), 3, "{raw:?}");
    assert!(!raw.contains('\r'), "the file is LF only: {raw:?}");
    let _ = std::fs::remove_dir_all(&store);
}
