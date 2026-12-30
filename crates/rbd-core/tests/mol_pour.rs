//! `mol pour` (spec: molecules-and-formulas, "Data model" and "Pour"): the
//! root Issue of type `molecule`, its dotted-id step children, the `PARENT_OF`
//! and `BLOCKS` edges, the human gates and the `--dry-run` that writes nothing.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use common::{
    fresh, issue_count, issue_notes, shown, step_ids, store_dir, write_formula, ACTOR, AT,
};
use rbd_core::{
    list_gates, mol_pour, parse_id, with_store_read, with_store_write, IdKind, PourOutcome,
    PourRequest, Result, MOLECULE_TYPE,
};

const FIXTURE: &str = "../../tests/fixtures/formulas/superpowers-workflow.formula.toml";

/// A formula named `name` with three steps: `beta` needs `alpha` and is gated,
/// `gamma` needs `beta`; the steps carry no type or priority, and `alpha`
/// carries one formula label.
fn demo_named(name: &str) -> String {
    format!(
        r#"
formula = "{name}"
description = "Demo for {{{{topic}}}}"
version = 2

[vars.topic]
description = "The topic"
required = true

[[steps]]
id = "alpha"
title = "Alpha"
labels = ["phase:one"]

[[steps]]
id = "beta"
title = "Beta: {{{{topic}}}}"
needs = ["alpha"]

[steps.gate]
type = "human"

[[steps]]
id = "gamma"
title = "Gamma"
needs = ["beta"]
"#
    )
}

fn demo() -> String {
    demo_named("demo")
}

fn request(name: &str, file: &Path, vars: &[(&str, &str)]) -> PourRequest {
    PourRequest {
        name: name.to_string(),
        file: Some(file.to_path_buf()),
        vars: vars
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
        labels: Vec::new(),
        unique_label: None,
        dry_run: false,
    }
}

fn pour_with(data: &Path, prefix: &str, req: &PourRequest) -> Result<PourOutcome> {
    with_store_write(data, |conn| {
        mol_pour(conn, store_dir(data), req, prefix, ACTOR, AT)
    })
}

fn pour(data: &Path, req: &PourRequest) -> PourOutcome {
    pour_with(data, "rbd", req).expect("pour the formula")
}

/// The `mol.formula` and `mol.formula_version` metadata every note carries.
fn formula_metadata(name: &str, version: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("mol.formula".to_string(), name.to_string()),
        ("mol.formula_version".to_string(), version.to_string()),
    ])
}

#[test]
fn pour_the_fixture_creates_the_molecule() {
    let data = fresh("mol-pour-fixture");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
    let req = request("superpowers-workflow", &path, &[("topic", "rbd molecules")]);
    let outcome = pour(&data, &req);

    assert_eq!(outcome.formula, "superpowers-workflow");
    let root = outcome.root.clone().expect("a poured root has an id");
    let keys: Vec<&str> = outcome.steps.iter().map(|step| step.key.as_str()).collect();
    assert_eq!(
        keys,
        vec![
            "explore",
            "conversation",
            "playback",
            "design-approved",
            "write-spec",
            "spec-review",
            "spec-approved",
            "implement",
            "wrap-up",
            "verify",
            "smoke-test-approved",
            "finish",
        ]
    );
    let ids = step_ids(&outcome);
    for (index, id) in ids.iter().enumerate() {
        assert_eq!(id, &format!("{root}.{}", index + 1));
    }
    assert_eq!(outcome.steps[1].title, "Draw out intent: rbd molecules");
    assert_eq!(outcome.steps[7].title, "Implement rbd molecules");

    let mut all_ids = vec![root.clone()];
    all_ids.extend(ids.iter().cloned());
    let issues = shown(&data, &all_ids);
    let (root_issue, step_issues) = issues.split_first().expect("the root is shown");

    assert_eq!(root_issue.title, "superpowers-workflow");
    assert_eq!(root_issue.type_, MOLECULE_TYPE);
    assert_eq!(root_issue.status, "open");
    assert_eq!(root_issue.priority, 2);
    assert_eq!(
        root_issue.description.as_deref(),
        Some("Brainstorm -> design -> plan -> implement -> wrap-up -> verify -> finish")
    );
    assert_eq!(
        root_issue.metadata,
        formula_metadata("superpowers-workflow", "3")
    );
    assert!(root_issue.labels.is_empty());

    for (step, issue) in outcome.steps.iter().zip(step_issues) {
        assert_eq!(issue.title, step.title);
        assert_eq!(issue.parent.as_deref(), Some(root.as_str()));
        assert_eq!(issue.status, "open");
        assert_eq!(issue.type_, "task");
        assert_eq!(issue.priority, 2);
        assert_eq!(issue.labels, vec![format!("step:{}", step.key)]);
        assert_eq!(
            issue.metadata,
            formula_metadata("superpowers-workflow", "3")
        );
    }

    // Three pending human gates, each naming its step in the metadata.
    let gates = with_store_read(&data, |conn| list_gates(conn, None, false)).expect("gates");
    assert_eq!(gates.len(), 3);
    let id_by_key: BTreeMap<&str, &str> = outcome
        .steps
        .iter()
        .map(|step| (step.key.as_str(), step.id.as_deref().expect("a step id")))
        .collect();
    let mut gated_keys: BTreeSet<String> = BTreeSet::new();
    for gate in &gates {
        assert_eq!(gate.type_, "human");
        assert_eq!(gate.state, "pending");
        let key = gate
            .metadata
            .get("step")
            .expect("the gate names its formula step")
            .clone();
        assert_eq!(gate.issue, id_by_key[key.as_str()]);
        gated_keys.insert(key.clone());
        let step = outcome
            .steps
            .iter()
            .find(|step| step.key == key)
            .expect("the gate names a poured step");
        assert_eq!(step.gate_id.as_deref(), Some(gate.id.as_str()));
    }
    assert_eq!(
        gated_keys,
        BTreeSet::from([
            "design-approved".to_string(),
            "spec-approved".to_string(),
            "smoke-test-approved".to_string(),
        ])
    );
    for step in &outcome.steps {
        let key = step.key.as_str();
        if !gated_keys.contains(key) {
            assert!(step.gate_id.is_none(), "{key} carries no gate");
        }
    }

    // `needs` is a BLOCKS edge from the needed step to the needing one.
    let blocks = |key: &str| {
        let issue = shown(&data, &[id_by_key[key].to_string()]).remove(0);
        let ids = |side: &[rbd_core::EdgeRef]| -> Vec<String> {
            side.iter().map(|edge| edge.id.clone()).collect()
        };
        (
            ids(&issue.edges.blocks.inbound),
            ids(&issue.edges.blocks.outbound),
        )
    };
    assert_eq!(
        blocks("conversation"),
        (
            vec![id_by_key["explore"].to_string()],
            vec![id_by_key["playback"].to_string()]
        )
    );
    assert_eq!(
        blocks("finish"),
        (
            vec![id_by_key["smoke-test-approved"].to_string()],
            Vec::new()
        )
    );
    assert_eq!(
        blocks("explore"),
        (Vec::new(), vec![id_by_key["conversation"].to_string()])
    );
}

#[test]
fn pour_dry_run_writes_nothing() {
    let data = fresh("mol-pour-dry-run");
    let path = write_formula(&data, "demo", &demo());
    let count_before = issue_count(&data);
    let req = PourRequest {
        dry_run: true,
        ..request("demo", &path, &[("topic", "x")])
    };
    let outcome = pour(&data, &req);

    assert_eq!(outcome.root, None);
    assert_eq!(outcome.formula, "demo");
    let keys: Vec<&str> = outcome.steps.iter().map(|step| step.key.as_str()).collect();
    assert_eq!(keys, vec!["alpha", "beta", "gamma"]);
    assert_eq!(outcome.steps[1].title, "Beta: x");
    assert!(outcome
        .steps
        .iter()
        .all(|step| step.id.is_none() && step.gate_id.is_none()));

    assert_eq!(issue_count(&data), count_before);
    assert!(issue_notes(&data).is_empty());
    let gates = with_store_read(&data, |conn| list_gates(conn, None, true)).expect("gates");
    assert!(gates.is_empty());
}

#[test]
fn pour_finds_the_formula_in_the_store_formulas_dir() {
    let data = fresh("mol-pour-search");
    let name = "mol-pour-search-formula";
    let dir = store_dir(&data).join("formulas");
    std::fs::create_dir_all(&dir).expect("create the formulas directory");
    std::fs::write(dir.join(format!("{name}.formula.toml")), demo_named(name))
        .expect("write the formula file");
    let req = PourRequest {
        name: name.to_string(),
        file: None,
        vars: vec![("topic".to_string(), "searched".to_string())],
        ..PourRequest::default()
    };
    let outcome = pour(&data, &req);

    assert_eq!(outcome.formula, name);
    assert_eq!(outcome.steps.len(), 3);
    assert_eq!(outcome.steps[1].title, "Beta: searched");
    assert_eq!(issue_count(&data), 4);
}

#[test]
fn pour_with_labels_puts_them_on_root_and_every_step() {
    let data = fresh("mol-pour-labels");
    let path = write_formula(&data, "demo", &demo());
    let req = PourRequest {
        labels: vec![
            "ws:k".to_string(),
            "extra".to_string(),
            "ws:k".to_string(),
            // The internal `step:` labels are minted by the pour, never given.
        ],
        ..request("demo", &path, &[("topic", "x")])
    };
    let outcome = pour(&data, &req);
    let root = outcome.root.clone().expect("a root id");
    let ids = step_ids(&outcome);

    let mut all_ids = vec![root];
    all_ids.extend(ids);
    let issues = shown(&data, &all_ids);
    let (root_issue, step_issues) = issues.split_first().expect("the root is shown");

    // Sorted and deduplicated, as `create` and `update` normalise labels.
    assert_eq!(root_issue.labels, vec!["extra", "ws:k"]);
    for (step, issue) in outcome.steps.iter().zip(step_issues) {
        let mut expected = vec![
            "extra".to_string(),
            format!("step:{}", step.key),
            "ws:k".to_string(),
        ];
        if step.key == "alpha" {
            expected.push("phase:one".to_string());
        }
        expected.sort();
        assert_eq!(issue.labels, expected);
    }
}

#[test]
fn step_with_step_prefix_is_exit_6() {
    let data = fresh("mol-pour-step-label");
    let path = write_formula(&data, "demo", &demo());
    let req = PourRequest {
        labels: vec!["step:oops".to_string()],
        ..request("demo", &path, &[("topic", "x")])
    };
    let err = pour_with(&data, "rbd", &req).expect_err("a step: label is refused");

    assert_eq!(err.exit_code(), 6, "got {err:?}");
    assert!(
        err.message().contains("step:oops"),
        "message {:?} should name the label",
        err.message()
    );
    assert_eq!(issue_count(&data), 0);
    assert!(issue_notes(&data).is_empty());
}

#[test]
fn pour_with_file_whose_formula_differs_from_the_name_is_exit_6() {
    let data = fresh("mol-pour-name-mismatch");
    let path = write_formula(&data, "demo", &demo_named("other"));
    let req = request("demo", &path, &[("topic", "x")]);
    let err = pour_with(&data, "rbd", &req).expect_err("a mismatched formula key is refused");

    assert_eq!(err.exit_code(), 6, "got {err:?}");
    assert!(
        err.message().contains("other") && err.message().contains("demo"),
        "message {:?} should name both the key and the requested name",
        err.message()
    );
    assert_eq!(issue_count(&data), 0);
}

#[test]
fn pour_twice_in_the_same_second_mints_distinct_ids() {
    let data = fresh("mol-pour-twice");
    let path = write_formula(&data, "demo", &demo());
    let req = request("demo", &path, &[("topic", "x")]);
    let first = pour(&data, &req);
    let second = pour(&data, &req);

    let first_root = first.root.clone().expect("a first root id");
    let second_root = second.root.clone().expect("a second root id");
    assert_ne!(first_root, second_root);
    let first_ids = step_ids(&first);
    let second_ids = step_ids(&second);
    for (one, two) in first_ids.iter().zip(&second_ids) {
        assert_ne!(one, two);
    }
    assert_eq!(first_ids[0], format!("{first_root}.1"));
    assert_eq!(second_ids[0], format!("{second_root}.1"));

    // Both molecules exist, and the second one's edges bind its own steps.
    assert_eq!(issue_count(&data), 8);
    let conversation = shown(&data, &[second_ids[1].clone()]).remove(0);
    assert_eq!(
        conversation
            .edges
            .blocks
            .inbound
            .iter()
            .map(|edge| edge.id.clone())
            .collect::<Vec<_>>(),
        vec![second_ids[0].clone()]
    );
}

#[test]
fn pour_keeps_a_newline_and_non_ascii_title() {
    let data = fresh("mol-pour-unicode");
    let text = r#"
formula = "unicode"
description = "Ünïcode {{topic}}"

[vars.topic]
required = true

[[steps]]
id = "one"
title = "First line\nSecond line — café {{topic}}"
"#;
    let path = write_formula(&data, "unicode", text);
    let req = request("unicode", &path, &[("topic", "日本語")]);
    let outcome = pour(&data, &req);

    let root = outcome.root.clone().expect("a root id");
    let step_id = outcome.steps[0].id.clone().expect("a step id");
    assert_eq!(
        outcome.steps[0].title,
        "First line\nSecond line — café 日本語"
    );
    let issues = shown(&data, &[root, step_id]);
    assert_eq!(issues[0].description.as_deref(), Some("Ünïcode 日本語"));
    assert_eq!(issues[1].title, "First line\nSecond line — café 日本語");
}

#[test]
fn pour_a_step_without_type_or_priority_gets_task_and_2() {
    let data = fresh("mol-pour-defaults");
    let path = write_formula(&data, "demo", &demo());
    let outcome = pour(&data, &request("demo", &path, &[("topic", "x")]));

    let issues = shown(&data, &step_ids(&outcome));
    for issue in &issues {
        assert_eq!(issue.type_, "task");
        assert_eq!(issue.priority, 2);
    }
}

#[test]
fn pour_keeps_an_explicit_step_type_and_priority() {
    let data = fresh("mol-pour-step-type");
    let text = r#"
formula = "typed"

[[steps]]
id = "only"
title = "Only"
type = "bug"
priority = 0
"#;
    let path = write_formula(&data, "typed", text);
    let outcome = pour(&data, &request("typed", &path, &[]));

    let issues = shown(&data, &step_ids(&outcome));
    assert_eq!(issues.len(), 1, "one step: {issues:?}");
    assert_eq!(
        issues[0].type_, "bug",
        "the step's own type reaches the note"
    );
    assert_eq!(issues[0].priority, 0, "and its priority");

    let root = outcome.root.clone().expect("a root id");
    let root_issue = shown(&data, &[root]).remove(0);
    assert_eq!(root_issue.type_, MOLECULE_TYPE, "the root keeps its type");
    assert_eq!(root_issue.priority, 2, "and the default priority");
}

#[test]
fn pour_without_version_or_description_leaves_them_out() {
    let data = fresh("mol-pour-absent");
    let text = r#"
formula = "bare"

[[steps]]
id = "only"
title = "Only"
"#;
    let path = write_formula(&data, "bare", text);
    let outcome = pour(&data, &request("bare", &path, &[]));
    let root = outcome.root.clone().expect("a root id");
    let mut all_ids = vec![root];
    all_ids.extend(step_ids(&outcome));
    let issues = shown(&data, &all_ids);

    // No `version` in the formula: only `mol.formula` in the metadata.
    for issue in &issues {
        assert_eq!(
            issue.metadata,
            BTreeMap::from([("mol.formula".to_string(), "bare".to_string())]),
            "no mol.formula_version is written without a version: {issue:?}"
        );
    }
    // No `description` in the formula: the root has none.
    let root_issue = &issues[0];
    assert!(
        root_issue
            .description
            .as_deref()
            .map(str::is_empty)
            .unwrap_or(true),
        "no formula description leaves the root's empty: {:?}",
        root_issue.description
    );
}

#[test]
fn pour_uses_the_store_prefix() {
    let data = fresh("mol-pour-prefix");
    let path = write_formula(&data, "demo", &demo());
    let outcome =
        pour_with(&data, "team", &request("demo", &path, &[("topic", "x")])).expect("pour");

    let root = outcome.root.clone().expect("a root id");
    assert!(root.starts_with("team-"), "root id {root:?}");
    for (index, id) in step_ids(&outcome).iter().enumerate() {
        assert_eq!(id, &format!("{root}.{}", index + 1));
    }
}

#[test]
fn pour_in_a_pi_rex_store_mints_dotted_ids_that_parse() {
    let data = fresh("mol-pour-pi-rex");
    let path = write_formula(&data, "demo", &demo());
    let outcome =
        pour_with(&data, "pi-rex", &request("demo", &path, &[("topic", "x")])).expect("pour");

    let root = outcome.root.clone().expect("a root id");
    let root_shape = parse_id(&root).expect("the root id parses");
    assert_eq!(root_shape.kind, IdKind::Issue);
    assert_eq!(root_shape.prefix, "pi-rex");
    assert_eq!(root_shape.child, None);

    for (index, id) in step_ids(&outcome).iter().enumerate() {
        let child = format!(".{}", index + 1);
        assert!(id.starts_with("pi-rex-"), "step id {id:?}");
        assert_eq!(id, &format!("{root}{child}"));
        let shape = parse_id(id).expect("the step id parses");
        assert_eq!(shape.kind, IdKind::Issue);
        assert_eq!(shape.prefix, "pi-rex");
        assert_eq!(shape.hash, root_shape.hash);
        assert_eq!(shape.child, Some(child.as_str()));
    }
}

#[test]
fn pour_refuses_a_formula_step_with_a_blank_title() {
    let data = fresh("mol-pour-blank-title");
    let text = r#"
formula = "blank"

[[steps]]
id = "a"
title = "   "
"#;
    let path = write_formula(&data, "blank", text);
    let err = pour_with(&data, "rbd", &request("blank", &path, &[]))
        .expect_err("a blank step title is refused");

    assert_eq!(err.exit_code(), 6, "got {err:?}");
    assert!(
        err.message().contains("\"a\"") && err.message().contains("title"),
        "message {:?} should name the step and the title",
        err.message()
    );
    assert_eq!(issue_count(&data), 0);
    assert!(issue_notes(&data).is_empty());
}

#[test]
fn pour_refuses_a_title_that_resolves_to_an_unset_variable() {
    let data = fresh("mol-pour-empty-title");
    let text = r#"
formula = "empty"

[vars.topic]

[[steps]]
id = "a"
title = "{{topic}}"
"#;
    let path = write_formula(&data, "empty", text);
    let err = pour_with(&data, "rbd", &request("empty", &path, &[]))
        .expect_err("a title that resolves empty is refused");

    assert_eq!(err.exit_code(), 6, "got {err:?}");
    assert!(
        err.message().contains("title must not be empty"),
        "message {:?} should refuse the empty title",
        err.message()
    );
    assert_eq!(issue_count(&data), 0);
    assert!(issue_notes(&data).is_empty());
}

#[test]
fn pour_creates_a_timer_gate_with_its_timeout() {
    let data = fresh("mol-pour-timer-gate");
    let text = r#"
formula = "demo"

[[steps]]
id = "wait"
title = "Wait"

[steps.gate]
type = "timer"
timeout = "30m"
"#;
    let path = write_formula(&data, "demo", text);
    let outcome = pour(&data, &request("demo", &path, &[]));
    let step_id = outcome.steps[0].id.clone().expect("the step has an id");
    assert_eq!(outcome.steps[0].key, "wait");

    let gates = with_store_read(&data, |conn| list_gates(conn, None, false)).expect("gates");
    assert_eq!(gates.len(), 1);
    let gate = &gates[0];
    assert_eq!(gate.issue, step_id);
    assert_eq!(gate.type_, "timer");
    assert_eq!(gate.timeout.as_deref(), Some("30m"));
    assert_eq!(gate.await_id, None);
    assert_eq!(gate.state, "pending");
    assert_eq!(outcome.steps[0].gate_id.as_deref(), Some(gate.id.as_str()));
}

#[test]
fn pour_creates_a_gh_run_gate_with_its_await_id() {
    let data = fresh("mol-pour-gh-run-gate");
    let text = r#"
formula = "demo"

[[steps]]
id = "watch"
title = "Watch"

[steps.gate]
type = "gh:run"
await_id = "1700000"
"#;
    let path = write_formula(&data, "demo", text);
    let outcome = pour(&data, &request("demo", &path, &[]));
    let step_id = outcome.steps[0].id.clone().expect("the step has an id");
    assert_eq!(outcome.steps[0].key, "watch");

    let gates = with_store_read(&data, |conn| list_gates(conn, None, false)).expect("gates");
    assert_eq!(gates.len(), 1);
    let gate = &gates[0];
    assert_eq!(gate.issue, step_id);
    assert_eq!(gate.type_, "gh:run");
    assert_eq!(gate.await_id.as_deref(), Some("1700000"));
    assert_eq!(gate.timeout, None);
    assert_eq!(gate.state, "pending");
    assert_eq!(outcome.steps[0].gate_id.as_deref(), Some(gate.id.as_str()));
}
