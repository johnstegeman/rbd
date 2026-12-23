//! Step 6 budget: one ordinary `rbd sync` at 2,000 issues after a single
//! remote change. Ignored by default; run it with `mise run perf-sync`.

mod common;

use common::*;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rbd_core::with_store_write;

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
    /// A's data work tree (`<store>/data`), the repository git merges in.
    data_a: PathBuf,
}

/// Run `rbd sync` in `cwd` as `actor`, expecting exit 0.
fn sync_ok(f: &Fixture, cwd: &std::path::Path, actor: &str) -> Run {
    let run = run_as(f, cwd, &["sync"], actor);
    run.ok();
    run
}

/// Create two clones at `A` and `B` against one bare remote at
/// `remotes/perf-sync.git`: A runs `init --remote <bare>` and syncs
/// (publishing the orphan branch), B runs the same `init` and syncs
/// (fetching it).
fn two_clones(f: &Fixture) -> TwoClones {
    layout_a_at(f, "A").expect("layout A");
    layout_a_at(f, "B").expect("layout B");
    let bare = bare_remote(f, "remotes/perf-sync.git").expect("bare remote");
    let a = f.path("A/sub");
    let b = f.path("B/sub");
    let data_a = f.path("A/.rbd/data");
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

    TwoClones { a, b, data_a }
}

#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-sync`"]
fn perf_sync_2000() {
    let f = Fixture::new("perf-sync").expect("fixture");
    let c = two_clones(&f);
    let now = "2026-12-22T17:52:01.123Z";

    // Seed 2,000 issues and 2,500 edges in one transaction; closing the store
    // writes the 2,000 notes into A's data work tree.
    with_store_write(&c.data_a, |conn| seed_scale_graph(conn, now))
        .expect("seed 2,000 issues and 2,500 edges");

    // Publish the seeded store: A commits and pushes the branch, B fetches it.
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // Warm A's store and git state with an untimed no-op sync at the same tip.
    sync_ok(&f, &c.a, ACTOR_A);

    // B changes one issue and publishes the change.
    run_as(
        &f,
        &c.b,
        &["update", "rbd-0000", "--title", "Title from B"],
        ACTOR_B,
    )
    .ok();
    sync_ok(&f, &c.b, ACTOR_B);

    // Time one ordinary sync on A after that single remote change: fetch, merge
    // through the driver, validate, checkpoint and push.
    let started = Instant::now();
    let run = run_as(&f, &c.a, &["sync"], ACTOR_A);
    let elapsed = started.elapsed();
    run.ok();
    let sync_ms = elapsed.as_millis();
    eprintln!("sync_ms={sync_ms}");
    eprintln!("sync at 2,000 issues with one remote change took {elapsed:?}");

    assert_eq!(
        show(&f, &c.a, "rbd-0000")["title"],
        "Title from B",
        "A merged B's change"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "sync took {elapsed:?}, over the 10 s budget"
    );
}
