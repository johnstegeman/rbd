//! Step 6 two-clone scenarios for the merge driver rules (`docs/design/sync.md`
//! section 7): scenarios 1, 2, 5, 6, 7, 8, 9, 10, 11, 12, 13, 17 and 22.
//!
//! Every scenario runs two clones against one local bare remote, drives the
//! real `rbd` and `git` binaries, and ends with byte-identical data trees,
//! clean work trees and no conflict markers in any note. Later tasks add the
//! remaining scenarios to this file on the same harness: `two_clones(f, tag)`,
//! `sync_ok(f, cwd, actor)`, `sync_ok_binary(f, binary, cwd, actor)`,
//! `sync_fail(f, cwd, actor)`, `conflicts(store)`, `run_as(f, cwd, args, actor)`,
//! `run_as_binary`, `create_issue`, `show`, `clock_of`, `list_all`, `issue_note`,
//! `commit_note` and `assert_converged(f, a, b, data_a, data_b, context)`.

mod common;

use common::*;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

use rbd_core::{
    canonicalize, read_conflicts, render_note, with_store_write, ConflictRecord, Note, Prop,
    DEFAULT_BRANCH,
};
use relate::Value as RelateValue;

use serde_json::Value;

/// The spacing between clock-ordered steps: real `updated_at` milliseconds
/// (design section 7).
const STEP: Duration = Duration::from_millis(5);

/// The actor of clone A.
const ACTOR_A: &str = "ada";
/// The actor of clone B.
const ACTOR_B: &str = "grace";

/// Two clones of one store, both synced with one local bare remote.
struct TwoClones {
    /// A's working directory (`<repo>/sub`), where `rbd` runs.
    a: PathBuf,
    /// B's working directory (`<repo>/sub`), where `rbd` runs.
    b: PathBuf,
    /// The bare remote both clones sync with.
    bare: PathBuf,
    /// A's store directory (`<repo>/.rbd`).
    store_a: PathBuf,
    /// B's store directory (`<repo>/.rbd`).
    store_b: PathBuf,
    /// A's data work tree (`<store>/data`), the repository git merges in.
    data_a: PathBuf,
    /// B's data work tree (`<store>/data`).
    data_b: PathBuf,
}

impl TwoClones {
    fn assert_converged(&self, f: &Fixture, context: &str) {
        assert_converged(f, &self.a, &self.b, &self.data_a, &self.data_b, context);
    }
}

/// Create two clones at `A-<tag>` and `B-<tag>` against one bare remote at
/// `remotes/<tag>.git`: A runs `init --remote <bare>` and syncs (publishing the
/// orphan branch), B runs the same `init` and syncs (fetching it).
fn two_clones(f: &Fixture, tag: &str) -> TwoClones {
    let a_rel = format!("A-{tag}");
    let b_rel = format!("B-{tag}");
    layout_a_at(f, &a_rel).expect("layout A");
    layout_a_at(f, &b_rel).expect("layout B");
    let bare = bare_remote(f, &format!("remotes/{tag}.git")).expect("bare remote");
    let a = f.path(&format!("{a_rel}/sub"));
    let b = f.path(&format!("{b_rel}/sub"));
    let store_a = f.path(&format!("{a_rel}/.rbd"));
    let store_b = f.path(&format!("{b_rel}/.rbd"));
    let data_a = store_a.join("data");
    let data_b = store_b.join("data");
    let bare_arg = bare
        .to_str()
        .expect("the bare remote path is UTF-8")
        .to_string();

    run_as(
        f,
        &a,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        ACTOR_A,
    )
    .ok();
    sync_ok(f, &a, ACTOR_A);
    run_as(
        f,
        &b,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        ACTOR_B,
    )
    .ok();
    sync_ok(f, &b, ACTOR_B);

    TwoClones {
        a,
        b,
        bare,
        store_a,
        store_b,
        data_a,
        data_b,
    }
}

/// Run `rbd sync` in `cwd` as `actor`, expecting exit 0.
fn sync_ok(f: &Fixture, cwd: &Path, actor: &str) -> Run {
    let run = run_as(f, cwd, &["sync"], actor);
    run.ok();
    run
}

/// Run the `rbd` binary at `binary` for `sync` in `cwd` as `actor`, expecting
/// exit 0.
fn sync_ok_binary(f: &Fixture, binary: &Path, cwd: &Path, actor: &str) -> Run {
    let run = run_as_binary(f, binary, cwd, &["sync"], actor);
    run.ok();
    run
}

/// Run `rbd sync` in `cwd` as `actor`, expecting a failure (the caller asserts
/// the exit code and the message).
fn sync_fail(f: &Fixture, cwd: &Path, actor: &str) -> Run {
    let run = run_as(f, cwd, &["sync"], actor);
    assert_ne!(
        run.code, 0,
        "expected the sync to fail, got exit 0\nstdout: {:?}\nstderr: {:?}",
        run.stdout, run.stderr
    );
    run
}

/// The records in a clone's `conflicts.jsonl`, read through `rbd_core`.
fn conflicts(store: &Path) -> Vec<ConflictRecord> {
    read_conflicts(store).expect("read the conflict records")
}

/// `rbd --json list --all` in `cwd`: the digest array of the whole store.
fn list_all(f: &Fixture, cwd: &Path) -> Value {
    let args = vec![
        "--json".to_string(),
        "list".to_string(),
        "--all".to_string(),
    ];
    let output = f.rbd(&args, cwd, &f.home, &[]).expect("run rbd list");
    let run = Run::from_output(output);
    run.ok();
    run.json()["data"].clone()
}

/// Every check a scenario ends with (design section 7): byte-identical data
/// trees, clean git status in both clones, no conflict markers in any note,
/// and `rbd list` agreeing in both stores.
fn assert_converged(f: &Fixture, a: &Path, b: &Path, data_a: &Path, data_b: &Path, context: &str) {
    let tree_a = read_tree(data_a);
    let tree_b = read_tree(data_b);
    assert_eq!(
        tree_a, tree_b,
        "{context}: the two clones' data trees must be byte-identical"
    );
    for (name, data) in [("A", data_a), ("B", data_b)] {
        assert_eq!(
            f.git(data, &["status", "--porcelain"]).expect("git status"),
            "",
            "{context}: {name}'s data work tree must be clean"
        );
    }
    for (name, tree) in [("A", &tree_a), ("B", &tree_b)] {
        for (path, bytes) in tree {
            if !path.ends_with(".md") {
                continue;
            }
            let text = String::from_utf8_lossy(bytes);
            for (index, line) in text.lines().enumerate() {
                assert!(
                    !line.starts_with("<<<<<<<") && !line.starts_with(">>>>>>>"),
                    "{context}: {name}: {path} line {} is a conflict marker: {line:?}",
                    index + 1
                );
            }
        }
    }
    assert_eq!(
        list_all(f, a),
        list_all(f, b),
        "{context}: `rbd list` must agree in both clones"
    );
}

/// The canonical note relate writes for one Issue with the given identity,
/// title and clock, every other property equal (what `rbd create` writes for
/// a plain issue).
fn issue_note(
    name: &str,
    created_at: &str,
    created_by: &str,
    title: &str,
    updated_at: &str,
) -> Vec<u8> {
    let mut props = BTreeMap::new();
    props.insert("created_at".to_string(), Prop::Text(created_at.to_string()));
    props.insert("created_by".to_string(), Prop::Text(created_by.to_string()));
    props.insert("priority".to_string(), Prop::Int(2));
    props.insert("status".to_string(), Prop::Text("open".to_string()));
    props.insert("title".to_string(), Prop::Text(title.to_string()));
    props.insert("type".to_string(), Prop::Text("task".to_string()));
    props.insert("updated_at".to_string(), Prop::Text(updated_at.to_string()));
    let note = Note {
        label: "Issue".to_string(),
        name: name.to_string(),
        props,
        edges: BTreeMap::new(),
    };
    render_note(&note).expect("render the canonical note")
}

/// Write one note into a clone's data work tree and commit it with git, so
/// the clone's next sync hands git a real change on top of the shared base.
fn commit_note(f: &Fixture, data: &Path, rel: &str, bytes: &[u8], message: &str) {
    let path = data.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create the note's directory");
    }
    std::fs::write(&path, bytes).expect("write the note");
    f.git(data, &["add", rel]).expect("stage the note");
    f.git(data, &["commit", "-q", "-m", message])
        .expect("commit the note");
}

/// A clone's `updated_at` clock for one issue, from `rbd show --json`.
fn clock_of(f: &Fixture, cwd: &Path, id: &str) -> String {
    show(f, cwd, id)["updated_at"]
        .as_str()
        .unwrap_or_else(|| panic!("no updated_at on {id}"))
        .to_string()
}

#[test]
fn both_edit_the_same_field() {
    let f = Fixture::new("scn-both-edit-same").expect("fixture");
    let c = two_clones(&f, "same-field");
    let id = create_issue(&f, &c.a, "Shared issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // Both clones edit the title; B's edit is five milliseconds later.
    run_as(
        &f,
        &c.a,
        &["update", &id, "--title", "Title from A"],
        ACTOR_A,
    )
    .ok();
    sleep(STEP);
    run_as(
        &f,
        &c.b,
        &["update", &id, "--title", "Title from B"],
        ACTOR_B,
    )
    .ok();
    let clock_a = clock_of(&f, &c.a, &id);
    let clock_b = clock_of(&f, &c.b, &id);
    assert!(
        clock_b > clock_a,
        "B's edit is the later one (A {clock_a}, B {clock_b})"
    );

    // B publishes; A merges through the driver and publishes the merge; B
    // catches up.
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 1");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(
            issue["title"], "Title from B",
            "{name}: the later updated_at wins"
        );
        assert_eq!(
            issue["updated_at"],
            clock_b.as_str(),
            "{name}: updated_at is the max of the two clocks"
        );
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.id, id);
    assert_eq!(record.field.as_deref(), Some("title"));
    assert_eq!(record.kept, serde_json::json!("Title from B"));
    assert_eq!(record.lost, serde_json::json!("Title from A"));
    assert_eq!(record.detail["clocks"]["ours"], clock_a.as_str());
    assert_eq!(record.detail["clocks"]["theirs"], clock_b.as_str());
    assert_eq!(record.sync, "", "a driver record carries no sync sha");
    assert_eq!(record.actor, ACTOR_A, "the merging clone's actor");
    assert!(
        conflicts(&c.store_b).is_empty(),
        "B only fast-forwarded: no records of its own"
    );
}

#[test]
fn both_edit_different_fields() {
    let f = Fixture::new("scn-diff-fields").expect("fixture");
    let c = two_clones(&f, "diff-fields");
    let id = create_issue(&f, &c.a, "Shared issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A edits the title; B edits the priority, five milliseconds later.
    run_as(
        &f,
        &c.a,
        &["update", &id, "--title", "Title from A"],
        ACTOR_A,
    )
    .ok();
    sleep(STEP);
    run_as(&f, &c.b, &["update", &id, "--priority", "1"], ACTOR_B).ok();

    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 2");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(issue["title"], "Title from A", "{name}: A's edit kept");
        assert_eq!(issue["priority"], 1, "{name}: B's edit kept");
    }
    assert!(
        conflicts(&c.store_a).is_empty(),
        "different fields are no conflict"
    );
    assert!(conflicts(&c.store_b).is_empty());
}

#[test]
fn both_claim() {
    let f = Fixture::new("scn-both-claim").expect("fixture");
    let c = two_clones(&f, "both-claim");
    let id = create_issue(&f, &c.a, "Contested issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // Both clones claim it; B's claim is five milliseconds later.
    run_as(&f, &c.a, &["claim", &id], ACTOR_A).ok();
    sleep(STEP);
    run_as(&f, &c.b, &["claim", &id], ACTOR_B).ok();
    let a_claim = show(&f, &c.a, &id)["claimed_at"]
        .as_str()
        .expect("A's claimed_at")
        .to_string();
    let b_claim = show(&f, &c.b, &id)["claimed_at"]
        .as_str()
        .expect("B's claimed_at")
        .to_string();
    assert!(
        b_claim > a_claim,
        "B's claim is the later one (A {a_claim}, B {b_claim})"
    );
    let clock_a = clock_of(&f, &c.a, &id);
    let clock_b = clock_of(&f, &c.b, &id);
    assert!(clock_b > clock_a, "B's note clock is the later one");

    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 5");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(
            issue["claimed_by"], ACTOR_A,
            "{name}: the earlier claim wins"
        );
        assert_eq!(issue["claimed_at"], a_claim.as_str());
        assert_eq!(issue["status"], "in_progress");
        assert_eq!(issue["updated_at"], clock_b.as_str());
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "claim");
    assert_eq!(record.id, id);
    assert_eq!(record.field.as_deref(), Some("claimed_at"));
    assert_eq!(record.kept, serde_json::json!(a_claim));
    assert_eq!(record.lost, serde_json::json!(b_claim));
    assert_eq!(record.detail["clocks"]["ours"], clock_a.as_str());
    assert_eq!(record.detail["clocks"]["theirs"], clock_b.as_str());
    assert_eq!(record.detail["claimed_by"]["ours"], ACTOR_A);
    assert_eq!(record.detail["claimed_by"]["theirs"], ACTOR_B);
    assert_eq!(record.actor, ACTOR_A);
    assert!(conflicts(&c.store_b).is_empty());
}

#[test]
fn claim_versus_release() {
    let f = Fixture::new("scn-claim-release").expect("fixture");
    let c = two_clones(&f, "claim-release");
    let id = create_issue(&f, &c.a, "Claimed issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A claim both clones share: the base the release and the new claim act on.
    run_as(&f, &c.a, &["claim", &id], ACTOR_A).ok();
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    assert_eq!(
        show(&f, &c.b, &id)["claimed_by"],
        ACTOR_A,
        "B sees the base claim"
    );

    // A releases; B releases and claims again as grace, later still.
    run_as(&f, &c.a, &["release", &id], ACTOR_A).ok();
    sleep(STEP);
    run_as(&f, &c.b, &["release", &id, "--force"], ACTOR_B).ok();
    sleep(STEP);
    run_as(&f, &c.b, &["claim", &id], ACTOR_B).ok();
    let clock_a = clock_of(&f, &c.a, &id);
    let b_claim = show(&f, &c.b, &id)["claimed_at"]
        .as_str()
        .expect("B's new claimed_at")
        .to_string();
    let clock_b = clock_of(&f, &c.b, &id);
    assert!(
        clock_b > clock_a,
        "B's new claim is the later write (A {clock_a}, B {clock_b})"
    );

    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 6");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(issue["claimed_by"], ACTOR_B, "{name}: the claim stays");
        assert_eq!(issue["claimed_at"], b_claim.as_str());
        assert_eq!(
            issue["status"], "in_progress",
            "{name}: a claim normalises the open status to in_progress"
        );
        assert_eq!(issue["updated_at"], clock_b.as_str());
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "claim_over_release");
    assert_eq!(record.id, id);
    assert_eq!(record.field.as_deref(), Some("claimed_at"));
    assert_eq!(record.kept, serde_json::json!(b_claim));
    assert_eq!(record.lost, Value::Null, "the release lost nothing");
    assert_eq!(record.detail["clocks"]["ours"], clock_a.as_str());
    assert_eq!(record.detail["clocks"]["theirs"], clock_b.as_str());
    assert_eq!(record.detail["claimed_by"]["ours"], Value::Null);
    assert_eq!(record.detail["claimed_by"]["theirs"], ACTOR_B);
    assert_eq!(record.actor, ACTOR_A);
    assert!(conflicts(&c.store_b).is_empty());
}

#[test]
fn close_versus_claim() {
    let f = Fixture::new("scn-close-claim").expect("fixture");
    let c = two_clones(&f, "close-claim");
    let id = create_issue(&f, &c.a, "Contested issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A closes the issue; B claims it five milliseconds later, so the claim is
    // the last write.
    run_as(&f, &c.a, &["close", &id, "--reason", "done in A"], ACTOR_A).ok();
    sleep(STEP);
    run_as(&f, &c.b, &["claim", &id], ACTOR_B).ok();
    let clock_a = clock_of(&f, &c.a, &id);
    let b_claim = show(&f, &c.b, &id)["claimed_at"]
        .as_str()
        .expect("B's claimed_at")
        .to_string();
    let clock_b = clock_of(&f, &c.b, &id);
    assert!(
        clock_b > clock_a,
        "the claim is the last write (A {clock_a}, B {clock_b})"
    );

    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 7");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(
            issue["status"], "in_progress",
            "{name}: status by last write, normalised with the claim"
        );
        assert_eq!(issue["claimed_by"], ACTOR_B);
        assert_eq!(issue["claimed_at"], b_claim.as_str());
        assert_eq!(issue["closed_at"], Value::Null, "{name}: the close lost");
        assert_eq!(issue["close_reason"], Value::Null, "{name}: the close lost");
        assert_eq!(issue["updated_at"], clock_b.as_str());
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.id, id);
    assert_eq!(record.field.as_deref(), Some("status"));
    assert_eq!(record.kept, serde_json::json!("in_progress"));
    assert_eq!(record.lost, serde_json::json!("closed"));
    assert_eq!(record.detail["clocks"]["ours"], clock_a.as_str());
    assert_eq!(record.detail["clocks"]["theirs"], clock_b.as_str());
    assert_eq!(record.actor, ACTOR_A);
    assert!(conflicts(&c.store_b).is_empty());
}

#[test]
fn same_id_created_twice() {
    let f = Fixture::new("scn-same-id").expect("fixture");
    let c = two_clones(&f, "same-id");
    let id = "rbd-col1";
    let rel = format!("Issue/{id}.md");

    // Both clones add the same path on top of the same base with different
    // notes, so git hands the driver an empty `%O` for a real add/add.
    let ours = issue_note(
        id,
        "2026-12-23T09:00:00.000Z",
        ACTOR_A,
        "Created by A",
        "2026-12-23T10:00:00.000Z",
    );
    let theirs = issue_note(
        id,
        "2026-12-23T09:00:00.500Z",
        ACTOR_B,
        "Created by B",
        "2026-12-23T10:00:00.005Z",
    );
    commit_note(&f, &c.data_a, &rel, &ours, "add the colliding note in A");
    commit_note(&f, &c.data_b, &rel, &theirs, "add the colliding note in B");

    // B publishes its note first; A's sync then merges B's note into its own
    // through the driver; B catches up.
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 10");

    // One merged note: the earlier note's identity, the later clock's title,
    // in relate's canonical bytes.
    let expected = issue_note(
        id,
        "2026-12-23T09:00:00.000Z",
        ACTOR_A,
        "Created by B",
        "2026-12-23T10:00:00.005Z",
    );
    let tree_a = read_tree(&c.data_a);
    assert_eq!(
        tree_a.get(&rel),
        Some(&expected),
        "the merged note keeps the earlier identity and the later title"
    );
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, id);
        assert_eq!(issue["created_at"], "2026-12-23T09:00:00.000Z", "{name}");
        assert_eq!(
            issue["created_by"], ACTOR_A,
            "{name}: earlier identity wins"
        );
        assert_eq!(issue["title"], "Created by B", "{name}");
        assert_eq!(issue["updated_at"], "2026-12-23T10:00:00.005Z", "{name}");
    }

    let records = conflicts(&c.store_a);
    let kinds: Vec<&str> = records.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(kinds, vec!["field", "id_collision"], "{records:?}");
    let field = &records[0];
    assert_eq!(field.kind, "field");
    assert_eq!(field.id, id);
    assert_eq!(field.field.as_deref(), Some("title"));
    assert_eq!(field.kept, serde_json::json!("Created by B"));
    assert_eq!(field.lost, serde_json::json!("Created by A"));
    let collided = &records[1];
    assert_eq!(collided.id, id);
    assert_eq!(collided.field, None);
    assert_eq!(collided.kept, Value::Null);
    assert_eq!(collided.lost, Value::Null);
    assert_eq!(collided.sync, "");
    assert_eq!(collided.actor, ACTOR_A);
    assert_eq!(
        collided.detail,
        serde_json::json!({
            "ours": String::from_utf8(ours).expect("ours is UTF-8"),
            "theirs": String::from_utf8(theirs).expect("theirs is UTF-8"),
        }),
        "the detail holds both original notes in full"
    );
    assert!(conflicts(&c.store_b).is_empty());
}

#[test]
fn driver_exit_6_on_a_bad_note() {
    let f = Fixture::new("scn-driver-exit-6").expect("fixture");
    let c = two_clones(&f, "driver-exit-6");
    let id = create_issue(&f, &c.a, "Brittle note", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    let rel = format!("Issue/{id}.md");
    let note_a = c.data_a.join(&rel);
    let note_b = c.data_b.join(&rel);

    // A edits the title through rbd, then hand-edits the note body to hold
    // git conflict markers: relate reads the note, the driver refuses it.
    run_as(
        &f,
        &c.a,
        &["update", &id, "--title", "Title from A"],
        ACTOR_A,
    )
    .ok();
    let good = std::fs::read(&note_a).expect("read A's note");
    let mut marked = String::from_utf8(good).expect("the note is UTF-8");
    marked.push_str("\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> rbd-data\n");
    let marked = marked.into_bytes();
    std::fs::write(&note_a, &marked).expect("write the marked note");
    f.git(&c.data_a, &["add", &rel])
        .expect("stage the marked note in A");
    f.git(&c.data_a, &["commit", "-q", "-m", "hand-marked note in A"])
        .expect("commit the marked note in A");

    // B edits the same note five milliseconds later and publishes it.
    sleep(STEP);
    run_as(
        &f,
        &c.b,
        &["update", &id, "--notes", "notes from B"],
        ACTOR_B,
    )
    .ok();
    sync_ok(&f, &c.b, ACTOR_B);

    let head_before = f.git(&c.data_a, &["rev-parse", "HEAD"]).expect("A's HEAD");
    let remote_before = f
        .git(&c.bare, &["rev-parse", "refs/heads/rbd-data"])
        .expect("the remote tip");

    // A's sync hands the marked note to the driver, which exits 6: the path is
    // left unmerged, `%A` is unchanged, and sync stops with exit 6 naming it.
    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(6);
    assert!(
        run.stderr.contains(&rel),
        "the failure names the note {rel}: {:?}",
        run.stderr
    );
    let unmerged = f
        .git(&c.data_a, &["ls-files", "--unmerged"])
        .expect("unmerged paths");
    assert!(
        unmerged.contains(&rel),
        "{rel} is left unmerged: {unmerged:?}"
    );
    let git_dir = f
        .git(&c.data_a, &["rev-parse", "--git-dir"])
        .expect("the data git dir");
    assert!(
        c.data_a.join(&git_dir).join("MERGE_HEAD").is_file(),
        "the merge is left in progress for the next sync"
    );
    assert_eq!(
        std::fs::read(&note_a).expect("read A's note after the failure"),
        marked,
        "%A is byte-identical to what git handed the driver"
    );
    assert_eq!(
        f.git(&c.data_a, &["rev-parse", "HEAD"]).expect("A's HEAD"),
        head_before,
        "the failed merge leaves HEAD alone"
    );
    assert_eq!(
        f.git(&c.bare, &["rev-parse", "refs/heads/rbd-data"])
            .expect("the remote tip"),
        remote_before,
        "the failed merge pushes nothing"
    );
    assert!(
        conflicts(&c.store_a).is_empty(),
        "a driver that exits 6 records nothing"
    );

    // A person resolves the note without markers and stages it; the next sync
    // resumes the merge and finishes it.
    let resolved = std::fs::read(&note_b).expect("read B's note");
    std::fs::write(&note_a, &resolved).expect("write the resolved note");
    f.git(&c.data_a, &["add", &rel])
        .expect("stage the resolved note");
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 17");
    let parents = f
        .git(&c.data_a, &["rev-list", "--parents", "-n", "1", "HEAD"])
        .expect("A's data HEAD and its parents");
    assert_eq!(
        parents.split_whitespace().count(),
        3,
        "the resumed sync completes a merge commit: {parents}"
    );
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(issue["notes"], "notes from B", "{name}: the resolution");
    }
}

#[test]
fn moved_binary_path_with_spaces() {
    let f = Fixture::new("scn-moved-binary").expect("fixture");
    // The rbd binary is copied into a temp directory whose name has a space and
    // every clone runs through the copy, so the registered driver command
    // quotes that path (design section 5).
    let moved_dir = f.path("rbd bin");
    std::fs::create_dir_all(&moved_dir).expect("create the moved binary dir");
    let moved = moved_dir.join(format!("rbd{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_rbd"), &moved).expect("copy the rbd binary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&moved)
            .expect("stat the moved binary")
            .permissions();
        perms.set_mode(perms.mode() | 0o755);
        std::fs::set_permissions(&moved, perms).expect("make the moved binary executable");
    }

    // A's store has an ordinary path; B's store path has a space and a
    // non-ASCII character (the global review focus).
    let a_rel = "A";
    let b_rel = "B störe";
    layout_a_at(&f, a_rel).expect("layout A");
    layout_a_at(&f, b_rel).expect("layout B");
    let a = f.path(&format!("{a_rel}/sub"));
    let b = f.path(&format!("{b_rel}/sub"));
    let store_a = f.path(&format!("{a_rel}/.rbd"));
    let store_b = f.path(&format!("{b_rel}/.rbd"));
    let data_a = store_a.join("data");
    let data_b = store_b.join("data");
    let store_b_text = store_b.to_str().expect("B's store path is UTF-8");
    assert!(
        store_b_text.contains(' ') && !store_b_text.is_ascii(),
        "B's store path has a space and a non-ASCII character: {store_b_text}"
    );
    let bare = bare_remote(&f, "remotes/data.git").expect("bare remote");
    let bare_arg = bare
        .to_str()
        .expect("the bare remote path is UTF-8")
        .to_string();

    run_as_binary(
        &f,
        &moved,
        &a,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        ACTOR_A,
    )
    .ok();
    sync_ok_binary(&f, &moved, &a, ACTOR_A);
    let created = run_as_binary(
        &f,
        &moved,
        &a,
        &["--json", "create", "Shared issue"],
        ACTOR_A,
    );
    created.ok();
    let id = created.json()["data"]["id"]
        .as_str()
        .expect("the created issue id")
        .to_string();
    sync_ok_binary(&f, &moved, &a, ACTOR_A);
    run_as_binary(
        &f,
        &moved,
        &b,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        ACTOR_B,
    )
    .ok();
    sync_ok_binary(&f, &moved, &b, ACTOR_B);

    // Clobber the registered driver in both data repos: the merge below only
    // works if `sync` re-asserts the driver command (design section 5: a moved
    // or upgraded binary heals itself), so this makes the assertion below
    // falsifiable.
    for data in [&data_a, &data_b] {
        f.git(
            data,
            &[
                "config",
                "merge.rbd.driver",
                "stale merge-driver %O %A %B %P",
            ],
        )
        .expect("clobber merge.rbd.driver");
    }

    for (name, data) in [("A", &data_a), ("B", &data_b)] {
        assert_eq!(
            f.git(data, &["config", "merge.rbd.driver"])
                .expect("merge.rbd.driver"),
            "stale merge-driver %O %A %B %P",
            "{name}: the stale registration is in place before the sync"
        );
    }

    // A two-sided edit merges through the moved, quoted driver command.
    run_as_binary(
        &f,
        &moved,
        &a,
        &["update", &id, "--title", "Title from A"],
        ACTOR_A,
    )
    .ok();
    sleep(STEP);
    run_as_binary(
        &f,
        &moved,
        &b,
        &["update", &id, "--title", "Title from B"],
        ACTOR_B,
    )
    .ok();
    let clock_a = clock_of(&f, &a, &id);
    let clock_b = clock_of(&f, &b, &id);
    assert!(
        clock_b > clock_a,
        "B's edit is the later one (A {clock_a}, B {clock_b})"
    );

    sync_ok_binary(&f, &moved, &b, ACTOR_B);
    sync_ok_binary(&f, &moved, &a, ACTOR_A);
    sync_ok_binary(&f, &moved, &b, ACTOR_B);

    for (name, data) in [("A", &data_a), ("B", &data_b)] {
        let configured = f
            .git(data, &["config", "merge.rbd.driver"])
            .expect("merge.rbd.driver");
        // `"<exe>" merge-driver %O %A %B %P`: the executable inside the quotes
        // is the moved binary (its directory has a space), compared through
        // `canonicalize` so drive-letter case or a symlinked temp dir cannot
        // break exact equality between `current_exe` and the copied path.
        let (exe, tail) = configured
            .strip_prefix('"')
            .and_then(|rest| rest.split_once("\" "))
            .unwrap_or_else(|| {
                panic!("{name}: merge.rbd.driver is not a quoted command: {configured}")
            });
        assert_eq!(
            tail, "merge-driver %O %A %B %P",
            "{name}: the registered driver arguments: {configured}"
        );
        assert!(
            exe.contains("rbd bin"),
            "{name}: the registered driver is the moved binary: {configured}"
        );
        assert_eq!(
            canonicalize(Path::new(&exe.replace('\\', "/"))),
            canonicalize(&moved),
            "{name}: sync re-asserts the moved, quoted driver command: {configured}"
        );
    }
    assert_converged(&f, &a, &b, &data_a, &data_b, "scenario 22");
    for (name, cwd) in [("A", &a), ("B", &b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(issue["title"], "Title from B", "{name}: the merge worked");
        assert_eq!(issue["updated_at"], clock_b.as_str(), "{name}");
    }
    let records = conflicts(&store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    assert_eq!(records[0].kind, "field");
    assert_eq!(records[0].field.as_deref(), Some("title"));
    assert_eq!(records[0].actor, ACTOR_A);
}

/// Run `rbd --json sync` in `cwd` as `actor`, expecting exit 0, and return
/// the envelope's data object (the summary counts).
fn sync_json_ok(f: &Fixture, cwd: &Path, actor: &str) -> Value {
    let run = run_as(f, cwd, &["--json", "sync"], actor);
    run.ok();
    run.json()["data"].clone()
}

/// A data work tree's HEAD sha after a sync.
fn head_of(f: &Fixture, data: &Path) -> String {
    f.git(data, &["rev-parse", "HEAD"]).expect("the data HEAD")
}

/// Seed a durable issue's BLOCKS edge to a local-only Wisp through the store
/// (there is no wisp command yet): relate writes the issue's note with the
/// link and `Wisp/<name>.md` locally, which the vault's `.gitignore` keeps
/// out of git.
fn seed_wisp_edge(data: &Path, issue: &str, wisp: &str, actor: &str, at: &str) {
    let mut params = BTreeMap::new();
    params.insert("issue".to_string(), RelateValue::String(issue.into()));
    params.insert("wisp".to_string(), RelateValue::String(wisp.into()));
    params.insert("actor".to_string(), RelateValue::String(actor.into()));
    params.insert("at".to_string(), RelateValue::String(at.into()));
    with_store_write(data, |conn| {
        conn.query_with_params(
            "MATCH (i:Issue {name: $issue}) \
             CREATE (w:Wisp {name: $wisp, title: $wisp, status: 'open', priority: 2, \
             created_at: $at, updated_at: $at, created_by: $actor}) \
             CREATE (i)-[:BLOCKS {created_at: $at, created_by: $actor}]->(w)",
            params.clone(),
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("seed the wisp edge");
}

#[test]
fn concurrent_dep_add_closing_a_cycle() {
    let f = Fixture::new("scn-concurrent-cycle").expect("fixture");
    let c = two_clones(&f, "cycle");
    let first = create_issue(&f, &c.a, "First issue", ACTOR_A);
    let second = create_issue(&f, &c.a, "Second issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // Each clone adds one edge of a two-edge cycle: neither closes a cycle on
    // its own base; B's edge is five milliseconds later.
    run_as(
        &f,
        &c.a,
        &["dep", "add", &first, "blocks", &second],
        ACTOR_A,
    )
    .ok();
    sleep(STEP);
    run_as(
        &f,
        &c.b,
        &["dep", "add", &second, "blocks", &first],
        ACTOR_B,
    )
    .ok();

    // B publishes its edge; A merges both and validation drops the later one.
    sync_ok(&f, &c.b, ACTOR_B);
    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(summary["merged"], 0, "no driver conflict: {summary:?}");
    assert_eq!(summary["fixes"], 1, "one validation fix: {summary:?}");
    let merge_sha = head_of(&f, &c.data_a);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 8");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let survives = show(&f, cwd, &first);
        let out = survives["edges"]["BLOCKS"]["out"]
            .as_array()
            .expect("the BLOCKS out array");
        assert_eq!(out.len(), 1, "{name}: one edge survives: {survives}");
        assert_eq!(out[0]["id"], second.as_str(), "{name}: A's earlier edge");
        let dropped = show(&f, cwd, &second);
        assert_eq!(
            dropped["edges"]["BLOCKS"]["out"],
            serde_json::json!([]),
            "{name}: the later edge is dropped"
        );
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "cycle_fixed");
    assert_eq!(record.id, second, "the dropped edge is stored on its from");
    assert_eq!(
        record.lost,
        serde_json::json!(format!("BLOCKS->Issue/{first}"))
    );
    assert_eq!(record.detail["type"], "BLOCKS");
    assert_eq!(record.detail["from"], second.as_str());
    assert_eq!(record.detail["to"], first.as_str());
    assert_eq!(record.actor, ACTOR_A);
    assert_eq!(
        record.sync, merge_sha,
        "the record names the commit that carries the fix"
    );
    assert!(
        conflicts(&c.store_b).is_empty(),
        "B fast-forwards: no records of its own"
    );
}

#[test]
fn concurrent_parent_of_two_parents() {
    let f = Fixture::new("scn-two-parents").expect("fixture");
    let c = two_clones(&f, "two-parents");
    let first_parent = create_issue(&f, &c.a, "First parent", ACTOR_A);
    let second_parent = create_issue(&f, &c.a, "Second parent", ACTOR_A);
    let child = create_issue(&f, &c.a, "The child", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // Both clones give the child a parent concurrently; A's edge is the
    // earlier one.
    run_as(
        &f,
        &c.a,
        &["dep", "add", &first_parent, "parent_of", &child],
        ACTOR_A,
    )
    .ok();
    sleep(STEP);
    run_as(
        &f,
        &c.b,
        &["dep", "add", &second_parent, "parent_of", &child],
        ACTOR_B,
    )
    .ok();

    sync_ok(&f, &c.b, ACTOR_B);
    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(summary["merged"], 0, "no driver conflict: {summary:?}");
    assert_eq!(summary["fixes"], 1, "one validation fix: {summary:?}");
    let merge_sha = head_of(&f, &c.data_a);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 9");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &child);
        assert_eq!(
            issue["parent"],
            first_parent.as_str(),
            "{name}: the earliest edge's parent is kept"
        );
        let parents = issue["edges"]["PARENT_OF"]["in"]
            .as_array()
            .expect("the PARENT_OF in array");
        assert_eq!(
            parents.len(),
            1,
            "{name}: one parent edge survives: {parents:?}"
        );
        assert_eq!(parents[0]["id"], first_parent.as_str());
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "two_parents_fixed");
    assert_eq!(record.id, child);
    assert_eq!(record.kept, serde_json::json!(first_parent));
    assert_eq!(record.lost, serde_json::json!(second_parent));
    let mut parents = vec![first_parent.clone(), second_parent.clone()];
    parents.sort();
    assert_eq!(record.detail["parents"], serde_json::json!(parents));
    assert_eq!(record.actor, ACTOR_A);
    assert_eq!(record.sync, merge_sha);
    assert!(
        conflicts(&c.store_b).is_empty(),
        "B fast-forwards: no records of its own"
    );
}

#[test]
fn a_wisp_edge_is_removed() {
    let f = Fixture::new("scn-wisp-edge").expect("fixture");
    let c = two_clones(&f, "wisp-edge");
    let id = create_issue(&f, &c.a, "Durable issue", ACTOR_A);
    let other = create_issue(&f, &c.a, "Other issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // The durable issue links to a local-only wisp in A's store; the wisp note
    // stays in the gitignored `Wisp/` directory.
    seed_wisp_edge(
        &c.data_a,
        &id,
        "rbd-w1",
        ACTOR_A,
        "2026-12-23T11:00:00.000Z",
    );
    assert!(
        c.data_a.join("Wisp/rbd-w1.md").is_file(),
        "the wisp note is written locally"
    );

    // B publishes an unrelated change so A's sync merges and validation runs.
    run_as(
        &f,
        &c.b,
        &["update", &other, "--title", "Title from B"],
        ACTOR_B,
    )
    .ok();
    sync_ok(&f, &c.b, ACTOR_B);

    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(summary["merged"], 0, "no driver conflict: {summary:?}");
    assert_eq!(summary["fixes"], 1, "one validation fix: {summary:?}");
    let merge_sha = head_of(&f, &c.data_a);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 11");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(
            issue["edges"]["BLOCKS"]["out"],
            serde_json::json!([]),
            "{name}: the durable-to-wisp edge is gone"
        );
    }
    // The wisp never reached the remote: no Wisp path is tracked or pushed.
    let remote_files = f
        .git(&c.bare, &["ls-tree", "-r", "--name-only", DEFAULT_BRANCH])
        .expect("the remote tree");
    assert!(
        !remote_files.lines().any(|path| path.starts_with("Wisp/")),
        "the remote holds no wisp: {remote_files:?}"
    );
    for (name, data) in [("A", &c.data_a), ("B", &c.data_b)] {
        let tracked = f.git(data, &["ls-files"]).expect("tracked paths");
        assert!(
            !tracked.lines().any(|path| path.starts_with("Wisp/")),
            "{name}: the index holds no wisp: {tracked:?}"
        );
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "wisp_edge_removed");
    assert_eq!(record.id, id);
    assert_eq!(record.lost, serde_json::json!("BLOCKS->Wisp/rbd-w1"));
    assert_eq!(record.detail["type"], "BLOCKS");
    assert_eq!(record.detail["from"], id.as_str());
    assert_eq!(record.detail["to"], "rbd-w1");
    assert_eq!(record.actor, ACTOR_A);
    assert_eq!(record.sync, merge_sha);
    assert!(
        conflicts(&c.store_b).is_empty(),
        "B fast-forwards: no records of its own"
    );
}

#[test]
fn a_dangling_link_is_removed() {
    let f = Fixture::new("scn-dangling-link").expect("fixture");
    let c = two_clones(&f, "dangling-link");
    let target = create_issue(&f, &c.a, "Deleted target", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A links a new issue to the target; B deletes the target's note with a
    // plain git client and publishes the deletion. The merge leaves A's link
    // dangling (a one-sided change git never hands to the driver).
    let linker = create_issue(&f, &c.a, "Linking issue", ACTOR_A);
    run_as(
        &f,
        &c.a,
        &["dep", "add", &linker, "blocks", &target],
        ACTOR_A,
    )
    .ok();
    let target_rel = format!("Issue/{target}.md");
    f.git(&c.data_b, &["rm", "-q", &target_rel])
        .expect("delete the target note in B");
    f.git(
        &c.data_b,
        &["commit", "-q", "-m", "delete the target note in B"],
    )
    .expect("commit the deletion in B");
    sync_ok(&f, &c.b, ACTOR_B);

    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(summary["merged"], 0, "no driver conflict: {summary:?}");
    assert_eq!(summary["fixes"], 1, "one validation fix: {summary:?}");
    let merge_sha = head_of(&f, &c.data_a);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 12");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, &linker);
        assert_eq!(
            issue["edges"]["BLOCKS"]["out"],
            serde_json::json!([]),
            "{name}: the dangling edge is gone"
        );
    }
    for (name, data) in [("A", &c.data_a), ("B", &c.data_b)] {
        let tree = read_tree(data);
        assert!(
            !tree.contains_key(&target_rel),
            "{name}: the deleted note is gone"
        );
        let linker_rel = format!("Issue/{linker}.md");
        let note = String::from_utf8(tree[&linker_rel].clone()).expect("the linker note is UTF-8");
        assert!(
            !note.contains(&target),
            "{name}: the note no longer links to the deleted issue: {note}"
        );
    }

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "stub_removed");
    assert_eq!(record.id, target);
    assert_eq!(record.detail["label"], "Issue");
    assert_eq!(record.detail["note"], serde_json::json!(target_rel));
    assert_eq!(record.actor, ACTOR_A);
    assert_eq!(record.sync, merge_sha);
    assert!(
        conflicts(&c.store_b).is_empty(),
        "B fast-forwards: no records of its own"
    );
}

#[test]
fn case_only_pair_keeps_the_lowercase_note() {
    let f = Fixture::new("scn-case-only").expect("fixture");
    let c = two_clones(&f, "case-only");
    let lower_id = "rbd-abc";
    let lower_rel = format!("Issue/{lower_id}.md");
    let upper_rel = "Issue/RBD-ABC.md";
    let lower = issue_note(
        lower_id,
        "2026-12-23T09:00:00.000Z",
        ACTOR_A,
        "Lowercase note",
        "2026-12-23T10:00:00.000Z",
    );
    let upper = issue_note(
        "RBD-ABC",
        "2026-12-23T09:00:00.000Z",
        "plain-git",
        "Uppercase note",
        "2026-12-23T10:00:00.000Z",
    );
    let upper_text = String::from_utf8(upper.clone()).expect("the upper note is UTF-8");

    // A publishes an issue first, so the plain client clones on top of it and
    // A's next sync is a real three-way merge rather than a fast-forward.
    let _first = create_issue(&f, &c.a, "First issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);

    // A plain git client pushes both case variants in one commit: the
    // lowercase note from its work tree, the other through the index, so the
    // collision does not depend on a case-sensitive file system.
    let plain = f.path("plain-client");
    let plain_arg = plain.to_str().expect("the plain clone path is UTF-8");
    let bare_arg = c.bare.to_str().expect("the bare remote path is UTF-8");
    f.git(
        &f.root,
        &["clone", "-q", "-b", DEFAULT_BRANCH, bare_arg, plain_arg],
    )
    .expect("clone the bare remote");
    let lower_path = plain.join(&lower_rel);
    std::fs::create_dir_all(lower_path.parent().expect("the note's directory"))
        .expect("create the note's directory");
    std::fs::write(&lower_path, &lower).expect("write the lowercase note");
    f.git(&plain, &["add", &lower_rel])
        .expect("stage the lowercase note");
    let upper_file = f.path("RBD-ABC.md");
    std::fs::write(&upper_file, &upper).expect("write the upper note outside the work tree");
    let upper_file_arg = upper_file.to_str().expect("the upper note path is UTF-8");
    let upper_sha = f
        .git(&plain, &["hash-object", "-w", upper_file_arg])
        .expect("hash the upper note");
    f.git(
        &plain,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            "100644",
            &upper_sha,
            upper_rel,
        ],
    )
    .expect("stage the upper path in the index");
    f.git(
        &plain,
        &["commit", "-q", "-m", "add the case-only colliding notes"],
    )
    .expect("commit the collision");
    f.git(&plain, &["push", "-q", "origin", DEFAULT_BRANCH])
        .expect("push the collision from the plain client");

    // A creates one more issue, so its sync three-way merges the remote tip:
    // on a case-insensitive file system that leaves the colliding index entry
    // with content differing from both the work tree and HEAD.
    let _second = create_issue(&f, &c.a, "Second issue", ACTOR_A);

    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(summary["merged"], 0, "no driver conflict: {summary:?}");
    let fix_sha = head_of(&f, &c.data_a);
    let tracked = f.git(&c.data_a, &["ls-files"]).expect("A's tracked paths");
    assert!(
        tracked.lines().any(|path| path == lower_rel),
        "A keeps the lowercase path: {tracked:?}"
    );
    assert!(
        !tracked.lines().any(|path| path == upper_rel),
        "A drops the uppercase path: {tracked:?}"
    );
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 13");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let issue = show(&f, cwd, lower_id);
        assert_eq!(
            issue["title"], "Lowercase note",
            "{name}: the lowercase note is the survivor"
        );
    }
    for (name, data) in [("A", &c.data_a), ("B", &c.data_b)] {
        let tree = read_tree(data);
        assert_eq!(
            tree.get(&lower_rel),
            Some(&lower),
            "{name}: the lowercase note survives in full"
        );
        assert!(
            !tree.contains_key(upper_rel),
            "{name}: the uppercase note is dropped"
        );
        let tracked = f.git(data, &["ls-files"]).expect("tracked paths");
        assert!(
            tracked.lines().any(|path| path == lower_rel),
            "{name}: ls-files lists the lowercase path: {tracked:?}"
        );
        assert_eq!(
            tracked
                .lines()
                .filter(|path| path.eq_ignore_ascii_case(&lower_rel))
                .count(),
            1,
            "{name}: ls-files lists only the lowercase path: {tracked:?}"
        );
    }
    let remote_files = f
        .git(&c.bare, &["ls-tree", "-r", "--name-only", DEFAULT_BRANCH])
        .expect("the remote tree");
    assert!(
        remote_files.lines().any(|path| path == lower_rel),
        "the remote carries the lowercase note: {remote_files:?}"
    );
    assert!(
        !remote_files.lines().any(|path| path == upper_rel),
        "the remote carries no uppercase path: {remote_files:?}"
    );

    let records = conflicts(&c.store_a);
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "bad_id");
    assert_eq!(
        record.id, upper_rel,
        "the bad id names the dropped note path"
    );
    assert_eq!(record.field, None);
    assert_eq!(record.kept, Value::Null);
    assert_eq!(record.lost, Value::Null);
    assert_eq!(record.detail["dropped"], upper_rel);
    assert_eq!(
        record.detail["text"],
        upper_text.as_str(),
        "the record keeps the dropped note's full text"
    );
    assert_eq!(record.actor, ACTOR_A);
    assert_eq!(
        record.sync, fix_sha,
        "the record names the commit that carries the settle"
    );
    assert!(
        conflicts(&c.store_b).is_empty(),
        "B fast-forwards: no records of its own"
    );
}
