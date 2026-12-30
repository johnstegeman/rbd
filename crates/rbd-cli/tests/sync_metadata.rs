//! Two-clone sync for issue and gate metadata (rbd-wcly, ADR 0016): `meta.<key>`
//! properties are plain scalars under ADR 0011's merge rules
//! (`docs/design/sync.md` 2.1), so two clones editing different keys on one
//! issue both keep their edit with no conflict record, and removal against a
//! concurrent set of the same key is rule 2 — the later note clock wins, and on
//! equal clocks the present value beats absent — with a `field` record. A merge
//! never enforces the 256-key limit: the union is kept and `doctor` warns.

mod common;

use common::*;

use std::collections::BTreeMap;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use rbd_core::{read_conflicts, read_note, render_note, ConflictRecord, Note, Prop};
use serde_json::{json, Value};

/// The spacing between clock-ordered steps: real `updated_at` milliseconds
/// (design section 7).
const STEP: Duration = Duration::from_millis(5);

/// The note path of an Issue.
fn issue_rel(id: &str) -> String {
    format!("Issue/{id}.md")
}

/// The note path of a Gate.
fn gate_rel(id: &str) -> String {
    format!("Gate/{id}.md")
}

/// The records in a clone's `conflicts.jsonl`, read through `rbd_core`.
fn conflicts(store: &Path) -> Vec<ConflictRecord> {
    read_conflicts(store).expect("read the conflict records")
}

/// A clone's `updated_at` clock for one issue, from `rbd show --json`.
fn clock_of(f: &Fixture, cwd: &Path, id: &str) -> String {
    show(f, cwd, id)["updated_at"]
        .as_str()
        .unwrap_or_else(|| panic!("no updated_at on {id}"))
        .to_string()
}

/// Add a gate to `issue` in `cwd` and return the gate id.
fn add_gate(f: &Fixture, cwd: &Path, issue: &str, actor: &str) -> String {
    let run = run_as(f, cwd, &["--json", "gate", "add", issue], actor);
    run.ok();
    run.json()["data"]["id"]
        .as_str()
        .expect("the gate id")
        .to_string()
}

/// Set `count` metadata keys `<prefix>.k000`, ... on one issue in a single
/// `update` call, each with the value `value`.
fn set_many_keys(
    f: &Fixture,
    cwd: &Path,
    id: &str,
    prefix: &str,
    value: &str,
    count: usize,
    actor: &str,
) {
    let mut args: Vec<String> = vec!["update".to_string(), id.to_string()];
    for index in 0..count {
        args.push("--set-metadata".to_string());
        args.push(format!("{prefix}.k{index:03}={value}"));
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = run_as(f, cwd, &refs, actor);
    run.ok();
}

/// Rewrite one note in a clone's data work tree through relate (read, edit the
/// properties, render) and commit it with git, so the clone's next sync hands
/// git the rewritten note on top of the shared base.
fn rewrite_note(
    f: &Fixture,
    data: &Path,
    rel: &str,
    message: &str,
    edit: impl FnOnce(&mut BTreeMap<String, Prop>),
) {
    let path = data.join(rel);
    let mut note: Note = read_note(&path, Path::new(rel)).expect("read the note");
    edit(&mut note.props);
    let bytes = render_note(&note).expect("render the note");
    std::fs::write(&path, bytes).expect("write the note");
    f.git(data, &["add", rel]).expect("stage the note");
    f.git(data, &["commit", "-q", "-m", message])
        .expect("commit the note");
}

#[test]
fn a_dotted_mixed_case_key_on_a_gate_id_survives_a_sync() {
    let f = Fixture::new("sync-meta-gate-key").expect("fixture");
    let c = two_clones(&f, "meta-gate-key");
    let issue = create_issue(&f, &c.a, "Gated work", ACTOR_A);
    let gate_id = add_gate(&f, &c.a, &issue, ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A sets a dotted, mixed-case key whose value holds `=` and nearly the
    // 1,024-byte value limit; B sets a different key on the same gate, so the
    // next sync merges the two sides' gate note through the driver.
    let long = format!("{}a=b", "é".repeat(500));
    assert_eq!(
        long.len(),
        1003,
        "the value stays under the 1,024-byte limit"
    );
    let note_flag = format!("Review.Note.Utf8={long}");
    let set = run_as(
        &f,
        &c.a,
        &[
            "--json",
            "update",
            &gate_id,
            "--set-metadata",
            "Review.Verdict=done",
            "--set-metadata",
            &note_flag,
        ],
        ACTOR_A,
    );
    set.ok();
    assert_eq!(
        set.json()["data"]["metadata"],
        json!({"Review.Note.Utf8": long.clone(), "Review.Verdict": "done"}),
        "A sets the keys on the gate"
    );
    run_as(
        &f,
        &c.b,
        &["update", &gate_id, "--set-metadata", "Review.Actor=grace"],
        ACTOR_B,
    )
    .ok();

    // B publishes its key; A's sync merges the two sides' gate note through the
    // driver, keeping both sides' keys; B catches up.
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    c.assert_converged(&f, "a dotted mixed-case key on a gate id");

    let expected = json!({
        "Review.Actor": "grace",
        "Review.Note.Utf8": long.clone(),
        "Review.Verdict": "done",
    });
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let gates = gate_list(&f, cwd, &[]);
        assert_eq!(gates.len(), 1, "{name}: {gates:?}");
        assert_eq!(gates[0]["id"], gate_id.as_str(), "{name}: {gates:?}");
        assert_eq!(
            gates[0]["metadata"], expected,
            "{name}: both sides' keys arrive byte-exact"
        );
    }
    let tree_a = read_tree(&c.data_a);
    let tree_b = read_tree(&c.data_b);
    let rel = gate_rel(&gate_id);
    assert_eq!(
        tree_a.get(&rel),
        tree_b.get(&rel),
        "the merged gate note is byte-identical in both clones"
    );
    let note = String::from_utf8(tree_a[&rel].clone()).expect("the gate note is UTF-8");
    for key in [
        "meta.Review.Actor",
        "meta.Review.Note.Utf8",
        "meta.Review.Verdict",
    ] {
        assert!(note.contains(key), "the note keeps {key}: {note}");
    }
    for (name, store) in [("A", &c.store_a), ("B", &c.store_b)] {
        assert!(
            conflicts(store).is_empty(),
            "{name}: different keys are no conflict"
        );
    }
}

#[test]
fn clones_editing_different_keys_both_survive() {
    let f = Fixture::new("sync-meta-different-keys").expect("fixture");
    let c = two_clones(&f, "meta-different-keys");
    let id = create_issue(&f, &c.a, "Shared issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A sets one key; B sets a different key five milliseconds later.
    run_as(
        &f,
        &c.a,
        &["update", &id, "--set-metadata", "cost.a=1"],
        ACTOR_A,
    )
    .ok();
    sleep(STEP);
    run_as(
        &f,
        &c.b,
        &["update", &id, "--set-metadata", "cost.b=2"],
        ACTOR_B,
    )
    .ok();
    let clock_a = clock_of(&f, &c.a, &id);
    let clock_b = clock_of(&f, &c.b, &id);
    assert!(
        clock_b > clock_a,
        "B's write is the later one (A {clock_a}, B {clock_b})"
    );

    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "different metadata keys on one issue");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(
            issue["metadata"],
            json!({"cost.a": "1", "cost.b": "2"}),
            "{name}: both keys survive"
        );
        assert_eq!(issue["updated_at"], clock_b.as_str(), "{name}");
    }
    for (name, store) in [("A", &c.store_a), ("B", &c.store_b)] {
        let records = conflicts(store);
        assert!(
            records.is_empty(),
            "{name}: different keys are no conflict: {records:?}"
        );
    }
}

#[test]
fn removal_against_a_concurrent_set_with_later_clocks() {
    let f = Fixture::new("sync-meta-remove-later").expect("fixture");
    let c = two_clones(&f, "meta-remove-later");
    // Both clones share a base holding one metadata key.
    let id = create_with_metadata(
        &f,
        &c.a,
        "Shared issue",
        &["--set-metadata", "cost.a=old"],
        ACTOR_A,
    );
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    assert_eq!(
        show(&f, &c.b, &id)["metadata"],
        json!({"cost.a": "old"}),
        "B sees the base key"
    );

    // B changes the key; A removes it five milliseconds later, so A's note
    // clock is the later one.
    run_as(
        &f,
        &c.b,
        &["update", &id, "--set-metadata", "cost.a=new"],
        ACTOR_B,
    )
    .ok();
    sleep(STEP);
    run_as(
        &f,
        &c.a,
        &["update", &id, "--remove-metadata", "cost.a"],
        ACTOR_A,
    )
    .ok();
    let clock_a = clock_of(&f, &c.a, &id);
    let clock_b = clock_of(&f, &c.b, &id);
    assert!(
        clock_a > clock_b,
        "A's removal is the later write (A {clock_a}, B {clock_b})"
    );

    // B publishes its set; A's merge keeps the later-clock removal and records
    // it; B catches up.
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "a removal against a concurrent set, later clocks");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(
            issue["metadata"],
            json!({}),
            "{name}: the later-clock removal keeps the key absent"
        );
        assert_eq!(
            issue["updated_at"],
            clock_a.as_str(),
            "{name}: updated_at is the max of the two clocks"
        );
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.id, id);
    assert_eq!(record.field.as_deref(), Some("meta.cost.a"));
    assert_eq!(record.kept, Value::Null, "the kept value is the removal");
    assert_eq!(record.lost, json!("new"));
    assert_eq!(record.detail["clocks"]["ours"], clock_a.as_str());
    assert_eq!(record.detail["clocks"]["theirs"], clock_b.as_str());
    assert_eq!(record.actor, ACTOR_A);
    assert_eq!(record.sync, "", "a driver record carries no sync sha");
    assert!(
        conflicts(&c.store_b).is_empty(),
        "B fast-forwards: no records of its own"
    );
}

#[test]
fn removal_against_a_concurrent_set_with_equal_clocks() {
    let f = Fixture::new("sync-meta-remove-equal").expect("fixture");
    let c = two_clones(&f, "meta-remove-equal");
    let id = create_with_metadata(
        &f,
        &c.a,
        "Shared issue",
        &["--set-metadata", "cost.a=old"],
        ACTOR_A,
    );
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A removes the key and B sets it, then both notes are pinned to the same
    // clock: rule 2 falls through to its tie-break, where a present value beats
    // an absent one (null is smallest).
    run_as(
        &f,
        &c.a,
        &["update", &id, "--remove-metadata", "cost.a"],
        ACTOR_A,
    )
    .ok();
    run_as(
        &f,
        &c.b,
        &["update", &id, "--set-metadata", "cost.a=new"],
        ACTOR_B,
    )
    .ok();
    let clock = "2026-12-30T00:00:00.000Z";
    let rel = issue_rel(&id);
    for (data, message) in [
        (&c.data_a, "pin A's note clock"),
        (&c.data_b, "pin B's note clock"),
    ] {
        rewrite_note(&f, data, &rel, message, |props| {
            props.insert("updated_at".to_string(), Prop::Text(clock.to_string()));
        });
    }

    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "a removal against a concurrent set, equal clocks");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(
            issue["metadata"],
            json!({"cost.a": "new"}),
            "{name}: on equal clocks the present value wins"
        );
        assert_eq!(issue["updated_at"], clock, "{name}");
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.id, id);
    assert_eq!(record.field.as_deref(), Some("meta.cost.a"));
    assert_eq!(record.kept, json!("new"), "the present value was kept");
    assert_eq!(record.lost, Value::Null, "the removal lost");
    assert_eq!(record.detail["clocks"]["ours"], clock);
    assert_eq!(record.detail["clocks"]["theirs"], clock);
    assert_eq!(record.actor, ACTOR_A);
    assert!(
        conflicts(&c.store_b).is_empty(),
        "B fast-forwards: no records of its own"
    );
}

#[test]
fn two_clones_setting_the_same_gate_key_with_equal_clocks() {
    let f = Fixture::new("sync-meta-gate-race").expect("fixture");
    let c = two_clones(&f, "meta-gate-race");
    let issue = create_issue(&f, &c.a, "Gate race", ACTOR_A);
    let gate_id = add_gate(&f, &c.a, &issue, ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // Both clones set the same key on the gate id: A "pass", B "fail".
    run_as(
        &f,
        &c.a,
        &["update", &gate_id, "--set-metadata", "Review.Verdict=pass"],
        ACTOR_A,
    )
    .ok();
    run_as(
        &f,
        &c.b,
        &["update", &gate_id, "--set-metadata", "Review.Verdict=fail"],
        ACTOR_B,
    )
    .ok();
    // Pin both notes to the same clock so rule 2 falls through to the byte-order
    // tie-break: "pass" > "fail".
    let clock = "2026-12-30T00:00:00.000Z";
    let rel = gate_rel(&gate_id);
    for (data, message) in [
        (&c.data_a, "pin A's gate note clock"),
        (&c.data_b, "pin B's gate note clock"),
    ] {
        rewrite_note(&f, data, &rel, message, |props| {
            props.insert("updated_at".to_string(), Prop::Text(clock.to_string()));
        });
    }

    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "two clones setting the same gate key with equal clocks");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let gates = gate_list(&f, cwd, &[]);
        assert_eq!(gates.len(), 1, "{name}: {gates:?}");
        assert_eq!(gates[0]["id"], gate_id.as_str(), "{name}: {gates:?}");
        assert_eq!(
            gates[0]["state"], "pending",
            "{name}: the metadata clash leaves the gate state alone"
        );
        assert_eq!(
            gates[0]["metadata"],
            json!({"Review.Verdict": "pass"}),
            "{name}: the larger value by byte order wins"
        );
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.id, gate_id);
    assert_eq!(record.field.as_deref(), Some("meta.Review.Verdict"));
    assert_eq!(record.kept, json!("pass"));
    assert_eq!(record.lost, json!("fail"));
    assert_eq!(record.detail["clocks"]["ours"], clock);
    assert_eq!(record.detail["clocks"]["theirs"], clock);
    assert_eq!(record.actor, ACTOR_A);
    assert!(
        conflicts(&c.store_b).is_empty(),
        "B fast-forwards: no records of its own"
    );
}

#[test]
fn a_merged_union_over_the_key_limit_merges_and_doctor_warns() {
    let f = Fixture::new("sync-meta-union").expect("fixture");
    let c = two_clones(&f, "meta-union");
    let id = create_issue(&f, &c.a, "Union issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // Each side sets 200 different keys: under the limit on each side, 400 in
    // the union the merge keeps.
    set_many_keys(&f, &c.a, &id, "alpha", "a", 200, ACTOR_A);
    set_many_keys(&f, &c.b, &id, "beta", "b", 200, ACTOR_B);
    assert_eq!(
        show(&f, &c.a, &id)["metadata"]
            .as_object()
            .expect("A's metadata")
            .len(),
        200
    );
    assert_eq!(
        show(&f, &c.b, &id)["metadata"]
            .as_object()
            .expect("B's metadata")
            .len(),
        200
    );

    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "a merged metadata union over the key limit");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let metadata = show(&f, cwd, &id)["metadata"].clone();
        let map = metadata
            .as_object()
            .unwrap_or_else(|| panic!("{name}: metadata is not an object: {metadata}"));
        assert_eq!(map.len(), 400, "{name}: the union is kept");
        assert_eq!(map.get("alpha.k000"), Some(&json!("a")), "{name}");
        assert_eq!(map.get("beta.k199"), Some(&json!("b")), "{name}");
    }
    for (name, store) in [("A", &c.store_a), ("B", &c.store_b)] {
        assert!(
            conflicts(store).is_empty(),
            "{name}: different keys are no conflict"
        );
    }

    // The merge kept the union; only `doctor` reports it, as a warning.
    let run = run_as(&f, &c.a, &["--json", "doctor"], ACTOR_A);
    run.ok();
    let check = run.json()["data"]["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["check"] == "metadata")
        .cloned()
        .unwrap_or_else(|| panic!("no metadata check: {}", run.stdout));
    assert_eq!(check["status"], "warn", "{check}");
    assert_eq!(check["fixable"], false, "{check}");
    assert_eq!(
        check["message"],
        json!(format!("{id} has 400 metadata keys (limit 256)")),
        "{check}"
    );
}

#[test]
fn a_noop_metadata_call_creates_no_note_change() {
    let f = Fixture::new("sync-meta-noop").expect("fixture");
    let c = two_clones(&f, "meta-noop");
    let id = create_with_metadata(
        &f,
        &c.a,
        "No-op metadata",
        &["--set-metadata", "same.key=v"],
        ACTOR_A,
    );
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    let rel = issue_rel(&id);
    let before = std::fs::read(c.data_a.join(&rel)).expect("read the note");
    let clock_before = clock_of(&f, &c.a, &id);

    // Removing an absent key changes nothing.
    let run = run_as(
        &f,
        &c.a,
        &["update", &id, "--remove-metadata", "absent.key"],
        ACTOR_A,
    );
    run.ok();
    assert_eq!(
        std::fs::read(c.data_a.join(&rel)).expect("read the note"),
        before,
        "a no-op metadata call leaves the note bytes identical"
    );
    assert_eq!(
        clock_of(&f, &c.a, &id),
        clock_before,
        "a no-op metadata call does not move updated_at"
    );
    assert_eq!(
        f.git(&c.data_a, &["status", "--porcelain"])
            .expect("git status"),
        "",
        "the data work tree is still clean"
    );

    // Setting a key to the value it already holds changes nothing either.
    let run = run_as(
        &f,
        &c.a,
        &["update", &id, "--set-metadata", "same.key=v"],
        ACTOR_A,
    );
    run.ok();
    assert_eq!(
        std::fs::read(c.data_a.join(&rel)).expect("read the note"),
        before,
        "setting a key to its current value leaves the note bytes identical"
    );
    assert_eq!(
        clock_of(&f, &c.a, &id),
        clock_before,
        "setting a key to its current value does not move updated_at"
    );

    // With nothing written there is nothing for sync to commit or merge.
    let dry = run_as(&f, &c.a, &["--json", "sync", "--dry-run"], ACTOR_A);
    dry.ok();
    let report = &dry.json()["data"];
    assert_eq!(report["would"], "nothing", "{report}");
    assert_eq!(report["ahead"], 0, "{report}");
    assert_eq!(report["behind"], 0, "{report}");
    assert_eq!(report["uncommitted"], json!([]), "{report}");
    assert_eq!(report["both_sides_changed"], json!([]), "{report}");
}
