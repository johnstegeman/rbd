//! Step 6 CLI integration tests for the two timing-sensitive properties of
//! `rbd sync` (`docs/design/sync.md` section 3, section 7 scenario 18, and the
//! step 6 design acceptances 6 and 7):
//!
//! - a sync blocked in fetch holds no lock, so another process can read and
//!   write the store, and the concurrent write is committed in phase C and
//!   survives the sync;
//! - a real push rejection is resolved by the one retry, and a second race
//!   exits 4.
//!
//! Ordering is deterministic: `rbd-git-service-helper` gates git's fetch
//! (`remote.origin.uploadpack`) and push (`remote.origin.receivepack`) on a
//! signal file, so no step waits on a sleep. Every wait is bounded, and a
//! timeout kills the child and fails with its captured output.

mod common;

use common::*;

use std::path::PathBuf;

/// The data work tree of the store created at `<rel>/sub`: `<rel>/.rbd/data`.
fn data_of(f: &Fixture, rel: &str) -> PathBuf {
    f.path(&format!("{rel}/.rbd/data"))
}

#[test]
fn a_sync_blocked_in_fetch_holds_no_lock() {
    let f = Fixture::new("sync-race-fetch").expect("fixture");
    layout_a_at(&f, "A").expect("layout A");
    let bare = bare_remote(&f, "remotes/data.git").expect("bare remote");
    let bare_arg = bare.display().to_string();
    let a = f.path("A/sub");

    run_as(
        &f,
        &a,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        "ada",
    )
    .ok();
    let id = create_issue(&f, &a, "Shared issue", "ada");
    // Publish the branch.
    run_as(&f, &a, &["sync"], "ada").ok();

    // The second sync is gated on every upload-pack call: its first remote call
    // (ls-remote in phase B) blocks in the helper until the signal file exists.
    // Phase B holds no lock.
    let signal = f.path("upload.signal");
    let ready = ready_of(&signal);
    let mut sync_env = service_env("uploadpack", &signal);
    sync_env.extend(env_pairs(&[
        ("RBD_ACTOR", "ada"),
        ("RBD_LOCK_WAIT_MS", "1000"),
    ]));
    let mut sync = Job::spawn(&f, &a, &["sync"], &sync_env);
    let ls_remote = sync.wait_for_gate(&ready, None, "the blocked ls-remote");

    // A read from another process returns at once: the store is not locked.
    let show = Job::run(
        &f,
        &a,
        &["show", &id],
        &env_pairs(&[("RBD_LOCK_WAIT_MS", "1000")]),
    );
    show.ok();
    // A write from another process also gets the lock.
    let update = Job::run(
        &f,
        &a,
        &["update", &id, "--priority", "0"],
        &env_pairs(&[("RBD_ACTOR", "bob"), ("RBD_LOCK_WAIT_MS", "1000")]),
    );
    update.ok();

    // Release the ls-remote gate; the fetch that follows is gated again, and
    // releasing it lets phase C commit the concurrent write before the merge
    // and phase D push it.
    touch(&signal);
    let _fetch = sync.wait_for_gate(&ready, Some(&ls_remote), "the blocked fetch");
    touch(&signal);
    let run = sync.finish();
    run.ok();

    // The concurrent write is in the pushed history.
    let note = f
        .git(&bare, &["show", &format!("rbd-data:Issue/{id}.md")])
        .expect("the issue note on the pushed branch");
    assert!(
        note.contains("priority: 0"),
        "the priority change from the other process must be pushed: {note}"
    );
}

#[test]
fn the_push_race_is_resolved_by_one_retry_and_a_second_race_exits_4() {
    let f = Fixture::new("sync-race-push").expect("fixture");
    layout_a_at(&f, "A").expect("layout A");
    layout_a_at(&f, "B").expect("layout B");
    let bare = bare_remote(&f, "remotes/data.git").expect("bare remote");
    let bare_arg = bare.display().to_string();
    let a = f.path("A/sub");
    let b = f.path("B/sub");

    run_as(
        &f,
        &a,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        "ada",
    )
    .ok();
    let id = create_issue(&f, &a, "Shared issue", "ada");
    run_as(&f, &a, &["sync"], "ada").ok();

    // A second clone joins from the remote branch.
    run_as(
        &f,
        &b,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        "bob",
    )
    .ok();
    run_as(&f, &b, &["sync"], "bob").ok();

    run_as(&f, &a, &["update", &id, "--title", "A title"], "ada").ok();
    let b_first = create_issue(&f, &b, "From B", "bob");
    run_as(&f, &b, &["sync"], "bob").ok();

    // Race one: A and B both change the store; B publishes first. A's sync
    // blocks in its phase D push while B pushes again, so A's first push is
    // rejected and the one retry fetches, merges and pushes. Each push is
    // gated: the first push and the retry's push each wait for their own
    // signal.
    let signal = f.path("push.signal");
    let ready = ready_of(&signal);
    let mut sync_env = service_env("receivepack", &signal);
    sync_env.extend(env_pairs(&[
        ("RBD_ACTOR", "ada"),
        ("RBD_LOCK_WAIT_MS", "30000"),
    ]));
    let mut sync = Job::spawn(&f, &a, &["sync"], &sync_env);
    let first_push = sync.wait_for_gate(&ready, None, "A's blocked push");

    // B moves the remote while A's push waits at the gate.
    let b_second = create_issue(&f, &b, "From B again", "bob");
    run_as(&f, &b, &["sync"], "bob").ok();

    touch(&signal);
    // The rejection sends A around the retry; its push is gated again.
    let retry_push = sync.wait_for_gate(&ready, Some(&first_push), "A's retry blocked push");
    assert_ne!(
        retry_push, first_push,
        "the retry push is a new gated invocation"
    );
    touch(&signal);
    let run = sync.finish();
    run.ok();

    // The retry merged B's second push into A's work and pushed it; one more
    // sync of B converges the two data trees.
    run_as(&f, &b, &["sync"], "bob").ok();
    let tree_a = read_tree(&data_of(&f, "A"));
    let tree_b = read_tree(&data_of(&f, "B"));
    assert_eq!(
        tree_a, tree_b,
        "the two clones must converge on a byte-identical data tree"
    );
    for (name, id) in [
        ("A's edit", id.as_str()),
        ("B's first issue", b_first.as_str()),
        ("B's second issue", b_second.as_str()),
    ] {
        let path = format!("Issue/{id}.md");
        assert!(
            tree_a.contains_key(&path),
            "{name} ({path}) must be in the converged tree"
        );
    }
    let shared = String::from_utf8(tree_a[&format!("Issue/{id}.md")].clone())
        .expect("the shared note is UTF-8");
    assert!(
        shared.contains("title: A title"),
        "A's title edit must survive the retry merge: {shared}"
    );

    // Race two: the remote moves twice — once while A's first push is blocked
    // and once while the retry push is blocked — so the retry is rejected too
    // and the sync exits 4. Each push waits for its own release.
    run_as(&f, &a, &["update", &id, "--priority", "1"], "ada").ok();
    let signal = f.path("retry.signal");
    let ready = ready_of(&signal);
    let mut sync_env = service_env("receivepack", &signal);
    sync_env.extend(env_pairs(&[
        ("RBD_ACTOR", "ada"),
        ("RBD_LOCK_WAIT_MS", "30000"),
    ]));
    let mut sync = Job::spawn(&f, &a, &["sync"], &sync_env);
    let first_push = sync.wait_for_gate(&ready, None, "A's first blocked push");

    // The remote moves once while the first push waits at the gate.
    create_issue(&f, &b, "B moves it once", "bob");
    run_as(&f, &b, &["sync"], "bob").ok();

    touch(&signal);
    // The rejection sends A around the retry; its push is gated again.
    let _retry_push = sync.wait_for_gate(&ready, Some(&first_push), "A's retry blocked push");

    // The remote moves a second time while the retry push waits at the gate.
    create_issue(&f, &b, "B moves it twice", "bob");
    run_as(&f, &b, &["sync"], "bob").ok();

    touch(&signal);
    let run = sync.finish();
    run.failed(4);
    assert!(
        run.stderr.contains("remote moved twice; run sync again"),
        "expected the remote-moved-twice conflict, got: {:?}",
        run.stderr
    );
}

#[test]
fn a_dry_run_blocked_in_fetch_holds_no_lock() {
    let f = Fixture::new("sync-race-dry-run").expect("fixture");
    layout_a_at(&f, "A").expect("layout A");
    let bare = bare_remote(&f, "remotes/data.git").expect("bare remote");
    let bare_arg = bare.display().to_string();
    let a = f.path("A/sub");

    run_as(
        &f,
        &a,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        "ada",
    )
    .ok();
    let id = create_issue(&f, &a, "Shared issue", "ada");
    // Publish the branch.
    run_as(&f, &a, &["sync"], "ada").ok();

    // A dry run is gated on every upload-pack call: its ls-remote and its
    // fetch each block in the helper until released. Both happen with no lock
    // held (design section 9), so a writer from another process gets the lock
    // and succeeds at each step.
    let signal = f.path("dry-run-upload.signal");
    let ready = ready_of(&signal);
    let mut dry_env = service_env("uploadpack", &signal);
    dry_env.extend(env_pairs(&[
        ("RBD_ACTOR", "ada"),
        ("RBD_LOCK_WAIT_MS", "1000"),
    ]));
    let mut dry = Job::spawn(&f, &a, &["--json", "sync", "--dry-run"], &dry_env);
    let ls_remote = dry.wait_for_gate(&ready, None, "the blocked ls-remote");

    let write_during_ls_remote = Job::run(
        &f,
        &a,
        &["update", &id, "--priority", "0"],
        &env_pairs(&[("RBD_ACTOR", "bob"), ("RBD_LOCK_WAIT_MS", "1000")]),
    );
    write_during_ls_remote.ok();

    touch(&signal);
    let _fetch = dry.wait_for_gate(&ready, Some(&ls_remote), "the blocked fetch");

    let write_during_fetch = Job::run(
        &f,
        &a,
        &["update", &id, "--priority", "1"],
        &env_pairs(&[("RBD_ACTOR", "bob"), ("RBD_LOCK_WAIT_MS", "1000")]),
    );
    write_during_fetch.ok();

    touch(&signal);
    let run = dry.finish();
    run.ok();
    let value = run.json();
    assert_eq!(value["ok"], true, "a dry-run report: {:?}", run.stdout);
    assert_eq!(value["data"]["remote_branch"], true);
    assert_eq!(value["data"]["ahead"], 0);
    assert_eq!(value["data"]["behind"], 0);
    assert_eq!(
        value["data"]["uncommitted"],
        serde_json::json!([format!("Issue/{id}.md")]),
        "the writes that ran while the dry run was blocked are listed"
    );
}
