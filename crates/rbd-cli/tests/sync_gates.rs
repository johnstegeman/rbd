//! Two-clone sync for a Gate note (step 7a task 7): a gate added on one clone
//! reaches the other through a plain fast-forward, and a gate resolved on both
//! clones at once merges through the driver's Gate status group
//! (`docs/design/sync.md` 2.1 rule 3): `state` and `checked_at` move together,
//! so both sides resolving the same pending gate to `passed` converge with the
//! later clock's `checked_at` and no conflict record. A gate's `type`,
//! `timeout` and `await_id` (ADR 0020) are plain scalars beside that status
//! group, so two clones changing them on the same gate merge by the later note
//! clock, one `field` record each, and both converge with validation clean.

mod common;

use common::*;

use std::collections::BTreeMap;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use rbd_core::{read_conflicts, read_note, render_note, Note, Prop};
use serde_json::Value;

/// The note path of a Gate.
fn gate_rel(id: &str) -> String {
    format!("Gate/{id}.md")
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

    // B publishes first; A merges B's later clock through the driver as the
    // `theirs` side and publishes the merge, then B catches up.
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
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

#[test]
fn typed_gates_sync_and_merge_across_clones() {
    let f = Fixture::new("sync-gates-typed").expect("fixture");
    let c = two_clones(&f, "gates-typed");
    let issue = create_issue(&f, &c.a, "Typed gate work", ACTOR_A);
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);

    // A adds a timer gate carrying a timeout; B adds a gh:pr gate carrying an
    // await_id on the same issue, so each clone's next sync takes in the gate
    // the other added.
    let run = run_as(
        &f,
        &c.a,
        &[
            "--json",
            "gate",
            "add",
            &issue,
            "--type",
            "timer",
            "--timeout",
            "30m",
        ],
        ACTOR_A,
    );
    run.ok();
    let timer = run.json()["data"].clone();
    let timer_id = timer["id"].as_str().expect("the timer gate id").to_string();
    assert_eq!(timer["issue"], issue.as_str());
    assert_eq!(timer["type"], "timer");
    assert_eq!(timer["timeout"], "30m");
    assert_eq!(timer["await_id"], Value::Null);

    let run = run_as(
        &f,
        &c.b,
        &[
            "--json",
            "gate",
            "add",
            &issue,
            "--type",
            "gh:pr",
            "--await-id",
            "42",
        ],
        ACTOR_B,
    );
    run.ok();
    let pr = run.json()["data"].clone();
    let pr_id = pr["id"].as_str().expect("the gh:pr gate id").to_string();
    assert_eq!(pr["issue"], issue.as_str());
    assert_eq!(pr["type"], "gh:pr");
    assert_eq!(pr["await_id"], "42");
    assert_eq!(pr["timeout"], Value::Null);
    assert_ne!(timer_id, pr_id, "two gates on one issue have two ids");

    // A publishes first, B merges A's gate in and publishes, A catches up.
    sync_ok(&f, &c.a, ACTOR_A);
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);

    // A's `gate list --json` shows both typed gates with their fields.
    let listed = gate_list(&f, &c.a, &[]);
    assert_eq!(listed.len(), 2, "{listed:?}");
    let timer_listed = listed
        .iter()
        .find(|gate| gate["id"] == timer_id.as_str())
        .unwrap_or_else(|| panic!("the timer gate in A's list: {listed:?}"));
    assert_eq!(timer_listed, &timer);
    let pr_listed = listed
        .iter()
        .find(|gate| gate["id"] == pr_id.as_str())
        .unwrap_or_else(|| panic!("the gh:pr gate in A's list: {listed:?}"));
    assert_eq!(pr_listed, &pr);

    // Both clones now change the same timer gate: A to a gh:pr gate with a
    // 15m timeout and await_id "10" on the later note clock, B to a gh:run
    // gate with a 45m timeout and await_id "7" on the earlier one. `type`,
    // `timeout` and `await_id` are plain scalars (sync.md rules 5 and 7), not
    // a group: the later clock wins each field and each difference is one
    // `field` record.
    let clock_b = "2026-12-30T00:00:00.001Z";
    let clock_a = "2026-12-30T00:00:00.002Z";
    let rel = gate_rel(&timer_id);
    rewrite_note(&f, &c.data_b, &rel, "B changes the gate", |props| {
        props.insert("type".to_string(), Prop::Text("gh:run".to_string()));
        props.insert("timeout".to_string(), Prop::Text("45m".to_string()));
        props.insert("await_id".to_string(), Prop::Text("7".to_string()));
        props.insert("updated_at".to_string(), Prop::Text(clock_b.to_string()));
    });
    rewrite_note(&f, &c.data_a, &rel, "A changes the gate", |props| {
        props.insert("type".to_string(), Prop::Text("gh:pr".to_string()));
        props.insert("timeout".to_string(), Prop::Text("15m".to_string()));
        props.insert("await_id".to_string(), Prop::Text("10".to_string()));
        props.insert("updated_at".to_string(), Prop::Text(clock_a.to_string()));
    });

    // B publishes its note first; A merges it through the driver, validation
    // fixes nothing, and B catches up.
    let b_sync = run_as(&f, &c.b, &["--json", "sync"], ACTOR_B);
    b_sync.ok();
    assert_eq!(b_sync.json()["data"]["fixes"], 0, "{}", b_sync.stdout);
    let a_sync = run_as(&f, &c.a, &["--json", "sync"], ACTOR_A);
    a_sync.ok();
    let a_summary = a_sync.json()["data"].clone();
    assert_eq!(
        a_summary["fixes"], 0,
        "validation fixes nothing: {a_summary}"
    );
    assert_eq!(
        a_summary["merged"], 3,
        "one field conflict per changed scalar: {a_summary}"
    );
    sync_ok(&f, &c.b, ACTOR_B);
    sync_ok(&f, &c.a, ACTOR_A);
    c.assert_converged(&f, "typed gates across two clones");

    // Both clones agree on the merged gate: the later clock's value in each of
    // the three plain scalars, `state` untouched, and the gh:pr gate still
    // beside it. The merged note holds a combination `gate add` would have
    // refused (a gh:pr gate with a timeout); it still reads, holds and
    // resolves, and validation accepted it.
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let gates = gate_list(&f, cwd, &[]);
        assert_eq!(gates.len(), 2, "{name}: {gates:?}");
        let merged_gate = gates
            .iter()
            .find(|gate| gate["id"] == timer_id.as_str())
            .unwrap_or_else(|| panic!("{name}: the merged gate: {gates:?}"));
        assert_eq!(merged_gate["type"], "gh:pr", "{name}: {merged_gate}");
        assert_eq!(merged_gate["state"], "pending", "{name}: {merged_gate}");
        assert_eq!(
            merged_gate["timeout"], "15m",
            "{name}: the later clock's timeout wins"
        );
        assert_eq!(
            merged_gate["await_id"], "10",
            "{name}: the later clock's await_id wins"
        );
        assert_eq!(
            merged_gate["checked_at"],
            Value::Null,
            "{name}: {merged_gate}"
        );
        let pr_gate = gates
            .iter()
            .find(|gate| gate["id"] == pr_id.as_str())
            .unwrap_or_else(|| panic!("{name}: the gh:pr gate: {gates:?}"));
        assert_eq!(pr_gate["type"], "gh:pr", "{name}: {pr_gate}");
        assert_eq!(pr_gate["await_id"], "42", "{name}: {pr_gate}");
        assert_eq!(pr_gate["timeout"], Value::Null, "{name}: {pr_gate}");
    }

    // Only the side that merged records the three field conflicts; B
    // fast-forwarded.
    let records = read_conflicts(&c.store_a).expect("the conflict records");
    let mut fields: Vec<(String, Value, Value)> = records
        .iter()
        .map(|record| {
            assert_eq!(record.kind, "field", "{record:?}");
            assert_eq!(record.id, timer_id, "{record:?}");
            assert_eq!(record.detail["clocks"]["ours"], clock_a, "{record:?}");
            assert_eq!(record.detail["clocks"]["theirs"], clock_b, "{record:?}");
            assert_eq!(record.actor, ACTOR_A, "{record:?}");
            assert_eq!(record.sync, "", "a driver record carries no sync sha");
            (
                record.field.clone().unwrap_or_default(),
                record.kept.clone(),
                record.lost.clone(),
            )
        })
        .collect();
    fields.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(
        fields,
        vec![
            (
                "await_id".to_string(),
                serde_json::json!("10"),
                serde_json::json!("7")
            ),
            (
                "timeout".to_string(),
                serde_json::json!("15m"),
                serde_json::json!("45m")
            ),
            (
                "type".to_string(),
                serde_json::json!("gh:pr"),
                serde_json::json!("gh:run")
            ),
        ],
        "{records:?}"
    );
    let b_records = read_conflicts(&c.store_b).expect("the conflict records");
    assert!(
        b_records.is_empty(),
        "B fast-forwards: no records of its own: {b_records:?}"
    );
}
