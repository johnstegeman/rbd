//! `mol current` (spec: molecules-and-formulas, "Reads → `mol current`"): bd's
//! nested `MoleculeProgress` frame, its step statuses and its `current_step` /
//! `next_step` choice.

mod common;

use std::path::Path;

use common::{fresh, store_dir, write_formula, ACTOR, AT};
use rbd_core::{
    claim_issue, close_issue, create_issue, dep_add, mol_current, mol_pour, update_issue,
    with_store_read, with_store_write, Error, IssueUpdate, NewIssue, PourOutcome, PourRequest,
};

const LATER: &str = "2026-12-30T10:00:00.000Z";

/// Two steps, `one` then `two` (needing `one`): the snapshot fixture.
fn two_step_formula() -> &'static str {
    r#"
formula = "snap"

[[steps]]
id = "one"
title = "One"

[[steps]]
id = "two"
title = "Two"
needs = ["one"]
"#
}

/// Three steps: `alpha`, `beta` (needs `alpha`, gated) and `gamma` (needs
/// `beta`).
fn gated_formula() -> &'static str {
    r#"
formula = "demo"

[[steps]]
id = "alpha"
title = "Alpha"

[[steps]]
id = "beta"
title = "Beta"
needs = ["alpha"]

[steps.gate]
type = "human"

[[steps]]
id = "gamma"
title = "Gamma"
needs = ["beta"]
"#
}

/// Three steps: `a` (no needs), `b` (gated, no needs) and `c` (needs `a`).
fn gate_beside_chain_formula() -> &'static str {
    r#"
formula = "next"

[[steps]]
id = "a"
title = "A"

[[steps]]
id = "b"
title = "B"

[steps.gate]
type = "human"

[[steps]]
id = "c"
title = "C"
needs = ["a"]
"#
}

/// Three steps where the second can be claimed while the first is ready:
/// `first` needs nothing, `second` needs nothing and `third` needs `second`.
fn parallel_formula() -> &'static str {
    r#"
formula = "par"

[[steps]]
id = "first"
title = "First"

[[steps]]
id = "second"
title = "Second"

[[steps]]
id = "third"
title = "Third"
needs = ["second"]
"#
}

fn pour(data: &Path, name: &str, formula: &str) -> PourOutcome {
    let path = write_formula(data, name, formula);
    let req = PourRequest {
        name: name.to_string(),
        file: Some(path),
        ..PourRequest::default()
    };
    with_store_write(data, |conn| {
        mol_pour(conn, store_dir(data), &req, "rbd", ACTOR, AT)
    })
    .expect("pour the formula")
}

fn step_id(outcome: &PourOutcome, key: &str) -> String {
    outcome
        .steps
        .iter()
        .find(|step| step.key == key)
        .and_then(|step| step.id.clone())
        .expect("the step has an id")
}

fn claim(data: &Path, id: &str) {
    with_store_write(data, |conn| claim_issue(conn, id, ACTOR, LATER)).expect("claim the step");
}

fn close(data: &Path, id: &str) {
    with_store_write(data, |conn| close_issue(conn, id, None, false, LATER)).expect("close");
}

#[test]
fn frame_snapshot() {
    let data = fresh("mol-current-snapshot");
    let outcome = pour(&data, "snap", two_step_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    assert_eq!(frames.len(), 1, "one frame per call");
    let frame = &frames[0];

    let one = serde_json::json!({
        "id": format!("{root}.1"),
        "title": "One",
        "status": "open",
        "priority": 2,
        "type": "task",
        "assignee": null,
        "parent": root,
        "blocked_by": [],
        "labels": ["step:one"],
        "updated_at": AT,
        "created_at": AT,
    });
    let two = serde_json::json!({
        "id": format!("{root}.2"),
        "title": "Two",
        "status": "open",
        "priority": 2,
        "type": "task",
        "assignee": null,
        "parent": root,
        "blocked_by": [format!("{root}.1")],
        "labels": ["step:two"],
        "updated_at": AT,
        "created_at": AT,
    });
    let expected = serde_json::json!([{
        "molecule_id": root,
        "molecule_title": "snap",
        "current_step": one,
        "next_step": two,
        "steps": [
            {"issue": one, "status": "ready", "is_current": false, "gate": null},
            {"issue": two, "status": "blocked", "is_current": false, "gate": null},
        ],
        "completed": 0,
        "total": 2,
    }]);
    assert_eq!(serde_json::to_value(&frames).expect("json"), expected);

    // The serialized key order is pinned too: the frame keys, the digest keys
    // in ADR 0015 order plus `created_at`, then the step entry's own keys.
    let issue_one = format!(
        "{{\"id\":\"{root}.1\",\"title\":\"One\",\"status\":\"open\",\"priority\":2,\
         \"type\":\"task\",\"assignee\":null,\"parent\":\"{root}\",\"blocked_by\":[],\
         \"labels\":[\"step:one\"],\"updated_at\":\"{AT}\",\"created_at\":\"{AT}\"}}"
    );
    let issue_two = format!(
        "{{\"id\":\"{root}.2\",\"title\":\"Two\",\"status\":\"open\",\"priority\":2,\
         \"type\":\"task\",\"assignee\":null,\"parent\":\"{root}\",\"blocked_by\":[\"{root}.1\"],\
         \"labels\":[\"step:two\"],\"updated_at\":\"{AT}\",\"created_at\":\"{AT}\"}}"
    );
    let expected_text = format!(
        "[{{\"molecule_id\":\"{root}\",\"molecule_title\":\"snap\",\
         \"current_step\":{issue_one},\"next_step\":{issue_two},\
         \"steps\":[{{\"issue\":{issue_one},\"status\":\"ready\",\"is_current\":false,\"gate\":null}},\
         {{\"issue\":{issue_two},\"status\":\"blocked\",\"is_current\":false,\"gate\":null}}],\
         \"completed\":0,\"total\":2}}]"
    );
    assert_eq!(serde_json::to_string(&frames).expect("json"), expected_text);
    assert!(!expected_text.contains("issue_type"), "no alias key");
    assert_eq!(frame.total, 2);
    assert_eq!(frame.completed, 0);
}

#[test]
fn current_follows_the_in_progress_step() {
    let data = fresh("mol-current-in-progress");
    let outcome = pour(&data, "snap", two_step_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let one = step_id(&outcome, "one");
    let two = step_id(&outcome, "two");

    claim(&data, &one);
    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert!(frame.steps[0].is_current, "the claimed step is current");
    assert!(!frame.steps[1].is_current);
    assert_eq!(frame.steps[0].status, "current");
    assert_eq!(
        frame
            .current_step
            .as_ref()
            .map(|row| row.digest.id.as_str()),
        Some(one.as_str())
    );
    assert_eq!(
        frame.next_step.as_ref().map(|row| row.digest.id.as_str()),
        Some(two.as_str()),
        "two becomes ready when one closes"
    );

    close(&data, &one);
    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert_eq!(frame.steps[0].status, "done");
    assert!(!frame.steps[0].is_current, "a closed step is not current");
    assert_eq!(frame.steps[1].status, "ready");
    assert_eq!(
        frame
            .current_step
            .as_ref()
            .map(|row| row.digest.id.as_str()),
        Some(two.as_str())
    );
    assert!(frame.next_step.is_none(), "nothing follows the last step");
    assert_eq!(frame.completed, 1);
    assert_eq!(frame.total, 2);
}

#[test]
fn an_in_progress_step_wins_over_an_earlier_ready_one() {
    let data = fresh("mol-current-in-progress-wins");
    let outcome = pour(&data, "par", parallel_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let first = step_id(&outcome, "first");
    let second = step_id(&outcome, "second");
    let third = step_id(&outcome, "third");

    claim(&data, &second);
    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert_eq!(frame.steps[0].status, "ready", "first is still ready");
    assert_eq!(frame.steps[1].status, "current");
    assert!(frame.steps[1].is_current);
    assert!(!frame.steps[0].is_current, "a ready step is never current");
    assert_eq!(
        frame
            .current_step
            .as_ref()
            .map(|row| row.digest.id.as_str()),
        Some(second.as_str()),
        "the in_progress step beats the lower-numbered ready one"
    );
    assert_eq!(
        frame.next_step.as_ref().map(|row| row.digest.id.as_str()),
        Some(third.as_str())
    );
    assert_eq!(frame.steps[0].issue.digest.id, first);
}

#[test]
fn a_pending_gate_keeps_the_step_current() {
    let data = fresh("mol-current-gate");
    let outcome = pour(&data, "demo", gated_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let alpha = step_id(&outcome, "alpha");
    let beta = step_id(&outcome, "beta");
    let gamma = step_id(&outcome, "gamma");
    let gate_id = outcome.steps[1]
        .gate_id
        .clone()
        .expect("beta carries a gate");

    close(&data, &alpha);
    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert_eq!(frame.steps[1].status, "blocked");
    assert!(
        !frame.steps[1].is_current,
        "only an in_progress step is current"
    );
    assert_eq!(
        frame.steps[1]
            .gate
            .as_ref()
            .map(|gate| (gate.id.as_str(), gate.state.as_str())),
        Some((gate_id.as_str(), "pending"))
    );
    assert_eq!(
        frame
            .current_step
            .as_ref()
            .map(|row| row.digest.id.as_str()),
        Some(beta.as_str()),
        "a step whose only reason is a pending gate counts as current"
    );
    assert_eq!(
        frame.next_step.as_ref().map(|row| row.digest.id.as_str()),
        Some(gamma.as_str())
    );
}

#[test]
fn a_finished_molecule_has_null_steps_but_counts() {
    let data = fresh("mol-current-finished");
    let outcome = pour(&data, "snap", two_step_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let one = step_id(&outcome, "one");
    let two = step_id(&outcome, "two");
    close(&data, &one);
    close(&data, &two);

    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert!(frame.current_step.is_none());
    assert!(frame.next_step.is_none());
    assert_eq!(frame.completed, 2);
    assert_eq!(frame.total, 2);
    assert_eq!(frame.steps[0].status, "done");
    assert_eq!(frame.steps[1].status, "done");

    // An open root with every step closed is still the store's unfinished
    // molecule (clarification 1).
    let frames = with_store_read(&data, |conn| mol_current(conn, None)).expect("mol current");
    assert_eq!(frames[0].molecule_id, root);
    assert!(frames[0].current_step.is_none());
}

#[test]
fn a_closed_root_is_finished() {
    let data = fresh("mol-current-closed-root");
    let outcome = pour(&data, "snap", two_step_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    close(&data, &root);

    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert!(frame.current_step.is_none(), "a closed root is finished");
    assert!(frame.next_step.is_none());
    assert_eq!(frame.completed, 0, "the steps are still open");
    assert_eq!(frame.total, 2);

    // A closed root is not an unfinished molecule.
    let none = with_store_read(&data, |conn| mol_current(conn, None)).expect_err("none found");
    assert!(matches!(none, Error::NotFound(_)), "{none:?}");
    assert_eq!(none.exit_code(), 3);
}

#[test]
fn a_deferred_step_is_pending() {
    let data = fresh("mol-current-deferred");
    let outcome = pour(&data, "snap", two_step_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let one = step_id(&outcome, "one");
    let two = step_id(&outcome, "two");
    close(&data, &one);
    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: two.clone(),
                status: Some("deferred".to_string()),
                ..IssueUpdate::default()
            },
            LATER,
        )
    })
    .expect("defer the step");

    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert_eq!(
        frame.steps[1].status, "pending",
        "a deferred step with no reason is pending"
    );
    assert!(frame.current_step.is_none());
    assert!(frame.next_step.is_none());
}

#[test]
fn a_step_blocked_by_an_outside_issue_is_blocked() {
    let data = fresh("mol-current-outside-blocker");
    let outcome = pour(&data, "snap", two_step_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let one = step_id(&outcome, "one");
    let two = step_id(&outcome, "two");

    let outside = with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "Outside".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            ACTOR,
            LATER,
        )
    })
    .expect("create an outside issue")
    .id;
    with_store_write(&data, |conn| {
        dep_add(conn, &outside, "blocks", &two, ACTOR, LATER)
    })
    .expect("block the step from outside");

    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert_eq!(frame.steps[1].status, "blocked");
    assert_eq!(
        frame
            .current_step
            .as_ref()
            .map(|row| row.digest.id.as_str()),
        Some(one.as_str()),
        "only one is ready"
    );

    // Closing the molecule's own step leaves the outside blocker in place, so
    // nothing becomes current.
    close(&data, &one);
    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert_eq!(frame.steps[1].status, "blocked");
    assert!(frame.current_step.is_none());
    assert!(frame.next_step.is_none());
}

#[test]
fn no_root_picks_the_single_unfinished_molecule() {
    let data = fresh("mol-current-no-root");
    let none = with_store_read(&data, |conn| mol_current(conn, None)).expect_err("no molecule");
    assert!(matches!(none, Error::NotFound(_)), "{none:?}");
    assert_eq!(none.exit_code(), 3);

    let first = pour(&data, "snap", two_step_formula());
    let first_root = first.root.clone().expect("a poured root has an id");
    let frames = with_store_read(&data, |conn| mol_current(conn, None)).expect("mol current");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].molecule_id, first_root);

    let second = pour(&data, "snap", two_step_formula());
    let second_root = second.root.clone().expect("a poured root has an id");
    let both = with_store_read(&data, |conn| mol_current(conn, None)).expect_err("two molecules");
    assert!(
        matches!(&both, Error::Detailed { error, .. } if matches!(**error, Error::Validation(_))),
        "{both:?}"
    );
    assert_eq!(both.exit_code(), 6);
    let candidates = both
        .details()
        .and_then(|details| details.get("candidates"))
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    let ids: Vec<String> = candidates
        .iter()
        .filter_map(|candidate| candidate["root"].as_str().map(str::to_string))
        .collect();
    let mut expected = vec![first_root.clone(), second_root.clone()];
    expected.sort();
    assert_eq!(ids, expected, "both roots, sorted by id");
    for candidate in &candidates {
        assert_eq!(candidate["title"], "snap", "{candidate}");
        assert_eq!(candidate["status"], "open", "{candidate}");
        assert_eq!(
            candidate["progress"],
            serde_json::json!({"done": 0, "total": 2}),
            "{candidate}"
        );
    }
}

#[test]
fn a_step_id_resolves_to_its_root() {
    let data = fresh("mol-current-step-id");
    let outcome = pour(&data, "demo", gated_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let beta = step_id(&outcome, "beta");

    let from_root =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("from the root");
    let from_step =
        with_store_read(&data, |conn| mol_current(conn, Some(&beta))).expect("from a step id");
    assert_eq!(from_step, from_root);

    let missing =
        with_store_read(&data, |conn| mol_current(conn, Some("nope"))).expect_err("missing id");
    assert!(matches!(missing, Error::NotFound(_)), "{missing:?}");
    assert_eq!(missing.exit_code(), 3);

    let plain = with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "Plain".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            ACTOR,
            LATER,
        )
    })
    .expect("create a plain issue")
    .id;
    let refused =
        with_store_read(&data, |conn| mol_current(conn, Some(&plain))).expect_err("not a molecule");
    assert!(matches!(refused, Error::Validation(_)), "{refused:?}");
    assert_eq!(refused.exit_code(), 6);
}

#[test]
fn a_deferred_step_with_a_pending_gate_is_blocked_and_still_current() {
    let data = fresh("mol-current-deferred-gate");
    let outcome = pour(&data, "demo", gated_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let alpha = step_id(&outcome, "alpha");
    let beta = step_id(&outcome, "beta");
    let gamma = step_id(&outcome, "gamma");
    close(&data, &alpha);
    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: beta.clone(),
                status: Some("deferred".to_string()),
                ..IssueUpdate::default()
            },
            LATER,
        )
    })
    .expect("defer the gated step");

    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert_eq!(
        frame.steps[1].status, "blocked",
        "a deferred step with a pending gate is blocked"
    );
    assert_eq!(
        frame
            .current_step
            .as_ref()
            .map(|row| row.digest.id.as_str()),
        Some(beta.as_str()),
        "a deferred step whose only reason is a pending gate still counts as current"
    );
    assert_eq!(
        frame.next_step.as_ref().map(|row| row.digest.id.as_str()),
        Some(gamma.as_str())
    );
}

#[test]
fn a_deferred_step_with_a_non_closed_blocker_is_blocked() {
    let data = fresh("mol-current-deferred-blocker");
    let outcome = pour(&data, "snap", two_step_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let one = step_id(&outcome, "one");
    let two = step_id(&outcome, "two");
    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: two.clone(),
                status: Some("deferred".to_string()),
                ..IssueUpdate::default()
            },
            LATER,
        )
    })
    .expect("defer the blocked step");

    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert_eq!(
        frame.steps[1].status, "blocked",
        "a deferred step with a non-closed blocker is blocked"
    );
    assert_eq!(
        frame
            .current_step
            .as_ref()
            .map(|row| row.digest.id.as_str()),
        Some(one.as_str()),
        "only the open, unblocked step is current"
    );
}

#[test]
fn next_step_requires_a_blocker_on_the_current_step() {
    let data = fresh("mol-current-next-needs-current");
    let outcome = pour(&data, "next", gate_beside_chain_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let a = step_id(&outcome, "a");
    let b = step_id(&outcome, "b");
    let c = step_id(&outcome, "c");

    let frames =
        with_store_read(&data, |conn| mol_current(conn, Some(&root))).expect("mol current");
    let frame = &frames[0];
    assert_eq!(
        frame.steps[1].status, "blocked",
        "b is behind its pending gate"
    );
    assert_eq!(
        frame
            .current_step
            .as_ref()
            .map(|row| row.digest.id.as_str()),
        Some(a.as_str())
    );
    assert_eq!(
        frame.next_step.as_ref().map(|row| row.digest.id.as_str()),
        Some(c.as_str()),
        "c becomes ready when a closes; b has no unmet need on a"
    );
    assert_ne!(
        frame.next_step.as_ref().map(|row| row.digest.id.as_str()),
        Some(b.as_str())
    );
}
