//! Step 6 budget: one ordinary `rbd sync` at 2,000 issues after a single
//! remote change. Ignored by default; run it with `mise run perf-sync`.

mod common;

use common::*;

use std::time::{Duration, Instant};

use rbd_core::with_store_write;

#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-sync`"]
fn perf_sync_2000() {
    let f = Fixture::new("perf-sync").expect("fixture");
    let c = two_clones(&f, "perf-sync");
    let now = "2020-01-01T00:00:00.000Z";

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
