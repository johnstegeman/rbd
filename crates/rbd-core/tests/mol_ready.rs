//! `ready --mol` (spec: molecules-and-formulas, "Reads → `ready --mol`"): the
//! ordinary ready rules restricted to the steps of one molecule.

mod common;

use std::path::Path;

use common::{fresh, store_dir, write_formula, ACTOR, AT};
use rbd_core::{
    close_issue, create_issue, mol_pour, mol_ready, resolve_gate, with_store_read,
    with_store_write, Error, ListFilter, NewIssue, PourOutcome, PourRequest, ReadyMolecule,
};

const LATER: &str = "2026-12-30T10:00:00.000Z";
const EVEN_LATER: &str = "2026-12-30T11:00:00.000Z";

/// A three-step chain with a human gate on the last step: `alpha`, `beta`
/// (needs `alpha`) and `gamma` (needs `beta`, gated).
fn chain_formula() -> &'static str {
    r#"
formula = "demo"

[[steps]]
id = "alpha"
title = "Alpha"

[[steps]]
id = "beta"
title = "Beta"
needs = ["alpha"]

[[steps]]
id = "gamma"
title = "Gamma"
needs = ["beta"]

[steps.gate]
type = "human"
"#
}

/// Three steps that need nothing from each other, so all three are ready at
/// once.
fn parallel_formula() -> &'static str {
    r#"
formula = "par"

[[steps]]
id = "one"
title = "One"

[[steps]]
id = "two"
title = "Two"

[[steps]]
id = "three"
title = "Three"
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

fn ready_ids(molecule: &ReadyMolecule) -> Vec<String> {
    molecule.steps.iter().map(|step| step.id.clone()).collect()
}

#[test]
fn mol_ready_lists_only_descendants() {
    let data = fresh("mol-ready-descendants");
    let outcome = pour(&data, "demo", chain_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    // A plain open issue outside the molecule is ready too, and must not be
    // listed.
    let plain = with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "Plain".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            ACTOR,
            AT,
        )
    })
    .expect("create a plain issue")
    .id;

    let molecule = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("ready of the molecule");

    assert_eq!(molecule.molecule_id, root);
    assert_eq!(molecule.molecule_title, "demo");
    assert_eq!(molecule.total_steps, 3, "every step counts, closed or not");
    assert_eq!(molecule.ready_steps, 1);
    assert_eq!(
        ready_ids(&molecule),
        vec![format!("{root}.1")],
        "only alpha is ready"
    );
    assert!(
        ready_ids(&molecule)
            .iter()
            .all(|id| id != &root && id != &plain),
        "neither the root nor an outside issue is listed: {:?}",
        ready_ids(&molecule)
    );
}

#[test]
fn closing_step_1_makes_step_2_ready_and_the_gated_step_stays_out() {
    let data = fresh("mol-ready-chain");
    let outcome = pour(&data, "demo", chain_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let gate_id = outcome.steps[2]
        .gate_id
        .clone()
        .expect("gamma carries a gate");

    // Closing alpha leaves alpha out and brings beta in; gamma still waits on
    // beta's `needs`.
    with_store_write(&data, |conn| {
        close_issue(conn, &format!("{root}.1"), None, true, LATER)
    })
    .expect("close alpha");
    let after_alpha = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("ready after closing alpha");
    assert_eq!(ready_ids(&after_alpha), vec![format!("{root}.2")]);
    assert_eq!(after_alpha.total_steps, 3, "the closed step still counts");
    assert_eq!(after_alpha.ready_steps, 1);

    // Passing the gate and closing beta makes the gated gamma the one ready
    // step.
    with_store_write(&data, |conn| resolve_gate(conn, &gate_id, LATER)).expect("pass the gate");
    let still_beta = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("ready after passing the gate");
    assert_eq!(
        ready_ids(&still_beta),
        vec![format!("{root}.2")],
        "a passed gate does not unblock gamma while beta is open"
    );
    with_store_write(&data, |conn| {
        close_issue(conn, &format!("{root}.2"), None, true, LATER)
    })
    .expect("close beta");
    let after_beta = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("ready after closing beta");
    assert_eq!(ready_ids(&after_beta), vec![format!("{root}.3")]);
    assert_eq!(after_beta.total_steps, 3);
    assert_eq!(after_beta.ready_steps, 1);

    // A closed step is never ready: closing the last one empties the list.
    with_store_write(&data, |conn| {
        close_issue(conn, &format!("{root}.3"), None, true, LATER)
    })
    .expect("close gamma");
    let done = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("ready after closing gamma");
    assert!(done.steps.is_empty(), "no open step is left: {done:?}");
    assert_eq!(done.ready_steps, 0);
    assert_eq!(done.total_steps, 3);
}

#[test]
fn a_pending_gate_is_never_ready() {
    let data = fresh("mol-ready-gate");
    let outcome = pour(&data, "demo", chain_formula());
    let root = outcome.root.clone().expect("a poured root has an id");
    let gamma = step_id(&outcome, "gamma");
    let gate_id = outcome.steps[2]
        .gate_id
        .clone()
        .expect("gamma carries a human gate");
    assert_eq!(gamma, format!("{root}.3"), "the gate sits on gamma");

    // Clear gamma's `needs` by closing both earlier steps, leaving only the
    // pending gate in its way.
    with_store_write(&data, |conn| {
        close_issue(conn, &format!("{root}.1"), None, true, LATER)?;
        close_issue(conn, &format!("{root}.2"), None, true, EVEN_LATER)?;
        Ok::<(), Error>(())
    })
    .expect("close the two steps before the gate");

    let gated = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("ready behind a pending gate");
    assert!(
        gated.steps.is_empty(),
        "gamma is behind a pending gate: {gated:?}"
    );
    assert_eq!(gated.ready_steps, 0);
    assert_eq!(gated.total_steps, 3);
    // Passing that gate is what makes the gated step ready.
    with_store_write(&data, |conn| resolve_gate(conn, &gate_id, EVEN_LATER))
        .expect("pass the pending gate");
    let ungated = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("ready after passing the gate");
    assert_eq!(ready_ids(&ungated), vec![gamma]);
    assert_eq!(ungated.ready_steps, 1);
    assert_eq!(ungated.total_steps, 3);
}

#[test]
fn a_step_id_resolves_to_its_root() {
    let data = fresh("mol-ready-step-id");
    let outcome = pour(&data, "demo", chain_formula());
    let root = outcome.root.clone().expect("a poured root has an id");

    let from_root = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("ready from the root");
    let from_step = with_store_read(&data, |conn| {
        mol_ready(conn, &format!("{root}.2"), &ListFilter::default())
    })
    .expect("ready from a step id");
    assert_eq!(from_step, from_root);
}

#[test]
fn limit_truncates_rows_not_ready_steps() {
    let data = fresh("mol-ready-limit");
    let outcome = pour(&data, "par", parallel_formula());
    let root = outcome.root.clone().expect("a poured root has an id");

    let unlimited = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("ready with no limit");
    assert_eq!(unlimited.ready_steps, 3);
    assert_eq!(unlimited.steps.len(), 3);

    let limited = with_store_read(&data, |conn| {
        mol_ready(
            conn,
            &root,
            &ListFilter {
                limit: Some(1),
                ..ListFilter::default()
            },
        )
    })
    .expect("ready with a limit");
    assert_eq!(limited.steps.len(), 1, "the rows are truncated");
    assert_eq!(
        limited.ready_steps, 3,
        "the count is taken before the limit"
    );
    assert_eq!(limited.total_steps, 3);
    assert_eq!(ready_ids(&limited), ready_ids(&unlimited)[..1].to_vec());
}

#[test]
fn the_filter_applies() {
    let data = fresh("mol-ready-filter");
    let outcome = pour(&data, "demo", chain_formula());
    let root = outcome.root.clone().expect("a poured root has an id");

    let none = with_store_read(&data, |conn| {
        mol_ready(
            conn,
            &root,
            &ListFilter {
                labels: vec!["nope".to_string()],
                ..ListFilter::default()
            },
        )
    })
    .expect("ready with a label nothing carries");
    assert!(none.steps.is_empty(), "no step carries the label: {none:?}");
    assert_eq!(none.ready_steps, 0);
    assert_eq!(none.total_steps, 3, "the molecule is unchanged");

    // The label the pour mints on every step (`step:<key>`) still applies.
    let alpha = with_store_read(&data, |conn| {
        mol_ready(
            conn,
            &root,
            &ListFilter {
                labels: vec!["step:alpha".to_string()],
                ..ListFilter::default()
            },
        )
    })
    .expect("ready with the step label");
    assert_eq!(ready_ids(&alpha), vec![format!("{root}.1")]);
    assert_eq!(alpha.ready_steps, 1);

    // `--label-any` is keyed the same way: once alpha closes, beta is ready
    // and matches on its own `step:` label.
    with_store_write(&data, |conn| {
        close_issue(conn, &format!("{root}.1"), None, true, LATER)
    })
    .expect("close alpha");
    let any = with_store_read(&data, |conn| {
        mol_ready(
            conn,
            &root,
            &ListFilter {
                label_any: vec!["step:beta".to_string(), "step:nope".to_string()],
                ..ListFilter::default()
            },
        )
    })
    .expect("ready with --label-any");
    assert_eq!(ready_ids(&any), vec![format!("{root}.2")]);
    assert_eq!(any.ready_steps, 1);

    // `include_wisps` is a no-op for `--mol`: a wisp carries no `PARENT_OF`
    // parent, so it is never a step of the molecule.
    let with_wisps = with_store_read(&data, |conn| {
        mol_ready(
            conn,
            &root,
            &ListFilter {
                include_wisps: true,
                ..ListFilter::default()
            },
        )
    })
    .expect("ready including wisps");
    assert_eq!(ready_ids(&with_wisps), vec![format!("{root}.2")]);
    assert_eq!(with_wisps.total_steps, 3);
}

#[test]
fn missing_id_is_exit_3_and_a_plain_issue_is_exit_6() {
    let data = fresh("mol-ready-errors");
    let outcome = pour(&data, "demo", chain_formula());
    let root = outcome.root.clone().expect("a poured root has an id");

    let missing = with_store_read(&data, |conn| {
        mol_ready(conn, "nope", &ListFilter::default())
    })
    .expect_err("missing id");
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
            AT,
        )
    })
    .expect("create a plain issue")
    .id;
    let refused = with_store_read(&data, |conn| {
        mol_ready(conn, &plain, &ListFilter::default())
    })
    .expect_err("not a molecule");
    assert!(matches!(refused, Error::Validation(_)), "{refused:?}");
    assert_eq!(refused.exit_code(), 6);
    assert!(
        refused.message().contains(&plain),
        "the message names the issue: {}",
        refused.message()
    );

    // The root of the store's molecule is still the molecule it resolves to.
    let ok = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("the root still works");
    assert_eq!(ok.molecule_id, root);
}
