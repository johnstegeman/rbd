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
/// same Issue `rbd-abc` unless it says otherwise.
fn note(props: &[(&str, Prop)]) -> Note {
    Note {
        label: "Issue".to_string(),
        name: "rbd-abc".to_string(),
        props: props
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
        edges: BTreeMap::new(),
    }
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
