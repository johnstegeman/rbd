//! Two-clone sync for a Gate note (step 7a task 7): a gate added on one clone
//! reaches the other through a plain fast-forward, and a gate resolved on both
//! clones at once merges through the driver's Gate status group
//! (`docs/design/sync.md` 2.1 rule 3): `state` and `checked_at` move together,
//! so both sides resolving the same pending gate to `passed` converge with the
//! later clock's `checked_at` and no conflict record.

mod common;

use common::*;

use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use rbd_core::read_conflicts;
use serde_json::Value;

/// The gate objects of `rbd --json gate list <extra...>`, in order.
fn gate_list(f: &Fixture, cwd: &Path, extra: &[&str]) -> Vec<Value> {
    let mut args = vec!["--json", "gate", "list"];
    args.extend_from_slice(extra);
    let run = run_as(f, cwd, &args, ACTOR_A);
    run.ok();
    run.json()["data"]
        .as_array()
        .unwrap_or_else(|| panic!("gate list data is not an array: {}", run.stdout))
        .clone()
}

/// The ids of `show --json`'s inbound `GATES` edges for one issue.
fn gate_edges(f: &Fixture, cwd: &Path, issue: &str) -> Vec<Value> {
    show(f, cwd, issue)["edges"]["GATES"]["in"]
        .as_array()
        .unwrap_or_else(|| panic!("GATES in is not an array for {issue}"))
        .clone()
}

#[test]
fn a_gate_added_on_one_clone_is_visible_and_resolvable_on_the_other() {
    let f = Fixture::new("sync-gates-resolve").expect("fixture");
    let c = two_clones(&f, "gates");
    let issue = create_issue(&f, &c.a, "Gated work", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A adds a gate on the issue and publishes it; B syncs it in.
    let run = run_as(
        &f,
        &c.a,
        &["--json", "gate", "add", &issue, "--reason", "check the API"],
        ACTOR_A,
    );
    run.ok();
    let gate = run.json()["data"].clone();
    let gate_id = gate["id"].as_str().expect("the gate id").to_string();
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // B's `gate list --json` shows the gate exactly as A added it, with the
    // Gate note on disk, and `show --json` lists it under `edges.in.GATES`.
    let listed = gate_list(&f, &c.b, &[]);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0], gate);
    assert!(
        c.data_b
            .join("Gate")
            .join(format!("{gate_id}.md"))
            .is_file(),
        "B has the Gate note at Gate/{gate_id}.md"
    );
    let edges = gate_edges(&f, &c.b, &issue);
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert_eq!(edges[0]["id"], gate_id.as_str());
    assert!(edges[0]["created_at"].is_null(), "{edges:?}");
    assert!(edges[0]["created_by"].is_null(), "{edges:?}");
    assert!(edges[0]["metadata"].is_null(), "{edges:?}");

    // B resolves the gate and both sync: A sees it passed with the same
    // `checked_at`, and the issue is ready again in both clones.
    sleep(Duration::from_millis(5));
    let run = run_as(&f, &c.b, &["--json", "gate", "resolve", &gate_id], ACTOR_B);
    run.ok();
    let resolved = run.json()["data"].clone();
    assert_eq!(resolved["state"], "passed");
    assert_eq!(resolved["changed"], true);
    let checked_at = resolved["checked_at"]
        .as_str()
        .expect("the resolve's checked_at")
        .to_string();

    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    c.assert_converged(&f, "gate added on A, resolved on B");

    let passed = gate_list(&f, &c.a, &["--all"]);
    assert_eq!(passed.len(), 1, "{passed:?}");
    assert_eq!(passed[0]["id"], gate_id.as_str());
    assert_eq!(passed[0]["state"], "passed");
    assert_eq!(passed[0]["checked_at"], checked_at.as_str());
    assert_eq!(passed[0]["reason"], "check the API");
    assert_eq!(passed[0]["created_by"], ACTOR_A);
    assert!(
        gate_list(&f, &c.a, &[]).is_empty(),
        "a passed gate is not in the default list"
    );

    for (name, cwd, actor) in [("A", &c.a, ACTOR_A), ("B", &c.b, ACTOR_B)] {
        let ready = run_as(&f, cwd, &["--json", "ready"], actor);
        ready.ok();
        assert!(
            ready.json()["data"]
                .as_array()
                .expect("ready data is an array")
                .iter()
                .any(|entry| entry["id"] == issue.as_str()),
            "{name}: the resolved issue is ready again"
        );
        assert_eq!(gate_edges(&f, cwd, &issue)[0]["id"], gate_id.as_str());
    }

    for (name, store) in [("A", &c.store_a), ("B", &c.store_b)] {
        let records = read_conflicts(store).expect("the conflict records");
        assert!(
            records.is_empty(),
            "{name}: adding and resolving a gate on one side records no conflict: {records:?}"
        );
    }
}

#[test]
fn both_clones_resolving_the_same_gate_converge_without_a_conflict_record() {
    let f = Fixture::new("sync-gates-race").expect("fixture");
    let c = two_clones(&f, "gates");
    let issue = create_issue(&f, &c.a, "Gate race", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A adds the pending gate and both clones have it before either resolves.
    let run = run_as(&f, &c.a, &["--json", "gate", "add", &issue], ACTOR_A);
    run.ok();
    let gate_id = run.json()["data"]["id"]
        .as_str()
        .expect("the gate id")
        .to_string();
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // Both clones resolve the same pending gate, A first and B five
    // milliseconds later: two different `checked_at` clocks, both `passed`.
    let run = run_as(&f, &c.a, &["--json", "gate", "resolve", &gate_id], ACTOR_A);
    run.ok();
    let clock_a = run.json()["data"]["checked_at"]
        .as_str()
        .expect("A's checked_at")
        .to_string();
    sleep(Duration::from_millis(5));
    let run = run_as(&f, &c.b, &["--json", "gate", "resolve", &gate_id], ACTOR_B);
    run.ok();
    let clock_b = run.json()["data"]["checked_at"]
        .as_str()
        .expect("B's checked_at")
        .to_string();
    assert!(
        clock_b > clock_a,
        "B resolved the later of the two: A {clock_a}, B {clock_b}"
    );

    // A publishes first, B merges A's resolve through the driver and
    // publishes the merge, then A catches up.
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    c.assert_converged(&f, "the same gate resolved on both clones");

    // The Gate status group comes whole from the side with the later note
    // clock: `state` passed with that side's `checked_at` in both clones.
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let gates = gate_list(&f, cwd, &["--all"]);
        assert_eq!(gates.len(), 1, "{name}: {gates:?}");
        assert_eq!(gates[0]["id"], gate_id.as_str(), "{name}: {gates:?}");
        assert_eq!(gates[0]["state"], "passed", "{name}: {gates:?}");
        assert_eq!(
            gates[0]["checked_at"],
            clock_b.as_str(),
            "{name}: the later clock's checked_at wins with the state"
        );
        assert_eq!(gates[0]["created_by"], ACTOR_A, "{name}: {gates:?}");
    }

    // Both sides agreed the gate passed, so the merge records no conflict:
    // the status group's deciding key (`state`) is equal on both sides.
    for (name, store) in [("A", &c.store_a), ("B", &c.store_b)] {
        let records = read_conflicts(store).expect("the conflict records");
        assert!(
            records.is_empty(),
            "{name}: resolving the same gate on both sides records no conflict: {records:?}"
        );
    }
}
