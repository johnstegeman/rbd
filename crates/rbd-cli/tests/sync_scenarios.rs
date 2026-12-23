//! Step 6 sync scenarios for the merge driver rules and the sync state machine
//! (`docs/design/sync.md` section 7): scenarios 1, 2, 3, 4, 5, 6, 7, 8, 9, 10,
//! 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21 and 22, plus the
//! unrelated-histories refusal of section 3.1, the wisp directory isolation
//! (scenario 11's invariant: a `Wisp/….md` on disk never enters a commit or the
//! remote) and three-clone round-robin convergence.
//!
//! Every scenario runs clones against one local bare remote, drives the real
//! `rbd` and `git` binaries, and ends with byte-identical data trees, clean
//! work trees and no conflict markers in any note. `two_clones(f, tag)`,
//! `three_clones(f, tag)`, `sync_ok(f, cwd, actor)`,
//! `sync_ok_binary(f, binary, cwd, actor)`, `sync_fail(f, cwd, actor)`,
//! `conflicts(store)`, `run_as(f, cwd, args, actor)`, `run_as_binary`,
//! `create_issue`, `show`, `clock_of`, `list_all`, `issue_note`, `wisp_note`,
//! `commit_note`, `plain_client`, `plain_push_file` and
//! `assert_converged(f, a, b, data_a, data_b, context)` are the harness.

mod common;

use common::*;

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use rbd_core::{
    canonicalize, read_conflicts, render_note, with_store_write, ConflictRecord, Note, Prop,
    DATA_ONTOLOGY, DEFAULT_BRANCH, ONTOLOGY_FILE, ONTOLOGY_VERSION,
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
/// The actor of clone C.
const ACTOR_C: &str = "heidi";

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

/// Three clones of one store, all synced with one local bare remote.
struct ThreeClones {
    /// A's working directory (`<repo>/sub`), where `rbd` runs.
    a: PathBuf,
    /// B's working directory (`<repo>/sub`), where `rbd` runs.
    b: PathBuf,
    /// C's working directory (`<repo>/sub`), where `rbd` runs.
    c: PathBuf,
    /// A's data work tree (`<store>/data`), the repository git merges in.
    data_a: PathBuf,
    /// B's data work tree (`<store>/data`).
    data_b: PathBuf,
    /// C's data work tree (`<store>/data`).
    data_c: PathBuf,
}

/// Create three clones at `A-<tag>`, `B-<tag>` and `C-<tag>` against one bare
/// remote at `remotes/<tag>.git`: A runs `init --remote <bare>` and syncs
/// (publishing the orphan branch), B and C run the same `init` and sync
/// (fetching it).
fn three_clones(f: &Fixture, tag: &str) -> ThreeClones {
    let a_rel = format!("A-{tag}");
    let b_rel = format!("B-{tag}");
    let c_rel = format!("C-{tag}");
    layout_a_at(f, &a_rel).expect("layout A");
    layout_a_at(f, &b_rel).expect("layout B");
    layout_a_at(f, &c_rel).expect("layout C");
    let bare = bare_remote(f, &format!("remotes/{tag}.git")).expect("bare remote");
    let a = f.path(&format!("{a_rel}/sub"));
    let b = f.path(&format!("{b_rel}/sub"));
    let c = f.path(&format!("{c_rel}/sub"));
    let data_a = f.path(&format!("{a_rel}/.rbd/data"));
    let data_b = f.path(&format!("{b_rel}/.rbd/data"));
    let data_c = f.path(&format!("{c_rel}/.rbd/data"));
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
    run_as(
        f,
        &c,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        ACTOR_C,
    )
    .ok();
    sync_ok(f, &c, ACTOR_C);

    ThreeClones {
        a,
        b,
        c,
        data_a,
        data_b,
        data_c,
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

/// The canonical note relate writes for one Wisp with the given identity,
/// title and clock (there is no wisp command yet; a test writes it by hand).
fn wisp_note(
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
    props.insert("updated_at".to_string(), Prop::Text(updated_at.to_string()));
    let note = Note {
        label: "Wisp".to_string(),
        name: name.to_string(),
        props,
        edges: BTreeMap::new(),
    };
    render_note(&note).expect("render the canonical wisp note")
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

// --- Task 15: the rest of the state machine and the failure table -----------

/// Wrap the `title` frontmatter line in git conflict markers, the way a
/// textual merge leaves a note it could not merge.
fn conflict_marked(bytes: &[u8]) -> Vec<u8> {
    let text = String::from_utf8(bytes.to_vec()).expect("the note is UTF-8");
    let mut out = String::new();
    let mut wrapped = false;
    for line in text.split_inclusive('\n') {
        if !wrapped && line.starts_with("title:") {
            out.push_str("<<<<<<< HEAD\n");
            out.push_str(line);
            out.push_str("=======\n");
            out.push_str("title: the other side\n");
            out.push_str(">>>>>>> rbd-data\n");
            wrapped = true;
        } else {
            out.push_str(line);
        }
    }
    assert!(wrapped, "the note has a `title` frontmatter line");
    out.into_bytes()
}

/// Append a conflict-marker block to a note's body: the shape a note has when
/// a plain `git pull` in `data/` left it unresolved (relate still opens it;
/// the merge driver and the sync refuse it).
fn body_marked(bytes: &[u8]) -> Vec<u8> {
    let mut marked = String::from_utf8(bytes.to_vec()).expect("the note is UTF-8");
    marked.push_str("\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> rbd-data\n");
    marked.into_bytes()
}

/// The 1-based number of the first conflict-marker line in `bytes`.
fn first_marker_line(bytes: &[u8]) -> usize {
    String::from_utf8_lossy(bytes)
        .lines()
        .position(|line| line.starts_with("<<<<<<<") || line.starts_with(">>>>>>>"))
        .map(|index| index + 1)
        .expect("the note carries a conflict marker")
}

/// Clone the bare remote into `rel` as a plain git client (no rbd, no merge
/// driver registration) and return the clone's path.
fn plain_client(f: &Fixture, bare: &Path, rel: &str) -> PathBuf {
    let plain = f.path(rel);
    let plain_arg = plain.to_str().expect("the plain clone path is UTF-8");
    let bare_arg = bare.to_str().expect("the bare remote path is UTF-8");
    f.git(
        &f.root,
        &["clone", "-q", "-b", DEFAULT_BRANCH, bare_arg, plain_arg],
    )
    .expect("clone the bare remote");
    plain
}

/// Write one file in the plain client, commit it and push the branch.
fn plain_push_file(f: &Fixture, plain: &Path, rel: &str, bytes: &[u8], message: &str) {
    let path = plain.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create the file's directory");
    }
    std::fs::write(&path, bytes).expect("write the plain client's file");
    f.git(plain, &["add", rel])
        .expect("stage the plain client's file");
    f.git(plain, &["commit", "-q", "-m", message])
        .expect("commit the plain client's change");
    f.git(plain, &["push", "-q", "origin", DEFAULT_BRANCH])
        .expect("push the plain client's change");
}

/// Commit a symbolic link at `rel` pointing at `target` from the plain client,
/// through git's index only (mode `120000`), so the test does not depend on
/// the platform's symlink support.
fn plain_push_symlink(f: &Fixture, plain: &Path, rel: &str, target: &Path, message: &str) {
    let target_arg = target
        .to_str()
        .expect("the symlink target path is UTF-8")
        .replace('\\', "/");
    let blob = f.path(&format!("symlink-blob-{}", rel.replace(['/', '\\'], "-")));
    std::fs::write(&blob, &target_arg).expect("write the symlink blob");
    let blob_arg = blob.to_str().expect("the blob path is UTF-8");
    let sha = f
        .git(plain, &["hash-object", "-w", blob_arg])
        .expect("hash the symlink target");
    f.git(
        plain,
        &["update-index", "--add", "--cacheinfo", "120000", &sha, rel],
    )
    .expect("stage the symlink in the index");
    f.git(plain, &["commit", "-q", "-m", message])
        .expect("commit the symlink");
    f.git(plain, &["push", "-q", "origin", DEFAULT_BRANCH])
        .expect("push the symlink");
}

/// Stage `rel` in `repo` with the executable bit set in the index (git mode
/// `100755`), whether or not the file system records it.
fn stage_executable(f: &Fixture, repo: &Path, rel: &str) {
    f.git(repo, &["add", rel]).expect("stage the hook file");
    f.git(repo, &["update-index", "--chmod=+x", rel])
        .expect("mark the hook executable in the index");
}

#[test]
fn both_create_different_ids() {
    let f = Fixture::new("scn-both-create").expect("fixture");
    let c = two_clones(&f, "both-create");
    let a_issue = create_issue(&f, &c.a, "Created in A", ACTOR_A);
    sleep(STEP);
    let b_issue = create_issue(&f, &c.b, "Created in B", ACTOR_B);
    assert_ne!(a_issue, b_issue, "two distinct ids");

    sync_ok(&f, &c.b, ACTOR_B);
    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(summary["merged"], 0, "no driver conflict: {summary:?}");
    assert_eq!(summary["fixes"], 0, "no validation fix: {summary:?}");
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 3");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, &a_issue)["title"],
            "Created in A",
            "{name}: A's issue is present"
        );
        assert_eq!(
            show(&f, cwd, &b_issue)["title"],
            "Created in B",
            "{name}: B's issue is present"
        );
    }
    assert!(
        conflicts(&c.store_a).is_empty(),
        "two creates are no conflict: {:?}",
        conflicts(&c.store_a)
    );
    assert!(conflicts(&c.store_b).is_empty());
}

#[test]
fn delete_versus_modify_keeps_the_file() {
    let f = Fixture::new("scn-delete-modify").expect("fixture");
    let c = two_clones(&f, "delete-modify");
    let modified_then_deleted = create_issue(&f, &c.a, "Modified in A", ACTOR_A);
    let deleted_then_modified = create_issue(&f, &c.a, "Modified in B", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    let first_rel = format!("Issue/{modified_then_deleted}.md");
    let second_rel = format!("Issue/{deleted_then_modified}.md");

    // A modifies the first issue; B deletes its note with a plain git client.
    run_as(
        &f,
        &c.a,
        &["update", &modified_then_deleted, "--title", "Title from A"],
        ACTOR_A,
    )
    .ok();
    f.git(&c.data_b, &["rm", "-q", &first_rel])
        .expect("delete the first note in B");

    // A deletes the second issue's note with a plain git client; B modifies it.
    f.git(&c.data_a, &["rm", "-q", &second_rel])
        .expect("delete the second note in A");
    f.git(
        &c.data_a,
        &["commit", "-q", "-m", "delete the second note in A"],
    )
    .expect("commit A's deletion");
    sleep(STEP);
    run_as(
        &f,
        &c.b,
        &["update", &deleted_then_modified, "--title", "Title from B"],
        ACTOR_B,
    )
    .ok();
    f.git(
        &c.data_b,
        &["commit", "-q", "-am", "delete the first note in B"],
    )
    .expect("commit B's deletion and modification");
    sync_ok(&f, &c.b, ACTOR_B);

    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(
        summary["merged"], 2,
        "two modify/delete conflicts: {summary:?}"
    );
    assert_eq!(summary["fixes"], 0, "nothing to fix: {summary:?}");
    let merge_sha = head_of(&f, &c.data_a);
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 4");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, &modified_then_deleted)["title"],
            "Title from A",
            "{name}: the modification on the side that kept the file wins"
        );
        assert_eq!(
            show(&f, cwd, &deleted_then_modified)["title"],
            "Title from B",
            "{name}: the modification from the other side wins"
        );
    }
    let tree_a = read_tree(&c.data_a);
    for rel in [&first_rel, &second_rel] {
        assert!(tree_a.contains_key(rel), "the modified file is kept: {rel}");
    }

    let records = conflicts(&c.store_a);
    let kinds: Vec<&str> = records.iter().map(|record| record.kind.as_str()).collect();
    assert_eq!(kinds, vec!["delete_modify", "delete_modify"], "{records:?}");
    for record in &records {
        assert_eq!(record.actor, ACTOR_A);
        assert_eq!(record.sync, merge_sha, "the record names the merge commit");
        assert_eq!(record.field, None);
        assert_eq!(record.lost, Value::Null, "a deletion loses nothing");
    }
    let ours_kept = records
        .iter()
        .find(|record| record.id == modified_then_deleted)
        .expect("a record for the note A modified");
    assert_eq!(ours_kept.detail["path"], first_rel.as_str());
    assert_eq!(ours_kept.detail["kept_side"], "ours");
    assert_eq!(ours_kept.detail["deleted_side"], "theirs");
    assert!(
        ours_kept
            .kept
            .as_str()
            .is_some_and(|text| text.contains("Title from A")),
        "the kept note is A's modified note: {:?}",
        ours_kept.kept
    );
    let theirs_kept = records
        .iter()
        .find(|record| record.id == deleted_then_modified)
        .expect("a record for the note B modified");
    assert_eq!(theirs_kept.detail["path"], second_rel.as_str());
    assert_eq!(theirs_kept.detail["kept_side"], "theirs");
    assert_eq!(theirs_kept.detail["deleted_side"], "ours");
    assert!(
        theirs_kept
            .kept
            .as_str()
            .is_some_and(|text| text.contains("Title from B")),
        "the kept note is B's modified note: {:?}",
        theirs_kept.kept
    );
    assert!(
        conflicts(&c.store_b).is_empty(),
        "B fast-forwards: no records of its own"
    );
}

#[test]
fn conflict_markers_exit_6_then_resume() {
    let f = Fixture::new("scn-conflict-markers").expect("fixture");
    let c = two_clones(&f, "conflict-markers");
    let id = create_issue(&f, &c.a, "Around conflict markers", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    let rel = format!("Issue/{id}.md");
    let clean = std::fs::read(c.data_a.join(&rel)).expect("read the canonical note");

    // A plain git client conflicts the note and pushes it.
    let marked = conflict_marked(&clean);
    let marker_line = first_marker_line(&marked);
    let plain = plain_client(&f, &c.bare, "plain-markers");
    plain_push_file(
        &f,
        &plain,
        &rel,
        &marked,
        "a hand-conflicted note from a plain git client",
    );

    // A's own local issue makes this a three-way merge.
    let local = create_issue(&f, &c.a, "A's own issue", ACTOR_A);

    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(6);
    assert!(
        run.stderr.contains(&rel),
        "the failure names the note {rel}: {:?}",
        run.stderr
    );
    assert!(
        run.stderr.contains(&format!("line {marker_line}")),
        "the failure names the marker's line {marker_line}: {:?}",
        run.stderr
    );

    // Git's state is untouched: no merge commit, the merge still in progress,
    // the marked note as it arrived, and the remote where it was.
    let parents = f
        .git(&c.data_a, &["rev-list", "--parents", "-n", "1", "HEAD"])
        .expect("A's HEAD and its parents");
    assert_eq!(
        parents.split_whitespace().count(),
        2,
        "no merge commit was made: {parents}"
    );
    let git_dir = f
        .git(&c.data_a, &["rev-parse", "--git-dir"])
        .expect("the data git dir");
    assert!(
        c.data_a.join(&git_dir).join("MERGE_HEAD").is_file(),
        "the merge is left in progress for the next sync"
    );
    assert_eq!(
        f.git(&c.bare, &["rev-parse", "refs/heads/rbd-data"])
            .expect("the remote tip"),
        f.git(&plain, &["rev-parse", "HEAD"])
            .expect("the plain client's HEAD"),
        "the refused sync pushes nothing"
    );
    assert_eq!(
        std::fs::read(c.data_a.join(&rel)).expect("read the marked note after the failure"),
        marked,
        "the marked note is left as it arrived"
    );
    assert!(
        conflicts(&c.store_a).is_empty(),
        "a refused merge records nothing"
    );

    // A person fixes the note (without `git add`): the next sync resumes the
    // merge, stages the fixed note and finishes.
    std::fs::write(c.data_a.join(&rel), &clean).expect("write the fixed note");
    sync_ok(&f, &c.a, ACTOR_A);
    let resumed = f
        .git(&c.data_a, &["rev-list", "--parents", "-n", "1", "HEAD"])
        .expect("A's HEAD and its parents");
    assert_eq!(
        resumed.split_whitespace().count(),
        3,
        "the resumed sync completes the merge commit: {resumed}"
    );
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 14");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, &id)["title"],
            "Around conflict markers",
            "{name}: the fixed note"
        );
        assert_eq!(
            show(&f, cwd, &local)["title"],
            "A's own issue",
            "{name}: A's local issue"
        );
    }
}

#[test]
fn a_note_relate_cannot_read_stops_the_sync_naming_its_marker_line() {
    let f = Fixture::new("scn-marked-local-note").expect("fixture");
    let c = two_clones(&f, "marked-local-note");
    let id = create_issue(&f, &c.a, "Hand-broken note", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    let rel = format!("Issue/{id}.md");
    let clean = std::fs::read(c.data_a.join(&rel)).expect("read the canonical note");

    // A note relate refuses (markers in the frontmatter) sits in A's own tree:
    // sync exits 6 naming the file and the marker's line (design 3.3).
    let marked = conflict_marked(&clean);
    let marker_line = first_marker_line(&marked);
    commit_note(&f, &c.data_a, &rel, &marked, "a hand-broken note in A");

    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(6);
    assert!(
        run.stderr.contains(&rel),
        "the failure names the note {rel}: {:?}",
        run.stderr
    );
    assert!(
        run.stderr.contains(&format!("line {marker_line}")),
        "the failure names the marker's line {marker_line}: {:?}",
        run.stderr
    );
    assert_eq!(
        std::fs::read(c.data_a.join(&rel)).expect("read the marked note after the failure"),
        marked,
        "the refused sync leaves the note alone"
    );
    assert!(
        conflicts(&c.store_a).is_empty(),
        "a refused open records nothing"
    );

    // Fixing the note lets the next sync through.
    std::fs::write(c.data_a.join(&rel), &clean).expect("write the fixed note");
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    c.assert_converged(&f, "a hand-broken note fixed");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, &id)["title"],
            "Hand-broken note",
            "{name}: the fixed note"
        );
    }
}

#[test]
fn a_resolved_unmerged_note_is_staged_by_the_next_sync() {
    let f = Fixture::new("scn-unmerged-resolve").expect("fixture");
    let c = two_clones(&f, "unmerged-resolve");
    let id = create_issue(&f, &c.a, "Merged by hand", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    let rel = format!("Issue/{id}.md");

    // A's own note carries a conflict-marker block in its body (relate still
    // opens it; the merge driver refuses it); B edits the same note cleanly and
    // publishes it, so git leaves the path unmerged.
    let clean_a = std::fs::read(c.data_a.join(&rel)).expect("read A's note");
    let marked = body_marked(&clean_a);
    commit_note(&f, &c.data_a, &rel, &marked, "a marked note in A");
    run_as(
        &f,
        &c.b,
        &["update", &id, "--notes", "notes from B"],
        ACTOR_B,
    )
    .ok();
    sync_ok(&f, &c.b, ACTOR_B);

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
    assert!(unmerged.contains(&rel), "{rel} is unmerged: {unmerged:?}");

    // The person resolves the note in the work tree and does not run git: the
    // next sync stages the parsing note and completes the merge.
    let resolved = std::fs::read(c.data_b.join(&rel)).expect("read B's note");
    std::fs::write(c.data_a.join(&rel), &resolved).expect("write the resolved note");
    sync_ok(&f, &c.a, ACTOR_A);
    let parents = f
        .git(&c.data_a, &["rev-list", "--parents", "-n", "1", "HEAD"])
        .expect("A's HEAD and its parents");
    assert_eq!(
        parents.split_whitespace().count(),
        3,
        "the resumed sync completes the merge commit: {parents}"
    );
    sync_ok(&f, &c.b, ACTOR_B);
    c.assert_converged(&f, "the unmerged-path resolution");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, &id)["notes"],
            "notes from B",
            "{name}: the resolved note"
        );
    }
}

#[test]
fn crlf_note_is_normalised() {
    let f = Fixture::new("scn-crlf").expect("fixture");
    let c = two_clones(&f, "crlf");
    let id = "rbd-win1";
    let rel = format!("Issue/{id}.md");
    // A body with more than one line: relate leaves `\r\n` inside a note body
    // (design section 1), so the sync has to normalise the note itself.
    let mut props = BTreeMap::new();
    props.insert(
        "created_at".to_string(),
        Prop::Text("2026-12-23T09:00:00.000Z".to_string()),
    );
    props.insert(
        "created_by".to_string(),
        Prop::Text("windows-client".to_string()),
    );
    props.insert(
        "description".to_string(),
        Prop::Text("First body line.\nSecond body line.".to_string()),
    );
    props.insert("priority".to_string(), Prop::Int(2));
    props.insert("status".to_string(), Prop::Text("open".to_string()));
    props.insert(
        "title".to_string(),
        Prop::Text("From a Windows client".to_string()),
    );
    props.insert("type".to_string(), Prop::Text("task".to_string()));
    props.insert(
        "updated_at".to_string(),
        Prop::Text("2026-12-23T10:00:00.000Z".to_string()),
    );
    let canonical = render_note(&Note {
        label: "Issue".to_string(),
        name: id.to_string(),
        props,
        edges: BTreeMap::new(),
    })
    .expect("render the canonical note");
    let mut crlf = Vec::new();
    for &byte in &canonical {
        if byte == b'\n' {
            crlf.push(b'\r');
        }
        crlf.push(byte);
    }
    assert!(
        crlf.windows(2).any(|pair| pair == b"\r\n"),
        "the note carries CRLF line endings"
    );

    let plain = plain_client(&f, &c.bare, "plain-crlf");
    plain_push_file(&f, &plain, &rel, &crlf, "a CRLF note from a Windows client");

    // A's own issue makes this a three-way merge.
    let _local = create_issue(&f, &c.a, "A's own issue", ACTOR_A);
    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(
        summary["merged"], 0,
        "a CRLF note is no conflict: {summary:?}"
    );
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 15");
    for (name, data) in [("A", &c.data_a), ("B", &c.data_b)] {
        let tree = read_tree(data);
        let note = tree
            .get(&rel)
            .unwrap_or_else(|| panic!("{name}: the note is in the tree"));
        assert!(
            !note.windows(2).any(|pair| pair == b"\r\n"),
            "{name}: the note holds no CRLF line ending"
        );
        assert_eq!(
            note, &canonical,
            "{name}: the note is relate's canonical form"
        );
    }
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, id)["title"],
            "From a Windows client",
            "{name}: the normalised note reads back"
        );
    }
}

#[test]
fn ontology_header_conflict() {
    // Part one: the older binary meets a newer header and refuses.
    let f = Fixture::new("scn-ontology-refuse").expect("fixture");
    let c = two_clones(&f, "ontology-refuse");
    let newer_version = ONTOLOGY_VERSION + 98;
    let newer = format!(
        "# rbd-ontology: {newer_version}\nschema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json\n",
    );
    let plain = plain_client(&f, &c.bare, "plain-ontology");
    plain_push_file(
        &f,
        &plain,
        ONTOLOGY_FILE,
        newer.as_bytes(),
        "set a newer ontology header",
    );

    // A edits ontology.yaml too, so both sides changed the file.
    let local = c.data_a.join(ONTOLOGY_FILE);
    let mut ours = std::fs::read_to_string(&local).expect("read A's ontology.yaml");
    ours.push_str("# a local note beside the ontology\n");
    std::fs::write(&local, &ours).expect("write A's ontology.yaml");
    f.git(&c.data_a, &["add", ONTOLOGY_FILE])
        .expect("stage A's ontology.yaml");
    f.git(
        &c.data_a,
        &["commit", "-q", "-m", "a local ontology note in A"],
    )
    .expect("commit A's ontology note");
    let head_before = head_of(&f, &c.data_a);
    let bare_before = f
        .git(&c.bare, &["rev-parse", "refs/heads/rbd-data"])
        .expect("the remote tip");

    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(6);
    let expected = format!("{ONTOLOGY_FILE} is version {newer_version}; upgrade rbd");
    assert!(
        run.stderr.contains(&expected),
        "the older binary refuses the newer header ({expected}): {:?}",
        run.stderr
    );
    assert_eq!(
        head_of(&f, &c.data_a),
        head_before,
        "the refused sync commits nothing"
    );
    assert_eq!(
        f.git(&c.bare, &["rev-parse", "refs/heads/rbd-data"])
            .expect("the remote tip"),
        bare_before,
        "the refused sync pushes nothing"
    );
    let git_dir = f
        .git(&c.data_a, &["rev-parse", "--git-dir"])
        .expect("the data git dir");
    assert!(
        c.data_a.join(&git_dir).join("MERGE_HEAD").is_file(),
        "the merge is left in progress for the next sync"
    );
    assert!(
        conflicts(&c.store_a).is_empty(),
        "an ontology refusal records nothing"
    );

    // Part two: the binary whose ontology is newer replaces an older file.
    let g = Fixture::new("scn-ontology-replace").expect("fixture");
    let replace = two_clones(&g, "ontology-replace");
    let older =
        "# rbd-ontology: 0\nschema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json\n";
    let plain_replace = plain_client(&g, &replace.bare, "plain-ontology-old");
    plain_push_file(
        &g,
        &plain_replace,
        ONTOLOGY_FILE,
        older.as_bytes(),
        "set an older ontology header",
    );

    let _local = create_issue(&g, &replace.a, "A's own issue", ACTOR_A);
    let summary = sync_json_ok(&g, &replace.a, ACTOR_A);
    assert_eq!(
        summary["merged"], 0,
        "an older ontology is no conflict: {summary:?}"
    );
    let replaced = std::fs::read_to_string(replace.data_a.join(ONTOLOGY_FILE))
        .expect("read A's ontology.yaml");
    assert_eq!(
        replaced, DATA_ONTOLOGY,
        "the newer binary writes its own ontology"
    );
    sync_ok(&g, &replace.b, ACTOR_B);
    assert_converged(
        &g,
        &replace.a,
        &replace.b,
        &replace.data_a,
        &replace.data_b,
        "scenario 16 replacing an older ontology",
    );
    let remote_ontology = g
        .git(
            &replace.bare,
            &["show", &format!("{DEFAULT_BRANCH}:{ONTOLOGY_FILE}")],
        )
        .expect("the ontology on the remote");
    assert_eq!(
        remote_ontology,
        DATA_ONTOLOGY.trim_end(),
        "the remote carries the binary's ontology"
    );
    assert!(
        conflicts(&replace.store_a).is_empty(),
        "settling ontology.yaml records nothing: {:?}",
        conflicts(&replace.store_a)
    );
}

/// How long a bounded wait for a gated push runs before it fails the test.
const GATE_DEADLINE: Duration = Duration::from_secs(60);
/// How often a bounded wait looks for the helper's ready sidecar.
const GATE_POLL: Duration = Duration::from_millis(10);

static NEXT_GATED: AtomicUsize = AtomicUsize::new(0);

/// A running `rbd sync` whose pushes wait at `rbd-git-service-helper`'s gate
/// (`remote.origin.receivepack`), so the test decides when a push reaches the
/// remote (the same helper `sync_race.rs` uses).
struct GatedSync {
    child: Child,
    stdout: PathBuf,
    stderr: PathBuf,
    ready: PathBuf,
    signal: PathBuf,
}

impl GatedSync {
    fn spawn(f: &Fixture, cwd: &Path, actor: &str) -> GatedSync {
        let index = NEXT_GATED.fetch_add(1, Ordering::SeqCst);
        let out_dir = f.path(&format!("gated-{index}"));
        std::fs::create_dir_all(&out_dir).expect("create the output directory");
        let stdout = out_dir.join("stdout");
        let stderr = out_dir.join("stderr");
        let signal = out_dir.join("push.signal");
        let mut name = signal.as_os_str().to_os_string();
        name.push(".ready");
        let ready = PathBuf::from(name);
        let mut env = service_env("receivepack", &signal);
        env.extend([
            ("RBD_ACTOR".to_string(), actor.to_string()),
            ("RBD_LOCK_WAIT_MS".to_string(), "30000".to_string()),
        ]);
        let args = vec!["sync".to_string()];
        let child = f
            .rbd_command(&args, cwd, &f.home, &env)
            .stdin(Stdio::null())
            .stdout(Stdio::from(
                File::create(&stdout).expect("create the stdout file"),
            ))
            .stderr(Stdio::from(
                File::create(&stderr).expect("create the stderr file"),
            ))
            .spawn()
            .expect("spawn rbd sync");
        GatedSync {
            child,
            stdout,
            stderr,
            ready,
            signal,
        }
    }

    /// Wait until a gated push other than `previous` is waiting at the gate.
    fn wait_at_gate(&mut self, previous: Option<&str>, what: &str) -> String {
        let deadline = Instant::now() + GATE_DEADLINE;
        loop {
            if let Some(token) = gate_token(&self.ready) {
                if previous != Some(token.as_str()) {
                    return token;
                }
            }
            if Instant::now() >= deadline {
                self.abandon(&format!(
                    "timed out after {} s waiting for {what}",
                    GATE_DEADLINE.as_secs()
                ));
            }
            sleep(GATE_POLL);
        }
    }

    /// Let the push waiting at the gate through.
    fn release(&self) {
        std::fs::write(&self.signal, b"").expect("release the gated push");
    }

    fn abandon(&mut self, message: &str) -> ! {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let stdout = std::fs::read_to_string(&self.stdout).unwrap_or_default();
        let stderr = std::fs::read_to_string(&self.stderr).unwrap_or_default();
        panic!("{message}\nchild stdout: {stdout:?}\nchild stderr: {stderr:?}");
    }

    /// Wait for the child to exit, bounded.
    fn finish(mut self) -> Run {
        let deadline = Instant::now() + GATE_DEADLINE;
        loop {
            match self.child.try_wait().expect("poll the rbd child") {
                Some(status) => {
                    return Run {
                        code: status.code().unwrap_or(-1),
                        stdout: std::fs::read_to_string(&self.stdout).unwrap_or_default(),
                        stderr: std::fs::read_to_string(&self.stderr).unwrap_or_default(),
                    };
                }
                None => {
                    if Instant::now() >= deadline {
                        self.abandon(&format!(
                            "the rbd child did not exit within {} s",
                            GATE_DEADLINE.as_secs()
                        ));
                    }
                    sleep(GATE_POLL);
                }
            }
        }
    }
}

impl Drop for GatedSync {
    fn drop(&mut self) {
        // A gate still waiting when an assertion fails must not leave the
        // child behind.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The token the gate helper wrote into its `.ready` sidecar, or `None` while
/// no invocation is waiting at the gate.
fn gate_token(ready: &Path) -> Option<String> {
    let token = std::fs::read_to_string(ready).ok()?;
    let token = token.trim().to_string();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

#[test]
fn push_retry_one_race() {
    let f = Fixture::new("scn-push-retry").expect("fixture");
    let c = two_clones(&f, "push-retry");

    // A's push waits at the gate while B publishes its own commit.
    let a_issue = create_issue(&f, &c.a, "From A", ACTOR_A);
    let mut sync = GatedSync::spawn(&f, &c.a, ACTOR_A);
    let first_push = sync.wait_at_gate(None, "A's first blocked push");

    sleep(STEP);
    let b_issue = create_issue(&f, &c.b, "From B", ACTOR_B);
    sync_ok(&f, &c.b, ACTOR_B);

    // Releasing the gate lets A's push be rejected; the one retry fetches,
    // merges and pushes again, and that push waits at its own gate.
    sync.release();
    let retry_push = sync.wait_at_gate(Some(&first_push), "A's retry blocked push");
    assert_ne!(
        retry_push, first_push,
        "the retry push is a new gated invocation"
    );
    sync.release();
    let run = sync.finish();
    run.ok();

    assert_eq!(
        f.git(
            &c.bare,
            &["rev-parse", &format!("refs/heads/{DEFAULT_BRANCH}")]
        )
        .expect("the remote tip"),
        head_of(&f, &c.data_a),
        "A pushed the merge the retry made"
    );
    let parents = f
        .git(&c.data_a, &["rev-list", "--parents", "-n", "1", "HEAD"])
        .expect("A's HEAD and its parents");
    assert_eq!(
        parents.split_whitespace().count(),
        3,
        "the retry made a merge commit: {parents}"
    );
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 18");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, &a_issue)["title"],
            "From A",
            "{name}: A's issue"
        );
        assert_eq!(
            show(&f, cwd, &b_issue)["title"],
            "From B",
            "{name}: B's issue"
        );
    }
}

#[test]
fn remote_unreachable_exit_7() {
    let f = Fixture::new("scn-remote-unreachable").expect("fixture");
    let c = two_clones(&f, "remote-unreachable");
    let title = "Committed before the remote vanished";
    let id = create_issue(&f, &c.a, title, ACTOR_A);

    // The remote goes away before A's sync: phase B cannot reach it.
    let vanished = f.path("remotes/vanished.git");
    std::fs::rename(&c.bare, &vanished).expect("move the bare remote away");

    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(7);
    assert!(
        run.stderr.contains("cannot reach remote"),
        "the failure is the transport error: {:?}",
        run.stderr
    );

    // Phase A's commit is intact: the note is committed, the work tree is
    // clean and the store still reads.
    let rel = format!("Issue/{id}.md");
    assert!(
        read_tree(&c.data_a).contains_key(&rel),
        "the local commit holds A's note"
    );
    assert_eq!(
        f.git(&c.data_a, &["status", "--porcelain"])
            .expect("git status"),
        "",
        "A's data work tree is clean after the failed sync"
    );
    let message = f
        .git(&c.data_a, &["log", "-1", "--format=%s"])
        .expect("A's last commit");
    assert!(
        message.starts_with(&format!("rbd: {ACTOR_A} ")),
        "phase A committed the note: {message:?}"
    );
    assert_eq!(show(&f, &c.a, &id)["title"], title);

    // Once the remote answers again the same local commit is pushed.
    std::fs::rename(&vanished, &c.bare).expect("restore the bare remote");
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    c.assert_converged(&f, "scenario 19");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(show(&f, cwd, &id)["title"], title, "{name}");
    }
}

#[test]
fn resume_after_interruption() {
    let f = Fixture::new("scn-resume").expect("fixture");
    let c = two_clones(&f, "resume");
    let a_issue = create_issue(&f, &c.a, "A's own issue", ACTOR_A);
    let b_issue = create_issue(&f, &c.b, "B's own issue", ACTOR_B);
    sync_ok(&f, &c.b, ACTOR_B);

    // The state of a sync killed after the merge started and before the merge
    // commit: A's own note is committed and git's merge is in progress.
    f.git(&c.data_a, &["add", "-A"])
        .expect("stage A's own note");
    f.git(&c.data_a, &["commit", "-q", "-m", "A's own note"])
        .expect("commit A's own note");
    let refspec = format!("+refs/heads/{DEFAULT_BRANCH}:refs/remotes/origin/{DEFAULT_BRANCH}");
    f.git(&c.data_a, &["fetch", "-q", "origin", refspec.as_str()])
        .expect("fetch the remote branch");
    let remote_ref = format!("refs/remotes/origin/{DEFAULT_BRANCH}");
    f.git(
        &c.data_a,
        &[
            "merge",
            "--no-commit",
            "-X",
            "rename-threshold=100%",
            &remote_ref,
        ],
    )
    .expect("start the merge");
    let git_dir = f
        .git(&c.data_a, &["rev-parse", "--git-dir"])
        .expect("the data git dir");
    assert!(
        c.data_a.join(&git_dir).join("MERGE_HEAD").is_file(),
        "the merge is in progress before the sync"
    );

    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(
        summary["pushed"], true,
        "the resumed sync pushes: {summary:?}"
    );
    let parents = f
        .git(&c.data_a, &["rev-list", "--parents", "-n", "1", "HEAD"])
        .expect("A's HEAD and its parents");
    assert_eq!(
        parents.split_whitespace().count(),
        3,
        "the resumed sync completes the merge commit: {parents}"
    );
    let message = f
        .git(&c.data_a, &["log", "-1", "--format=%s"])
        .expect("the merge commit's message");
    assert!(
        message.starts_with(&format!("rbd: merge {ACTOR_A} ")),
        "the merge commit: {message:?}"
    );
    assert_eq!(
        f.git(
            &c.bare,
            &["rev-parse", &format!("refs/heads/{DEFAULT_BRANCH}")]
        )
        .expect("the remote tip"),
        head_of(&f, &c.data_a),
        "the resumed sync pushed the merge"
    );
    sync_ok(&f, &c.b, ACTOR_B);

    c.assert_converged(&f, "scenario 20");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, &a_issue)["title"],
            "A's own issue",
            "{name}: A's issue"
        );
        assert_eq!(
            show(&f, cwd, &b_issue)["title"],
            "B's own issue",
            "{name}: B's issue"
        );
    }
}

#[test]
fn one_sided_pull_rewrites_nothing() {
    let f = Fixture::new("scn-one-sided").expect("fixture");
    let c = two_clones(&f, "one-sided");
    let mut ids = Vec::new();
    for index in 0..3 {
        ids.push(create_issue(
            &f,
            &c.b,
            &format!("B's issue {index}"),
            ACTOR_B,
        ));
        sleep(STEP);
    }
    let pushed = sync_json_ok(&f, &c.b, ACTOR_B);
    assert_eq!(pushed["merged"], 0, "B only pushes: {pushed:?}");
    let remote_tip = f
        .git(
            &c.bare,
            &["rev-parse", &format!("refs/heads/{DEFAULT_BRANCH}")],
        )
        .expect("the remote tip");

    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(summary["added"], 3, "A pulls B's three notes: {summary:?}");
    assert_eq!(summary["changed"], 0, "no note is rewritten: {summary:?}");
    assert_eq!(summary["removed"], 0, "{summary:?}");
    assert_eq!(summary["merged"], 0, "{summary:?}");
    assert_eq!(summary["fixes"], 0, "validation fixes nothing: {summary:?}");
    assert_eq!(
        summary["pushed"], false,
        "a one-sided pull pushes nothing: {summary:?}"
    );

    assert_eq!(
        head_of(&f, &c.data_a),
        remote_tip,
        "the one-sided pull made no commit of its own"
    );
    assert_eq!(
        f.git(&c.data_a, &["status", "--porcelain"])
            .expect("git status"),
        "",
        "A's data work tree is clean"
    );
    c.assert_converged(&f, "scenario 21");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        for (index, id) in ids.iter().enumerate() {
            assert_eq!(
                show(&f, cwd, id)["title"],
                format!("B's issue {index}"),
                "{name}: B's issue {index}"
            );
        }
    }
    assert!(
        conflicts(&c.store_a).is_empty(),
        "a one-sided pull records nothing: {:?}",
        conflicts(&c.store_a)
    );
}

#[test]
fn a_one_sided_pull_canonicalises_a_non_canonical_note() {
    let f = Fixture::new("scn-non-canonical").expect("fixture");
    let c = two_clones(&f, "non-canonical");
    let id = create_issue(&f, &c.a, "Changed by hand", ACTOR_A);
    let other = create_issue(&f, &c.a, "Untouched", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    let rel = format!("Issue/{id}.md");
    let other_rel = format!("Issue/{other}.md");
    let canonical = std::fs::read(c.data_a.join(&rel)).expect("read the canonical note");
    let other_before = std::fs::read(c.data_a.join(&other_rel)).expect("read the untouched note");

    // A non-rbd client rewrites the note into a parseable but non-canonical
    // form (two frontmatter keys swapped) and pushes it. Only one side changed
    // the note, so git never calls the merge driver.
    let mut lines: Vec<String> = String::from_utf8(canonical.clone())
        .expect("the note is UTF-8")
        .lines()
        .map(str::to_string)
        .collect();
    let index = lines
        .iter()
        .position(|line| line.starts_with("created_at:"))
        .expect("the created_at frontmatter line");
    assert!(
        !lines[index + 1].starts_with("---") && lines[index + 1].contains(':'),
        "the line after created_at is another frontmatter key: {:?}",
        lines[index + 1]
    );
    lines.swap(index, index + 1);
    let non_canonical = format!("{}\n", lines.join("\n")).into_bytes();
    assert_ne!(
        non_canonical, canonical,
        "the edited note is no longer relate's canonical rendering"
    );
    let plain = plain_client(&f, &c.bare, "plain-non-canonical");
    plain_push_file(
        &f,
        &plain,
        &rel,
        &non_canonical,
        "reorder two frontmatter keys with a plain git client",
    );

    // A's one-sided pull: fast-forward, then validation and the explicit
    // checkpoint rewrite the note relate parsed into its canonical form.
    let summary = sync_json_ok(&f, &c.a, ACTOR_A);
    assert_eq!(
        summary["merged"], 0,
        "the driver never runs for a one-sided change: {summary:?}"
    );
    assert_eq!(summary["fixes"], 0, "validation fixes nothing: {summary:?}");
    assert_eq!(
        summary["added"], 0,
        "the pull adds no note of its own: {summary:?}"
    );
    assert_eq!(
        summary["removed"], 0,
        "the pull removes no note: {summary:?}"
    );
    assert_eq!(
        summary["changed"], 0,
        "the note ends as it began, in the canonical form: {summary:?}"
    );
    assert_eq!(
        summary["pushed"], true,
        "the canonical rewrite is pushed: {summary:?}"
    );

    let tree_a = read_tree(&c.data_a);
    assert_eq!(
        tree_a.get(&rel),
        Some(&canonical),
        "the one-sided change is canonicalised"
    );
    assert_eq!(
        tree_a.get(&other_rel),
        Some(&other_before),
        "no other note changes"
    );
    assert_eq!(
        f.git(&c.data_a, &["status", "--porcelain"])
            .expect("git status"),
        "",
        "the canonical rewrite is committed"
    );
    let message = f
        .git(&c.data_a, &["log", "-1", "--format=%s"])
        .expect("A's last commit");
    assert!(
        message.starts_with(&format!("rbd: {ACTOR_A} ")),
        "the canonical rewrite is a plain rbd commit: {message:?}"
    );
    assert_eq!(
        f.git(&c.data_a, &["rev-parse", "HEAD^"])
            .expect("the commit under A's HEAD"),
        f.git(&plain, &["rev-parse", "HEAD"])
            .expect("the plain client's HEAD"),
        "the canonical rewrite is committed on top of the pulled tip"
    );
    assert_eq!(
        show(&f, &c.a, &id)["title"],
        "Changed by hand",
        "the note still reads the same"
    );
    assert!(
        conflicts(&c.store_a).is_empty(),
        "canonicalising is no conflict: {:?}",
        conflicts(&c.store_a)
    );

    sync_ok(&f, &c.b, ACTOR_B);
    c.assert_converged(&f, "a one-sided non-canonical note");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, &id)["title"],
            "Changed by hand",
            "{name}: the canonicalised note"
        );
    }
}

#[test]
fn a_case_only_pair_survives_a_refused_open_with_its_record() {
    let f = Fixture::new("scn-case-pair-marker").expect("fixture");
    let c = two_clones(&f, "case-pair-marker");
    let broken = create_issue(&f, &c.a, "Hand-broken note", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A plain git client in A's clone commits a case-only pair: the lowercase
    // note from the work tree, the other through the index only.
    let lower_id = "rbd-abc";
    let lower_rel = format!("Issue/{lower_id}.md");
    let upper_rel = "Issue/RBD-ABC.md";
    let lower = issue_note(
        lower_id,
        "2026-12-23T09:00:00.000Z",
        "plain-git",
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
    std::fs::write(c.data_a.join(&lower_rel), &lower).expect("write the lowercase note");
    f.git(&c.data_a, &["add", &lower_rel])
        .expect("stage the lowercase note");
    let upper_file = f.path("RBD-ABC.md");
    std::fs::write(&upper_file, &upper).expect("write the upper note outside the work tree");
    let upper_sha = f
        .git(
            &c.data_a,
            &[
                "hash-object",
                "-w",
                upper_file.to_str().expect("the upper note path is UTF-8"),
            ],
        )
        .expect("hash the upper note");
    f.git(
        &c.data_a,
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
        &c.data_a,
        &["commit", "-q", "-m", "a case-only pair from a plain client"],
    )
    .expect("commit the pair");

    // A hand-broken note in the same tree makes the store refuse to open.
    let broken_rel = format!("Issue/{broken}.md");
    let clean = std::fs::read(c.data_a.join(&broken_rel)).expect("read the clean note");
    let marked = conflict_marked(&clean);
    let marker_line = first_marker_line(&marked);
    commit_note(
        &f,
        &c.data_a,
        &broken_rel,
        &marked,
        "a hand-broken note in A",
    );

    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(6);
    assert!(
        run.stderr.contains(&broken_rel),
        "the failure names the note {broken_rel}: {:?}",
        run.stderr
    );
    assert!(
        run.stderr.contains(&format!("line {marker_line}")),
        "the failure names the marker's line {marker_line}: {:?}",
        run.stderr
    );
    // The refusal came before the settle: the index still holds both paths, so
    // the next sync finds the collision and its record is not lost.
    let tracked = f.git(&c.data_a, &["ls-files"]).expect("A's tracked paths");
    assert!(
        tracked.lines().any(|path| path == lower_rel),
        "the lowercase path is still tracked: {tracked:?}"
    );
    assert!(
        tracked.lines().any(|path| path == upper_rel),
        "the refused run leaves the case-only pair alone: {tracked:?}"
    );

    // Fixing the note lets the next sync settle the pair and record it.
    std::fs::write(c.data_a.join(&broken_rel), &clean).expect("write the fixed note");
    sync_ok(&f, &c.a, ACTOR_A);
    let tracked = f.git(&c.data_a, &["ls-files"]).expect("A's tracked paths");
    assert!(
        tracked.lines().any(|path| path == lower_rel),
        "the lowercase note survives: {tracked:?}"
    );
    assert!(
        !tracked.lines().any(|path| path == upper_rel),
        "the uppercase path is dropped: {tracked:?}"
    );
    let records = conflicts(&c.store_a);
    let bad_id: Vec<&ConflictRecord> = records
        .iter()
        .filter(|record| record.kind == "bad_id")
        .collect();
    assert_eq!(
        bad_id.len(),
        1,
        "the dropped note's record survived the refused run: {records:?}"
    );
    assert_eq!(bad_id[0].id, upper_rel);
    assert_eq!(bad_id[0].detail["dropped"], upper_rel);
    sync_ok(&f, &c.b, ACTOR_B);
    c.assert_converged(&f, "a case-only pair with a refused open");
}

#[test]
fn unrelated_histories_exit_6() {
    let f = Fixture::new("scn-unrelated-histories").expect("fixture");
    let c = two_clones(&f, "unrelated-histories");

    // A plain git client replaces the remote branch with a root of its own.
    let plain = plain_client(&f, &c.bare, "plain-orphan");
    f.git(&plain, &["checkout", "-q", "--orphan", "rbd-stranger"])
        .expect("start an orphan branch");
    f.git(&plain, &["rm", "-q", "-rf", "."])
        .expect("clear the orphan branch");
    std::fs::write(plain.join("stranger.txt"), b"a store from another root\n")
        .expect("write the orphan's file");
    f.git(&plain, &["add", "stranger.txt"])
        .expect("stage the orphan's file");
    f.git(
        &plain,
        &["commit", "-q", "-m", "a store with its own root commit"],
    )
    .expect("commit the orphan branch");
    f.git(
        &plain,
        &[
            "push",
            "-q",
            "--force",
            "origin",
            &format!("rbd-stranger:{DEFAULT_BRANCH}"),
        ],
    )
    .expect("replace the remote branch");
    let remote_tip = format!("refs/heads/{DEFAULT_BRANCH}");
    let bare_before = f
        .git(&c.bare, &["rev-parse", remote_tip.as_str()])
        .expect("the remote tip");

    let head_before = head_of(&f, &c.data_a);
    let _local = create_issue(&f, &c.a, "An issue on the original root", ACTOR_A);
    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(6);
    assert!(
        run.stderr.contains("unrelated histories"),
        "the failure explains the unrelated history: {:?}",
        run.stderr
    );
    assert_ne!(
        head_of(&f, &c.data_a),
        head_before,
        "phase A committed A's own issue before the refusal"
    );
    let parents = f
        .git(&c.data_a, &["rev-list", "--parents", "-n", "1", "HEAD"])
        .expect("A's HEAD and its parents");
    assert_eq!(
        parents.split_whitespace().count(),
        2,
        "no merge commit was made: {parents}"
    );
    let git_dir = f
        .git(&c.data_a, &["rev-parse", "--git-dir"])
        .expect("the data git dir");
    assert!(
        !c.data_a.join(&git_dir).join("MERGE_HEAD").is_file(),
        "git refused before starting a merge"
    );
    assert_eq!(
        f.git(&c.bare, &["rev-parse", remote_tip.as_str()])
            .expect("the remote tip"),
        bare_before,
        "rbd never force-merges or force-pushes an unrelated history"
    );
    assert!(
        conflicts(&c.store_a).is_empty(),
        "an unrelated history records nothing"
    );
}

#[test]
fn sync_never_commits_the_wisp_directory() {
    let f = Fixture::new("scn-wisp-dir").expect("fixture");
    let c = two_clones(&f, "wisp-dir");
    let id = create_issue(&f, &c.a, "Durable issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A hand-written wisp note sits in the working tree's gitignored `Wisp/`
    // directory: there is no wisp command yet, so relate never wrote it.
    let wisp_rel = "Wisp/rbd-w1.md";
    let wisp = wisp_note(
        "rbd-w1",
        "2026-12-23T09:00:00.000Z",
        ACTOR_A,
        "Local wisp",
        "2026-12-23T09:00:00.000Z",
    );
    std::fs::create_dir_all(c.data_a.join("Wisp")).expect("create the Wisp directory");
    std::fs::write(c.data_a.join(wisp_rel), &wisp).expect("write the wisp note");
    assert!(
        c.data_a.join(wisp_rel).is_file(),
        "the wisp note is on disk before the sync"
    );

    // A durable change on A makes its next sync commit and push something.
    run_as(
        &f,
        &c.a,
        &["update", &id, "--title", "Changed by A"],
        ACTOR_A,
    )
    .ok();
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // The wisp stays local: it is in neither clone's committed tree nor the
    // remote branch, and the ignored note leaves the work tree clean.
    for (name, data) in [("A", &c.data_a), ("B", &c.data_b)] {
        let committed = f
            .git(data, &["ls-tree", "-r", "--name-only", "HEAD"])
            .expect("the committed tree");
        assert!(
            !committed.lines().any(|path| path.starts_with("Wisp/")),
            "{name}: HEAD holds no wisp: {committed:?}"
        );
        assert_eq!(
            f.git(data, &["status", "--porcelain"]).expect("git status"),
            "",
            "{name}: the ignored wisp leaves the data work tree clean"
        );
    }
    let remote_files = f
        .git(&c.bare, &["ls-tree", "-r", "--name-only", DEFAULT_BRANCH])
        .expect("the remote tree");
    assert!(
        !remote_files.lines().any(|path| path.starts_with("Wisp/")),
        "the remote branch holds no wisp: {remote_files:?}"
    );
    assert!(
        c.data_a.join(wisp_rel).is_file(),
        "the wisp note stays on A's disk"
    );
    c.assert_converged(&f, "the wisp directory never leaves the machine");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, &id)["title"],
            "Changed by A",
            "{name}: A's durable edit reached both clones"
        );
    }
}

#[test]
fn three_clones_converge_after_round_robin_sync() {
    let f = Fixture::new("scn-three-clones").expect("fixture");
    let t = three_clones(&f, "three-clones");

    // Round one: each clone creates a different issue and syncs in turn.
    let a_issue = create_issue(&f, &t.a, "Issue from A", ACTOR_A);
    sync_ok(&f, &t.a, ACTOR_A);
    let b_issue = create_issue(&f, &t.b, "Issue from B", ACTOR_B);
    sync_ok(&f, &t.b, ACTOR_B);
    let c_issue = create_issue(&f, &t.c, "Issue from C", ACTOR_C);
    sync_ok(&f, &t.c, ACTOR_C);

    // Round two: each clone edits its own issue and syncs in turn.
    run_as(
        &f,
        &t.a,
        &["update", &a_issue, "--title", "A's second title"],
        ACTOR_A,
    )
    .ok();
    sync_ok(&f, &t.a, ACTOR_A);
    run_as(
        &f,
        &t.b,
        &["update", &b_issue, "--title", "B's second title"],
        ACTOR_B,
    )
    .ok();
    sync_ok(&f, &t.b, ACTOR_B);
    run_as(
        &f,
        &t.c,
        &["update", &c_issue, "--title", "C's second title"],
        ACTOR_C,
    )
    .ok();
    sync_ok(&f, &t.c, ACTOR_C);

    // Drain: everyone reaches the final tip (A and B fast-forward; C is there).
    sync_ok(&f, &t.a, ACTOR_A);
    sync_ok(&f, &t.b, ACTOR_B);
    sync_ok(&f, &t.c, ACTOR_C);

    // Every pair converges: byte-identical data trees, clean work trees, no
    // conflict markers and `rbd list` agreement.
    assert_converged(&f, &t.a, &t.b, &t.data_a, &t.data_b, "three clones A/B");
    assert_converged(&f, &t.a, &t.c, &t.data_a, &t.data_c, "three clones A/C");
    assert_converged(&f, &t.b, &t.c, &t.data_b, &t.data_c, "three clones B/C");
    for (name, cwd) in [("A", &t.a), ("B", &t.b), ("C", &t.c)] {
        let list = list_all(&f, cwd);
        assert_eq!(
            list.as_array().expect("rows").len(),
            3,
            "{name}: all three issues are present: {list}"
        );
        for (id, title) in [
            (&a_issue, "A's second title"),
            (&b_issue, "B's second title"),
            (&c_issue, "C's second title"),
        ] {
            assert_eq!(
                show(&f, cwd, id)["title"],
                title,
                "{name}: {id} carries its clone's latest title"
            );
        }
    }
}

#[test]
fn a_remote_hook_directory_never_executes() {
    let f = Fixture::new("scn-remote-hook").expect("fixture");
    let c = two_clones(&f, "remote-hook");
    let plain = plain_client(&f, &c.bare, "plain-remote-hook");
    let hook_rel = ".rbd-no-hooks/pre-commit";
    let hook_path = plain.join(hook_rel);
    std::fs::create_dir_all(hook_path.parent().expect("the hook directory"))
        .expect("create the hook directory");
    std::fs::write(
        &hook_path,
        "#!/bin/sh\necho ran > rbd-hook-ran.txt\nexit 1\n",
    )
    .expect("write the hook");
    stage_executable(&f, &plain, hook_rel);
    f.git(
        &plain,
        &[
            "commit",
            "-q",
            "-m",
            "add a hook directory to the data branch",
        ],
    )
    .expect("commit the hook");
    f.git(&plain, &["push", "-q", "origin", DEFAULT_BRANCH])
        .expect("push the hook");

    // A's own issue makes its next sync a three-way merge and therefore a
    // merge commit; B fast-forwards to the same tip. A later local commit in A
    // would run a hook from the merged tree too.
    let _ = create_issue(&f, &c.a, "A's own issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    let _ = create_issue(&f, &c.a, "A's second issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    for (name, data) in [("A", &c.data_a), ("B", &c.data_b)] {
        assert!(
            !data.join("rbd-hook-ran.txt").exists(),
            "{name}: the remote hook directory must never execute"
        );
        assert!(
            data.join(hook_rel).is_file(),
            "{name}: the remote hook file is in the merged tree"
        );
    }
}

#[test]
fn a_remote_symlink_ontology_never_writes_through_the_link() {
    let f = Fixture::new("scn-symlink-ontology").expect("fixture");
    let c = two_clones(&f, "symlink-ontology");
    let victim = f.path("victim-ontology.yaml");
    let victim_bytes = b"# victim\nclobbered: never\r\n".to_vec();
    std::fs::write(&victim, &victim_bytes).expect("write the victim");

    let plain = plain_client(&f, &c.bare, "plain-symlink-ontology");
    plain_push_symlink(
        &f,
        &plain,
        ONTOLOGY_FILE,
        &victim,
        "make ontology.yaml a symbolic link",
    );

    // A local issue makes the sync merge the remote change in.
    let _ = create_issue(&f, &c.a, "A's own issue", ACTOR_A);
    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(6);
    assert!(
        run.stderr.contains(ONTOLOGY_FILE),
        "the refusal names {ONTOLOGY_FILE}: {:?}",
        run.stderr
    );
    assert_eq!(
        std::fs::read(&victim).expect("read the victim"),
        victim_bytes,
        "the symlink target outside the vault is untouched"
    );
}

#[test]
fn a_remote_symlink_note_never_reads_or_writes_through_the_link() {
    let f = Fixture::new("scn-symlink-note").expect("fixture");
    let c = two_clones(&f, "symlink-note");
    let id = create_issue(&f, &c.a, "Symlink target issue", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    let rel = format!("Issue/{id}.md");

    let victim = f.path("victim-note.md");
    let victim_bytes =
        b"---\r\ntype: Issue\r\nname: victim\r\nstatus: open\r\ntitle: Victim\r\n---\r\n\r\nCRLF body\r\n"
            .to_vec();
    assert!(
        victim_bytes.windows(2).any(|pair| pair == b"\r\n"),
        "the victim carries CRLF bytes"
    );
    std::fs::write(&victim, &victim_bytes).expect("write the victim");

    let plain = plain_client(&f, &c.bare, "plain-symlink-note");
    plain_push_symlink(&f, &plain, &rel, &victim, "make a note a symbolic link");

    // A's own issue makes the sync merge the remote change in.
    let _ = create_issue(&f, &c.a, "A's own issue", ACTOR_A);
    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(6);
    assert!(
        run.stderr.contains(&rel),
        "the refusal names the note {rel}: {:?}",
        run.stderr
    );
    assert_eq!(
        std::fs::read(&victim).expect("read the victim"),
        victim_bytes,
        "the CRLF symlink target outside the vault is untouched"
    );

    // The refused merge leaves the link in the index: a rerun refuses again,
    // naming the path, and never reads or writes through the link.
    let again = sync_fail(&f, &c.a, ACTOR_A);
    again.failed(6);
    assert!(
        again.stderr.contains(&rel),
        "the rerun names the note {rel}: {:?}",
        again.stderr
    );
    assert_eq!(
        std::fs::read(&victim).expect("read the victim"),
        victim_bytes,
        "the rerun leaves the symlink target outside the vault untouched"
    );
}

#[test]
fn an_unfinished_merge_refuses_writes_but_not_reads() {
    let f = Fixture::new("scn-unfinished-merge").expect("fixture");
    let c = two_clones(&f, "unfinished-merge");
    let id = create_issue(&f, &c.a, "Readable during a merge", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A merge in progress: a conflicting edit of a plain file (not a note)
    // leaves MERGE_HEAD in data/.git while the notes themselves still parse.
    let scratch = "scratch.txt";
    std::fs::write(c.data_a.join(scratch), "base\n").expect("write the base file");
    f.git(&c.data_a, &["add", scratch])
        .expect("stage the base file");
    f.git(&c.data_a, &["commit", "-q", "-m", "base file"])
        .expect("commit the base file");
    f.git(&c.data_a, &["checkout", "-q", "-b", "side"])
        .expect("branch side");
    std::fs::write(c.data_a.join(scratch), "side\n").expect("write the side file");
    f.git(&c.data_a, &["commit", "-q", "-am", "side edit"])
        .expect("commit the side edit");
    f.git(&c.data_a, &["checkout", "-q", DEFAULT_BRANCH])
        .expect("back to the data branch");
    std::fs::write(c.data_a.join(scratch), "main\n").expect("write the main file");
    f.git(&c.data_a, &["commit", "-q", "-am", "main edit"])
        .expect("commit the main edit");
    let merge = f.git(&c.data_a, &["merge", "--no-commit", "side"]);
    assert!(merge.is_err(), "the merge must conflict: {merge:?}");
    assert!(
        c.data_a.join(".git").join("MERGE_HEAD").is_file(),
        "the merge is left in progress"
    );

    // A write is refused with the documented message (exit 6).
    let refused = run_as(
        &f,
        &c.a,
        &["--json", "update", &id, "--priority", "0"],
        ACTOR_A,
    );
    refused.failed(6);
    let value = refused.json();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "validation");
    assert_eq!(
        value["error"]["message"],
        "a sync merge is unfinished; run `rbd sync` or `rbd doctor`"
    );

    // A read still works: reads are not guarded.
    assert_eq!(show(&f, &c.a, &id)["title"], "Readable during a merge");
    let listed = list_all(&f, &c.a);
    assert_eq!(listed.as_array().expect("rows").len(), 1);
}

#[test]
fn a_case_only_pair_keeps_its_record_when_relate_refuses_the_open() {
    let f = Fixture::new("scn-case-pair-bad-yaml").expect("fixture");
    let c = two_clones(&f, "case-pair-bad-yaml");
    let broken = create_issue(&f, &c.a, "Note relate cannot parse", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A plain git client in A's clone commits a case-only pair: the lowercase
    // note from the work tree, the other through the index only.
    let lower_id = "rbd-abc";
    let lower_rel = format!("Issue/{lower_id}.md");
    let upper_rel = "Issue/RBD-ABC.md";
    let lower = issue_note(
        lower_id,
        "2026-12-23T09:00:00.000Z",
        "plain-git",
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
    std::fs::write(c.data_a.join(&lower_rel), &lower).expect("write the lowercase note");
    f.git(&c.data_a, &["add", &lower_rel])
        .expect("stage the lowercase note");
    let upper_file = f.path("RBD-ABC.md");
    std::fs::write(&upper_file, &upper).expect("write the upper note outside the work tree");
    let upper_sha = f
        .git(
            &c.data_a,
            &[
                "hash-object",
                "-w",
                upper_file.to_str().expect("the upper note path is UTF-8"),
            ],
        )
        .expect("hash the upper note");
    f.git(
        &c.data_a,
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
        &c.data_a,
        &["commit", "-q", "-m", "a case-only pair from a plain client"],
    )
    .expect("commit the pair");

    // A note with invalid YAML frontmatter (no conflict markers) makes relate
    // refuse the open after the case settle has run.
    let broken_rel = format!("Issue/{broken}.md");
    let clean = std::fs::read(c.data_a.join(&broken_rel)).expect("read the clean note");
    let clean_text = String::from_utf8(clean.clone()).expect("the note is UTF-8");
    let invalid = clean_text.replace("title: Note relate cannot parse", "title: [unclosed");
    assert_ne!(invalid.as_bytes(), clean.as_slice());
    commit_note(
        &f,
        &c.data_a,
        &broken_rel,
        invalid.as_bytes(),
        "a note relate cannot parse in A",
    );

    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(1);
    assert!(
        run.stderr.contains(&broken_rel),
        "the failure names the note {broken_rel}: {:?}",
        run.stderr
    );

    // The settle ran before the failing open; its record is kept with an
    // empty `sync` (no commit was made, design section 3.1).
    let tracked = f.git(&c.data_a, &["ls-files"]).expect("A's tracked paths");
    assert!(
        tracked.lines().any(|path| path == lower_rel),
        "the lowercase note survives: {tracked:?}"
    );
    assert!(
        !tracked.lines().any(|path| path == upper_rel),
        "the uppercase path is dropped: {tracked:?}"
    );
    let records = conflicts(&c.store_a);
    let bad_id: Vec<&ConflictRecord> = records
        .iter()
        .filter(|record| record.kind == "bad_id")
        .collect();
    assert_eq!(
        bad_id.len(),
        1,
        "the dropped note's record survived the refused open: {records:?}"
    );
    assert_eq!(bad_id[0].id, upper_rel);
    assert_eq!(bad_id[0].detail["dropped"], upper_rel);
    assert_eq!(bad_id[0].sync, "", "no commit was made");

    // Fixing the note lets the next sync finish; the pair is already settled,
    // so no second record is appended.
    std::fs::write(c.data_a.join(&broken_rel), &clean).expect("write the fixed note");
    sync_ok(&f, &c.a, ACTOR_A);
    let records = conflicts(&c.store_a);
    assert_eq!(
        records
            .iter()
            .filter(|record| record.kind == "bad_id")
            .count(),
        1,
        "the next sync appends no second record: {records:?}"
    );
    sync_ok(&f, &c.b, ACTOR_B);
    c.assert_converged(&f, "a case-only pair with a refused open");
}

#[test]
fn an_un_staged_hand_edit_survives_a_modify_delete_resolution() {
    let f = Fixture::new("scn-modify-delete-hand-edit").expect("fixture");
    let c = two_clones(&f, "modify-delete-hand-edit");
    let modified = create_issue(&f, &c.a, "Modified in A", ACTOR_A);
    let marked = create_issue(&f, &c.a, "Marked by hand in A", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    let modified_rel = format!("Issue/{modified}.md");
    let marked_rel = format!("Issue/{marked}.md");

    // A edits the first issue and commits a body-marked second note; B deletes
    // the first note and edits the second, so the merge leaves the first
    // modify/delete and the second unmerged with markers in the work tree.
    run_as(
        &f,
        &c.a,
        &["update", &modified, "--title", "Title from A"],
        ACTOR_A,
    )
    .ok();
    let clean_marked = std::fs::read(c.data_a.join(&marked_rel)).expect("read the second note");
    let marked_bytes = body_marked(&clean_marked);
    commit_note(
        &f,
        &c.data_a,
        &marked_rel,
        &marked_bytes,
        "a body-marked note in A",
    );

    f.git(&c.data_b, &["rm", "-q", &modified_rel])
        .expect("delete the first note in B");
    run_as(
        &f,
        &c.b,
        &["update", &marked, "--notes", "notes from B"],
        ACTOR_B,
    )
    .ok();
    sync_ok(&f, &c.b, ACTOR_B);

    // The merge stops naming the marked note and leaves the modify/delete
    // unmerged for the next sync.
    let run = sync_fail(&f, &c.a, ACTOR_A);
    run.failed(6);
    assert!(
        run.stderr.contains(&marked_rel),
        "the failure names the note {marked_rel}: {:?}",
        run.stderr
    );
    let unmerged = f
        .git(&c.data_a, &["ls-files", "--unmerged"])
        .expect("unmerged paths");
    assert!(
        unmerged.contains(&modified_rel),
        "{modified_rel} is unmerged: {unmerged:?}"
    );

    // The person resolves both by hand: fixes the marked note and hand-edits
    // the modify/delete file in the work tree without staging it.
    let resolved_marked = std::fs::read(c.data_b.join(&marked_rel)).expect("read B's note");
    std::fs::write(c.data_a.join(&marked_rel), &resolved_marked).expect("write the fixed note");
    let kept =
        std::fs::read_to_string(c.data_a.join(&modified_rel)).expect("read the modified note");
    assert!(
        kept.contains("Title from A"),
        "git left A's modification in the tree: {kept}"
    );
    let hand_edit = kept.replace("Title from A", "Hand edit");
    std::fs::write(c.data_a.join(&modified_rel), &hand_edit).expect("write the hand edit");

    sync_ok(&f, &c.a, ACTOR_A);
    let records = conflicts(&c.store_a);
    let delete_modify: Vec<&ConflictRecord> = records
        .iter()
        .filter(|record| record.kind == "delete_modify")
        .collect();
    assert_eq!(delete_modify.len(), 1, "{records:?}");
    assert!(
        delete_modify[0]
            .kept
            .as_str()
            .is_some_and(|text| text.contains("Hand edit")),
        "the un-staged hand edit is kept, not the index stage: {:?}",
        delete_modify[0].kept
    );
    sync_ok(&f, &c.b, ACTOR_B);
    c.assert_converged(&f, "a hand-edited modify/delete");
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        assert_eq!(
            show(&f, cwd, &modified)["title"],
            "Hand edit",
            "{name}: the hand edit is kept"
        );
        assert_eq!(
            show(&f, cwd, &marked)["notes"],
            "notes from B",
            "{name}: the fixed note"
        );
    }
}
