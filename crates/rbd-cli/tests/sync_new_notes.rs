//! Two-clone sync for the two note types added in step 7a: a Comment on the
//! same issue made in both clones, and the same Memory key remembered in both
//! clones (`docs/design/sync.md` 2.4 and 2.5; step 7a task 5).
//!
//! A Comment note is keyed by a minted id, so two clones commenting on one
//! issue add different paths and never reach the merge driver. A Memory note
//! carries no `created_at` and no `created_by`, so the same key on both sides
//! is the same memory by intent (design 2.4): an add/add merged by the
//! ordinary scalar rule (2.1), with the losing text in the `field` record's
//! `lost`.

mod common;

use common::*;

use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use rbd_core::read_conflicts;
use serde_json::Value;

/// One issue's comments as `rbd --json comment list` returns them.
fn comments(f: &Fixture, cwd: &Path, issue: &str) -> Vec<Value> {
    let args = vec![
        "--json".to_string(),
        "comment".to_string(),
        "list".to_string(),
        issue.to_string(),
    ];
    let output = f
        .rbd(&args, cwd, &f.home, &[])
        .expect("run rbd comment list");
    let run = Run::from_output(output);
    run.ok();
    run.json()["data"]
        .as_array()
        .unwrap_or_else(|| panic!("comment list data is not an array: {}", run.stdout))
        .clone()
}

/// One memory as `rbd --json recall` returns it.
fn recall(f: &Fixture, cwd: &Path, key: &str) -> Value {
    let args = vec!["--json".to_string(), "recall".to_string(), key.to_string()];
    let output = f.rbd(&args, cwd, &f.home, &[]).expect("run rbd recall");
    let run = Run::from_output(output);
    run.ok();
    run.json()["data"].clone()
}

/// A's comment, and the one B adds five milliseconds later.
const COMMENT_A: &str = "A: looks good from here";
const COMMENT_B: &str = "B: checked the failure path too";

/// The memory text A stores first, and the one B stores later: the later
/// `updated_at` wins the scalar conflict on the memory's text.
const MEMORY_A: &str = "The build uses the toolchain pinned in mise.toml";
const MEMORY_B: &str = "The build uses the pinned toolchain from mise.toml";

#[test]
fn two_clones_commenting_on_one_issue_keep_both_comments() {
    let f = Fixture::new("sync-new-notes-comments").expect("fixture");
    let c = two_clones(&f, "memnotes");
    let id = create_issue(&f, &c.a, "Comment target", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A comments, then B comments five milliseconds later on its own clone:
    // two separate Comment notes added on top of the same base.
    let run = run_as(
        &f,
        &c.a,
        &["--json", "comment", "add", &id, COMMENT_A],
        ACTOR_A,
    );
    run.ok();
    let comment_a = run.json()["data"].clone();
    sleep(Duration::from_millis(5));
    let run = run_as(
        &f,
        &c.b,
        &["--json", "comment", "add", &id, COMMENT_B],
        ACTOR_B,
    );
    run.ok();
    let comment_b = run.json()["data"].clone();
    assert_ne!(
        comment_a["id"], comment_b["id"],
        "two minted comment ids: {comment_a:?} and {comment_b:?}"
    );
    let clock_a = comment_a["created_at"].as_str().expect("A's created_at");
    let clock_b = comment_b["created_at"].as_str().expect("B's created_at");
    assert!(
        clock_b > clock_a,
        "B's comment is the later one: A {clock_a}, B {clock_b}"
    );

    // Both clones sync twice; both comments reach both clones.
    for _ in 0..2 {
        sync_ok(&f, &c.a, ACTOR_A);
        sync_ok(&f, &c.b, ACTOR_B);
    }

    c.assert_converged(&f, "comments on one issue");

    let list_a = comments(&f, &c.a, &id);
    let list_b = comments(&f, &c.b, &id);
    assert_eq!(
        list_a, list_b,
        "both clones list the same comments in the same order"
    );
    assert_eq!(list_a.len(), 2, "{list_a:?}");
    assert_eq!(list_a[0]["id"], comment_a["id"], "{list_a:?}");
    assert_eq!(list_a[1]["id"], comment_b["id"], "{list_a:?}");
    assert_eq!(list_a[0]["author"], ACTOR_A, "{list_a:?}");
    assert_eq!(list_a[1]["author"], ACTOR_B, "{list_a:?}");
    assert_eq!(list_a[0]["text"], COMMENT_A, "{list_a:?}");
    assert_eq!(list_a[1]["text"], COMMENT_B, "{list_a:?}");

    // The two notes never share a path, so nothing conflicts.
    for (name, store) in [("A", &c.store_a), ("B", &c.store_b)] {
        let records = read_conflicts(store).expect("the conflict records");
        assert!(
            records.is_empty(),
            "{name}: concurrent comments record no conflict: {records:?}"
        );
    }
}

#[test]
fn two_clones_remembering_the_same_key_keep_the_later_text() {
    let f = Fixture::new("sync-new-notes-memory").expect("fixture");
    let c = two_clones(&f, "memnotes");

    // Both clones remember the same key, B five milliseconds later: one
    // Memory note path added on both sides with an empty base.
    run_as(
        &f,
        &c.a,
        &["remember", "--key", "shared", MEMORY_A],
        ACTOR_A,
    )
    .ok();
    let clock_a = recall(&f, &c.a, "shared")["updated_at"]
        .as_str()
        .expect("A's updated_at")
        .to_string();
    sleep(Duration::from_millis(5));
    run_as(
        &f,
        &c.b,
        &["remember", "--key", "shared", MEMORY_B],
        ACTOR_B,
    )
    .ok();
    let clock_b = recall(&f, &c.b, "shared")["updated_at"]
        .as_str()
        .expect("B's updated_at")
        .to_string();
    assert!(
        clock_b > clock_a,
        "B's memory is the later one: A {clock_a}, B {clock_b}"
    );

    // B publishes its memory; A merges it through the driver and publishes
    // the merge; B catches up, and both sync once more.
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "memory add/add");

    // The later text wins in both clones, with `updated_at` the max clock.
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let memory = recall(&f, cwd, "shared");
        assert_eq!(memory["text"], MEMORY_B, "{name}: the later text wins");
        assert_eq!(
            memory["updated_at"], clock_b,
            "{name}: `updated_at` is the max of the two clocks"
        );
    }

    // The losing text is kept in a `field` record of the merging clone's
    // `conflicts.jsonl`; the fast-forwarded clone writes no record.
    let records = read_conflicts(&c.store_a).expect("A's conflict records");
    let fields: Vec<_> = records.iter().filter(|r| r.kind == "field").collect();
    assert_eq!(fields.len(), 1, "exactly one field record: {records:?}");
    let record = fields[0];
    assert_eq!(record.id, "shared", "{record:?}");
    assert_eq!(record.field.as_deref(), Some("description"), "{record:?}");
    assert_eq!(record.kept, Value::from(MEMORY_B), "{record:?}");
    assert_eq!(record.lost, Value::from(MEMORY_A), "{record:?}");
    assert_eq!(
        record.detail,
        serde_json::json!({"clocks": {"ours": clock_a, "theirs": clock_b}}),
        "the record carries both sides' note clocks: {record:?}"
    );
    assert!(
        read_conflicts(&c.store_b)
            .expect("B's conflict records")
            .is_empty(),
        "the fast-forwarded clone records no conflict"
    );

    // A Memory note carries no `created_by` line in either clone.
    for (name, data) in [("A", &c.data_a), ("B", &c.data_b)] {
        let tree = read_tree(data);
        let bytes = tree
            .get("Memory/shared.md")
            .unwrap_or_else(|| panic!("{name}: Memory/shared.md is missing"));
        let text = std::str::from_utf8(bytes).expect("the memory note is UTF-8");
        assert!(
            !text.lines().any(|line| line.starts_with("created_by")),
            "{name}: a Memory note carries no `created_by` line: {text}"
        );
    }
}
