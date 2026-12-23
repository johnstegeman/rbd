//! `rbd sync` CLI scenarios: the subcommand over `sync_store`, the usage error
//! of a local-only store and the text summary line.
//!
//! The remote is a local bare repository inside the fixture; no network is
//! touched.

mod common;

use common::*;

#[test]
fn sync_on_a_local_store_is_a_usage_error() {
    let f = Fixture::new("sync-local").expect("fixture");
    layout_a(&f).expect("layout");
    run_in(&f, "A/sub", &["init", "--local"]).ok();

    let run = run_in(&f, "A/sub", &["sync"]);
    run.failed(2);
    assert_eq!(
        run.error_message(),
        "sync is unavailable (no remote configured)"
    );

    let json = run_in(&f, "A/sub", &["--json", "sync"]);
    json.failed(2);
    let value = json.json();
    assert_eq!(value["ok"], false, "a failure envelope: {:?}", json.stdout);
    assert_eq!(value["error"]["code"], "usage");
    assert_eq!(
        value["error"]["message"],
        "sync is unavailable (no remote configured)"
    );

    // Nothing was committed: the data repository still holds only the root.
    let data = f.path("A/.rbd/data");
    assert_eq!(
        f.git(&data, &["rev-list", "--count", "HEAD"])
            .expect("commit count"),
        "1",
        "a usage error must not commit"
    );
}

#[test]
fn a_single_clone_sync_pushes_the_branch_and_prints_the_summary() {
    let f = Fixture::new("sync-single").expect("fixture");
    layout_a(&f).expect("layout");
    let bare = bare_remote(&f, "remotes/data.git").expect("bare remote");
    let bare_arg = bare.display().to_string();
    let a = f.path("A/sub");
    run_in(
        &f,
        "A/sub",
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
    )
    .ok();

    let created = run_as(&f, &a, &["create", "First issue"], "ada");
    created.ok();

    let run = run_as(&f, &a, &["sync"], "ada");
    run.ok();

    let data = f.path("A/.rbd/data");
    // The notes the create wrote are what the first sync commits and pushes;
    // the count comes from the commit itself, not from a hard-coded number.
    let added = f
        .git(&data, &["show", "--name-only", "--format=", "HEAD"])
        .expect("HEAD's files")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    assert!(added > 0, "the create wrote at least one note");
    assert_eq!(
        run.stdout,
        format!("sync: added {added} changed 0 removed 0 merged 0 fixes 0; pushed\n"),
        "the text summary line"
    );
    assert!(
        run.stderr.trim().is_empty(),
        "no warnings expected: {:?}",
        run.stderr
    );

    // The push created the remote branch at the local HEAD.
    let remote_head = f
        .git(&bare, &["rev-parse", "rbd-data"])
        .expect("the remote branch exists");
    assert_eq!(
        remote_head,
        f.git(&data, &["rev-parse", "HEAD"]).expect("local HEAD"),
        "the remote branch equals the local HEAD"
    );

    // A second sync has nothing to do and says `not pushed`.
    let again = run_as(&f, &a, &["sync"], "ada");
    again.ok();
    assert_eq!(
        again.stdout,
        "sync: added 0 changed 0 removed 0 merged 0 fixes 0; not pushed\n"
    );

    // `--json` carries the same counts as the envelope's data, on a run that
    // does nothing ...
    let json = run_as(&f, &a, &["--json", "sync"], "ada");
    json.ok();
    let value = json.json();
    assert_eq!(value["ok"], true);
    let data_value = &value["data"];
    assert_eq!(data_value["added"], 0);
    assert_eq!(data_value["changed"], 0);
    assert_eq!(data_value["removed"], 0);
    assert_eq!(data_value["merged"], 0);
    assert_eq!(data_value["fixes"], 0);
    assert_eq!(data_value["pushed"], false);

    // ... and on a run that pushes: a new issue gives a nonzero `added` and
    // `pushed: true`.
    run_as(&f, &a, &["create", "Second issue"], "ada").ok();
    let pushed = run_as(&f, &a, &["--json", "sync"], "ada");
    pushed.ok();
    let value = pushed.json();
    assert_eq!(value["ok"], true);
    let data_value = &value["data"];
    let added = f
        .git(&data, &["show", "--name-only", "--format=", "HEAD"])
        .expect("HEAD's files")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    assert!(added > 0, "the create wrote at least one note");
    assert_eq!(data_value["added"], added);
    assert_eq!(data_value["changed"], 0);
    assert_eq!(data_value["removed"], 0);
    assert_eq!(data_value["merged"], 0);
    assert_eq!(data_value["fixes"], 0);
    assert_eq!(data_value["pushed"], true);
}
