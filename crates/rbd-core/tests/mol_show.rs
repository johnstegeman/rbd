//! `mol show` (spec: molecules-and-formulas, "Reads → `mol show`"): the root,
//! its steps in dotted order with their `needs` and newest gate, and progress.

mod common;

use std::path::Path;

use common::{fresh, store_dir, write_formula, ACTOR, AT};
use rbd_core::{
    add_gate, close_issue, create_issue, mol_pour, mol_show, resolve_gate, with_store_read,
    with_store_write, Error, GateRef, NewIssue, PourOutcome, PourRequest, Progress,
};

const LATER: &str = "2026-12-30T10:00:00.000Z";
const EVEN_LATER: &str = "2026-12-30T11:00:00.000Z";

/// Three steps: `alpha`, `beta` (needs `alpha`, gated) and `gamma` (needs
/// `beta` and `alpha`, listed out of dotted order to pin the `needs` order).
fn three_step_formula() -> &'static str {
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
needs = ["beta", "alpha"]
"#
}

/// A two-step molecule with no gate: the JSON snapshot fixture.
fn snapshot_formula() -> &'static str {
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

#[test]
fn show_poured_molecule() {
    let data = fresh("mol-show-poured");
    let outcome = pour(&data, "demo", three_step_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let alpha = step_id(&outcome, "alpha");
    let beta = step_id(&outcome, "beta");
    let gamma = step_id(&outcome, "gamma");
    assert_eq!(alpha, format!("{root}.1"));
    assert_eq!(beta, format!("{root}.2"));
    assert_eq!(gamma, format!("{root}.3"));
    let gate_id = outcome.steps[1]
        .gate_id
        .clone()
        .expect("beta carries a gate");

    let show = with_store_read(&data, |conn| mol_show(conn, &root)).expect("show the molecule");

    assert_eq!(show.root.id, root);
    assert_eq!(show.root.title, "demo");
    assert_eq!(show.root.status, "open");
    assert_eq!(show.root.priority, 2);
    assert_eq!(show.root.type_, "molecule");
    assert_eq!(show.root.assignee, None);
    assert_eq!(show.root.parent, None);
    assert!(show.root.blocked_by.is_empty());
    assert!(show.root.labels.is_empty());
    assert_eq!(show.root.updated_at, AT);
    assert!(!show.root.wisp);

    assert_eq!(show.steps.len(), 3);
    let ids: Vec<&str> = show.steps.iter().map(|step| step.row.id.as_str()).collect();
    assert_eq!(ids, vec![alpha.as_str(), beta.as_str(), gamma.as_str()]);

    assert!(show.steps[0].needs.is_empty(), "alpha needs nothing");
    assert_eq!(show.steps[0].gate, None);
    assert_eq!(show.steps[0].row.parent.as_deref(), Some(root.as_str()));
    assert_eq!(show.steps[0].row.labels, vec!["step:alpha"]);

    assert_eq!(show.steps[1].needs, vec!["alpha"]);
    assert_eq!(
        show.steps[1].gate,
        Some(GateRef {
            id: gate_id,
            state: "pending".to_string(),
        })
    );

    // `gamma` needs `alpha` and `beta`; listed in dotted (blocker) order even
    // though the formula lists `beta` first.
    assert_eq!(show.steps[2].needs, vec!["alpha", "beta"]);
    assert_eq!(show.steps[2].gate, None);

    assert_eq!(show.progress, Progress { done: 0, total: 3 });

    // Closing a step counts in progress and stays in the list.
    with_store_write(&data, |conn| close_issue(conn, &alpha, None, true, LATER))
        .expect("close alpha");
    let after = with_store_read(&data, |conn| mol_show(conn, &root)).expect("show again");
    assert_eq!(after.progress, Progress { done: 1, total: 3 });
    assert_eq!(after.steps.len(), 3, "closed steps stay in the list");
    assert_eq!(after.steps[0].row.status, "closed");

    // A step id resolves to its root.
    let from_step =
        with_store_read(&data, |conn| mol_show(conn, &beta)).expect("show from a step id");
    assert_eq!(from_step, after);

    // A missing id is exit 3.
    let missing = with_store_read(&data, |conn| mol_show(conn, "nope")).expect_err("missing id");
    assert!(matches!(missing, Error::NotFound(_)), "{missing:?}");
    assert_eq!(missing.exit_code(), 3);

    // A plain issue is not a molecule or a step of one: exit 6 naming it.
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
        with_store_read(&data, |conn| mol_show(conn, &plain)).expect_err("not a molecule");
    assert!(matches!(refused, Error::Validation(_)), "{refused:?}");
    assert_eq!(refused.exit_code(), 6);
    assert!(
        refused.message().contains(&plain),
        "the message names the issue: {}",
        refused.message()
    );
}

#[test]
fn show_json_snapshot_of_a_two_step_molecule() {
    let data = fresh("mol-show-snapshot");
    let outcome = pour(&data, "snap", snapshot_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let show = with_store_read(&data, |conn| mol_show(conn, &root)).expect("show the molecule");

    let expected = serde_json::json!({
        "root": {
            "id": root,
            "title": "snap",
            "status": "open",
            "priority": 2,
            "type": "molecule",
            "assignee": null,
            "parent": null,
            "blocked_by": [],
            "labels": [],
            "updated_at": AT,
        },
        "steps": [
            {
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
                "needs": [],
                "gate": null,
            },
            {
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
                "needs": ["one"],
                "gate": null,
            },
        ],
        "progress": { "done": 0, "total": 2 },
    });
    assert_eq!(serde_json::to_value(&show).expect("json"), expected);

    // The serialized key order is pinned too: digest keys in ADR 0015 order,
    // then `needs` and `gate`, inside `{root, steps, progress}`.
    let expected_text = format!(
        "{{\"root\":{{\"id\":\"{root}\",\"title\":\"snap\",\"status\":\"open\",\
         \"priority\":2,\"type\":\"molecule\",\"assignee\":null,\"parent\":null,\
         \"blocked_by\":[],\"labels\":[],\"updated_at\":\"{AT}\"}},\
         \"steps\":[{{\"id\":\"{root}.1\",\"title\":\"One\",\"status\":\"open\",\
         \"priority\":2,\"type\":\"task\",\"assignee\":null,\"parent\":\"{root}\",\
         \"blocked_by\":[],\"labels\":[\"step:one\"],\"updated_at\":\"{AT}\",\
         \"needs\":[],\"gate\":null}},{{\"id\":\"{root}.2\",\"title\":\"Two\",\
         \"status\":\"open\",\"priority\":2,\"type\":\"task\",\"assignee\":null,\
         \"parent\":\"{root}\",\"blocked_by\":[\"{root}.1\"],\
         \"labels\":[\"step:two\"],\"updated_at\":\"{AT}\",\"needs\":[\"one\"],\
         \"gate\":null}}],\"progress\":{{\"done\":0,\"total\":2}}}}"
    );
    assert_eq!(serde_json::to_string(&show).expect("json"), expected_text);
}

#[test]
fn gate_is_the_newest_with_pending_preferred_over_passed() {
    let data = fresh("mol-show-gate-choice");
    let outcome = pour(&data, "demo", three_step_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let beta = step_id(&outcome, "beta");
    let poured_gate = outcome.steps[1]
        .gate_id
        .clone()
        .expect("beta carries a gate");

    // A newer pending gate beats the poured one.
    let newer_pending = with_store_write(&data, |conn| {
        add_gate(conn, &beta, None, "human", ACTOR, LATER)
    })
    .expect("add a pending gate")
    .id;
    let show = with_store_read(&data, |conn| mol_show(conn, &root)).expect("show");
    assert_eq!(
        show.steps[1].gate,
        Some(GateRef {
            id: newer_pending.clone(),
            state: "pending".to_string(),
        })
    );

    // An even newer passed gate does not beat a pending one.
    let passed = with_store_write(&data, |conn| {
        add_gate(conn, &beta, None, "human", ACTOR, EVEN_LATER)
    })
    .expect("add a gate")
    .id;
    with_store_write(&data, |conn| resolve_gate(conn, &passed, EVEN_LATER))
        .expect("resolve the gate");
    let show = with_store_read(&data, |conn| mol_show(conn, &root)).expect("show");
    assert_eq!(
        show.steps[1].gate,
        Some(GateRef {
            id: newer_pending.clone(),
            state: "pending".to_string(),
        })
    );

    // With only passed gates left, the newest by `created_at` wins.
    with_store_write(&data, |conn| resolve_gate(conn, &newer_pending, EVEN_LATER))
        .expect("resolve the pending gate");
    with_store_write(&data, |conn| resolve_gate(conn, &poured_gate, EVEN_LATER))
        .expect("resolve the poured gate");
    let show = with_store_read(&data, |conn| mol_show(conn, &root)).expect("show");
    assert_eq!(
        show.steps[1].gate,
        Some(GateRef {
            id: passed,
            state: "passed".to_string(),
        })
    );
}

#[test]
fn the_tenth_step_follows_the_ninth() {
    let data = fresh("mol-show-ten-steps");
    let mut formula = String::from("formula = \"ten\"\n");
    for number in 1..=10 {
        formula.push_str(&format!(
            "\n[[steps]]\nid = \"s{number}\"\ntitle = \"Step {number}\"\n"
        ));
    }
    let outcome = pour(&data, "ten", &formula);
    let root = outcome.root.clone().expect("a poured root has an id");

    let show = with_store_read(&data, |conn| mol_show(conn, &root)).expect("show the molecule");
    let ids: Vec<&str> = show.steps.iter().map(|step| step.row.id.as_str()).collect();
    assert_eq!(ids.len(), 10);
    assert_eq!(ids[0], format!("{root}.1"));
    assert_eq!(ids[1], format!("{root}.2"));
    assert_eq!(ids[8], format!("{root}.9"));
    assert_eq!(
        ids[9],
        format!("{root}.10"),
        "the numeric suffix is parsed, not string-sorted"
    );
}
