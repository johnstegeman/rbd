//! `rbd sync --dry-run` (design section 9): a fetch-and-report path that
//! writes nothing in `data/` — no commit, no merge, no `conflicts.jsonl`.
//!
//! Every scenario uses a local bare remote inside the fixture; no network is
//! touched.

mod common;

use common::*;

use std::path::{Path, PathBuf};

const ACTOR_A: &str = "ada";
const ACTOR_B: &str = "grace";

/// Two clones of one store, both synced with one local bare remote.
struct Pair {
    /// A's working directory (`<repo>/sub`), where `rbd` runs.
    a: PathBuf,
    /// B's working directory (`<repo>/sub`), where `rbd` runs.
    b: PathBuf,
    /// B's store directory (`<repo>/.rbd`).
    store_b: PathBuf,
    /// B's data work tree (`<store>/data`).
    data_b: PathBuf,
}

/// Create two clones at `A-<tag>` and `B-<tag>` against one bare remote at
/// `remotes/<tag>.git`: A runs `init --remote <bare>` and syncs (publishing the
/// orphan branch), B runs the same `init` and syncs (fetching it).
fn two_clones(f: &Fixture, tag: &str) -> Pair {
    let a_rel = format!("A-{tag}");
    let b_rel = format!("B-{tag}");
    layout_a_at(f, &a_rel).expect("layout A");
    layout_a_at(f, &b_rel).expect("layout B");
    let bare = bare_remote(f, &format!("remotes/{tag}.git")).expect("bare remote");
    let a = f.path(&format!("{a_rel}/sub"));
    let b = f.path(&format!("{b_rel}/sub"));
    let store_b = f.path(&format!("{b_rel}/.rbd"));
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
    run_as(f, &a, &["sync"], ACTOR_A).ok();
    run_as(
        f,
        &b,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        ACTOR_B,
    )
    .ok();
    run_as(f, &b, &["sync"], ACTOR_B).ok();

    Pair {
        a,
        b,
        data_b: store_b.join("data"),
        store_b,
    }
}

/// The bytes of a clone's `conflicts.jsonl`.
fn conflicts_bytes(store: &Path) -> Vec<u8> {
    std::fs::read(store.join("conflicts.jsonl")).expect("read conflicts.jsonl")
}

#[test]
fn dry_run_writes_nothing_and_reports_would_merge() {
    let f = Fixture::new("dry-merge").expect("fixture");
    let p = two_clones(&f, "merge");
    let id = create_issue(&f, &p.a, "Shared issue", ACTOR_A);
    let only_a = create_issue(&f, &p.a, "Touched only on the remote", ACTOR_A);
    let only_b = create_issue(&f, &p.a, "Touched only locally", ACTOR_A);
    run_as(&f, &p.a, &["sync"], ACTOR_A).ok();
    run_as(&f, &p.b, &["sync"], ACTOR_B).ok();

    // A edits the shared issue and one issue only A touches, and publishes
    // both. B edits the shared issue and one issue only B touches, and commits
    // locally, so B is one commit ahead and one behind the remote tip and only
    // the shared note changed on both sides.
    run_as(&f, &p.a, &["update", &id, "--title", "from A"], ACTOR_A).ok();
    run_as(&f, &p.a, &["update", &only_a, "--title", "only A"], ACTOR_A).ok();
    run_as(&f, &p.a, &["sync"], ACTOR_A).ok();
    run_as(&f, &p.b, &["update", &id, "--title", "from B"], ACTOR_B).ok();
    run_as(&f, &p.b, &["update", &only_b, "--title", "only B"], ACTOR_B).ok();
    f.git(&p.data_b, &["add", "-A"]).expect("stage B's edit");
    f.git(&p.data_b, &["commit", "-q", "-m", "local edit"])
        .expect("commit B's edit");

    let head_before = f.git(&p.data_b, &["rev-parse", "HEAD"]).expect("HEAD");
    let status_before = f
        .git(&p.data_b, &["status", "--porcelain"])
        .expect("git status");
    let conflicts_before = conflicts_bytes(&p.store_b);
    let tree_before = read_tree(&p.data_b);

    let run = run_as(&f, &p.b, &["--json", "sync", "--dry-run"], ACTOR_B);
    run.ok();
    let value = run.json();
    assert_eq!(value["ok"], true, "a success envelope: {:?}", run.stdout);
    let data = &value["data"];
    assert_eq!(data["remote_branch"], true);
    assert_eq!(data["ahead"], 1);
    assert_eq!(data["behind"], 1);
    assert_eq!(data["would"], "merge");
    assert_eq!(data["uncommitted"], serde_json::json!([]));
    assert_eq!(
        data["both_sides_changed"],
        serde_json::json!([format!("Issue/{id}.md")]),
        "only the note both sides changed: one-sided changes (Issue/{only_a}.md and \
         Issue/{only_b}.md) are excluded"
    );

    // Nothing was written: HEAD, the work tree, conflicts.jsonl and the
    // vault's file tree are unchanged.
    assert_eq!(
        f.git(&p.data_b, &["rev-parse", "HEAD"]).expect("HEAD"),
        head_before,
        "the dry run must not commit"
    );
    assert_eq!(
        f.git(&p.data_b, &["status", "--porcelain"])
            .expect("git status"),
        status_before,
        "the dry run must not touch the work tree"
    );
    assert_eq!(
        conflicts_bytes(&p.store_b),
        conflicts_before,
        "the dry run must not append to conflicts.jsonl"
    );
    assert_eq!(
        read_tree(&p.data_b),
        tree_before,
        "the dry run must not write any file in data/"
    );

    // The text form is the same report in one line.
    let text = run_as(&f, &p.b, &["sync", "--dry-run"], ACTOR_B);
    text.ok();
    assert_eq!(
        text.stdout,
        "would: merge; ahead 1, behind 1, uncommitted 0, both sides changed 1\n"
    );
}

#[test]
fn dry_run_reports_push_on_a_store_never_pushed() {
    let f = Fixture::new("dry-push").expect("fixture");
    layout_a_at(&f, "A").expect("layout A");
    let bare = bare_remote(&f, "remotes/never.git").expect("bare remote");
    let bare_arg = bare.to_str().expect("the bare path is UTF-8");
    let a = f.path("A/sub");
    run_as(
        &f,
        &a,
        &["init", "--remote", bare_arg, "--prefix", "rbd"],
        ACTOR_A,
    )
    .ok();
    let data = f.path("A/.rbd/data");

    let head_before = f.git(&data, &["rev-parse", "HEAD"]).expect("HEAD");
    let commits = f
        .git(&data, &["rev-list", "--count", "HEAD"])
        .expect("commit count")
        .parse::<u32>()
        .expect("a commit count");

    let run = run_as(&f, &a, &["--json", "sync", "--dry-run"], ACTOR_A);
    run.ok();
    let value = run.json();
    assert_eq!(value["ok"], true);
    let d = &value["data"];
    assert_eq!(d["remote_branch"], false);
    assert_eq!(d["ahead"], commits, "every local commit is unpushed");
    assert_eq!(d["behind"], 0);
    assert_eq!(d["would"], "push");
    assert_eq!(d["uncommitted"], serde_json::json!([]));
    assert_eq!(d["both_sides_changed"], serde_json::json!([]));

    // The dry run published nothing: the remote still has no branch, and the
    // local HEAD is unchanged.
    assert!(
        f.git(&bare, &["rev-parse", "--verify", "rbd-data"])
            .is_err(),
        "the remote branch must still be absent"
    );
    assert_eq!(
        f.git(&data, &["rev-parse", "HEAD"]).expect("HEAD"),
        head_before
    );
}

#[test]
fn dry_run_reports_nothing_when_in_sync() {
    let f = Fixture::new("dry-nothing").expect("fixture");
    let p = two_clones(&f, "nothing");
    create_issue(&f, &p.a, "Shared issue", ACTOR_A);
    run_as(&f, &p.a, &["sync"], ACTOR_A).ok();
    run_as(&f, &p.b, &["sync"], ACTOR_B).ok();

    let run = run_as(&f, &p.b, &["--json", "sync", "--dry-run"], ACTOR_B);
    run.ok();
    let value = run.json();
    assert_eq!(value["ok"], true);
    let d = &value["data"];
    assert_eq!(d["remote_branch"], true);
    assert_eq!(d["ahead"], 0);
    assert_eq!(d["behind"], 0);
    assert_eq!(d["would"], "nothing");
    assert_eq!(d["uncommitted"], serde_json::json!([]));
    assert_eq!(d["both_sides_changed"], serde_json::json!([]));

    // A note changed in the work tree but not committed is listed under
    // `uncommitted`.
    let new_id = create_issue(&f, &p.a, "Not synced yet", ACTOR_A);
    let shown = run_as(&f, &p.a, &["--json", "sync", "--dry-run"], ACTOR_A);
    shown.ok();
    let d = &shown.json()["data"];
    assert_eq!(d["would"], "nothing");
    assert_eq!(d["ahead"], 0);
    assert_eq!(d["behind"], 0);
    assert_eq!(
        d["uncommitted"],
        serde_json::json!([format!("Issue/{new_id}.md")]),
        "the uncommitted note path"
    );
}

#[test]
fn dry_run_exits_7_when_the_remote_is_unreachable() {
    let f = Fixture::new("dry-unreachable").expect("fixture");
    layout_a_at(&f, "A").expect("layout A");
    let bare = bare_remote(&f, "remotes/gone.git").expect("bare remote");
    let bare_arg = bare.to_str().expect("the bare path is UTF-8");
    let a = f.path("A/sub");
    run_as(
        &f,
        &a,
        &["init", "--remote", bare_arg, "--prefix", "rbd"],
        ACTOR_A,
    )
    .ok();
    let data = f.path("A/.rbd/data");
    let head_before = f.git(&data, &["rev-parse", "HEAD"]).expect("HEAD");

    // The remote is gone: git can no longer reach it.
    std::fs::remove_dir_all(&bare).expect("remove the bare remote");

    let run = run_as(&f, &a, &["--json", "sync", "--dry-run"], ACTOR_A);
    run.failed(7);
    let value = run.json();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "remote_unavailable");
    assert_eq!(value["error"]["retryable"], true);
    assert_eq!(
        f.git(&data, &["rev-parse", "HEAD"]).expect("HEAD"),
        head_before,
        "the failed dry run must not commit"
    );
}

#[test]
fn dry_run_on_a_local_store_is_a_usage_error() {
    let f = Fixture::new("dry-local").expect("fixture");
    layout_a_at(&f, "A").expect("layout A");
    let a = f.path("A/sub");
    run_as(&f, &a, &["init", "--local"], ACTOR_A).ok();

    let run = run_as(&f, &a, &["sync", "--dry-run"], ACTOR_A);
    run.failed(2);
    assert!(
        run.stderr
            .contains("sync is unavailable (no remote configured)"),
        "stderr: {:?}",
        run.stderr
    );
}

#[test]
fn dry_run_reports_fast_forward_when_only_the_remote_moved() {
    let f = Fixture::new("dry-fast-forward").expect("fixture");
    let p = two_clones(&f, "fast-forward");
    let _id = create_issue(&f, &p.a, "Shared issue", ACTOR_A);
    run_as(&f, &p.a, &["sync"], ACTOR_A).ok();

    // B is one commit behind the remote and has nothing of its own.
    let run = run_as(&f, &p.b, &["--json", "sync", "--dry-run"], ACTOR_B);
    run.ok();
    let value = run.json();
    assert_eq!(value["ok"], true, "a success envelope: {:?}", run.stdout);
    let d = &value["data"];
    assert_eq!(d["remote_branch"], true);
    assert_eq!(d["ahead"], 0);
    assert_eq!(d["behind"], 1);
    assert_eq!(d["would"], "fast_forward");
    assert_eq!(d["uncommitted"], serde_json::json!([]));
    assert_eq!(d["both_sides_changed"], serde_json::json!([]));

    let text = run_as(&f, &p.b, &["sync", "--dry-run"], ACTOR_B);
    text.ok();
    assert_eq!(
        text.stdout,
        "would: fast_forward; ahead 0, behind 1, uncommitted 0, both sides changed 0\n"
    );
}
