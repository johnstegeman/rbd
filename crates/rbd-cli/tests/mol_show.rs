//! CLI integration tests for `rbd mol show` (spec: molecules-and-formulas,
//! "Reads → `mol show`").

mod common;

use std::path::{Path, PathBuf};

use common::{create_issue, ok_json, run_as, Fixture};

/// A fresh local-only store (prefix `rbd`) at `ws/.rbd`; returns the fixture
/// and `ws`, the working directory the store resolves from.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    let cwd = f.path("ws");
    f.mkdir("ws").expect("create the working directory");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

/// The formula the tests pour: three steps, a gate on the last and two
/// `needs` links.
const FORMULA: &str = r#"
formula = "demo"

[[steps]]
id = "a"
title = "A"

[[steps]]
id = "b"
title = "B"
needs = ["a"]

[[steps]]
id = "c"
title = "C"
needs = ["b"]

[steps.gate]
type = "human"
"#;

/// Write the fixture formula and return its absolute path.
fn formula_file(f: &Fixture) -> String {
    f.write("formulas/demo.formula.toml", FORMULA)
        .expect("write the formula");
    f.path("formulas/demo.formula.toml")
        .to_str()
        .expect("the formula path is UTF-8")
        .to_string()
}

/// Pour `demo` and return its root id.
fn pour(f: &Fixture, cwd: &Path) -> String {
    let file = formula_file(f);
    let body = ok_json(f, cwd, &["mol", "pour", "demo", "--file", &file]);
    body["data"]["root"]
        .as_str()
        .expect("the poured root id")
        .to_string()
}

#[test]
fn show_json_returns_the_molecule_shape() {
    let (f, cwd) = store("mol-show-json");
    let root = pour(&f, &cwd);
    let body = ok_json(&f, &cwd, &["mol", "show", &root]);
    assert_eq!(body["ok"], true);
    let data = &body["data"];
    assert_eq!(data["root"]["id"], root);
    assert_eq!(data["root"]["type"], "molecule");
    assert_eq!(data["root"]["title"], "demo");

    let steps = data["steps"].as_array().expect("steps is an array");
    assert_eq!(steps.len(), 3, "three steps: {steps:?}");
    assert_eq!(steps[0]["id"], format!("{root}.1"));
    assert_eq!(steps[0]["needs"], serde_json::json!([]));
    assert!(
        steps[0]["gate"].is_null(),
        "a carries no gate: {}",
        steps[0]
    );
    assert_eq!(steps[1]["id"], format!("{root}.2"));
    assert_eq!(steps[1]["needs"], serde_json::json!(["a"]));
    assert!(
        steps[1]["gate"].is_null(),
        "b carries no gate: {}",
        steps[1]
    );
    assert_eq!(steps[2]["id"], format!("{root}.3"));
    assert_eq!(steps[2]["needs"], serde_json::json!(["b"]));
    assert_eq!(steps[2]["gate"]["state"], "pending");
    assert!(
        steps[2]["gate"]["id"]
            .as_str()
            .expect("the gate id")
            .starts_with("gate-"),
        "gate: {}",
        steps[2]["gate"]
    );
    assert_eq!(data["progress"], serde_json::json!({"done": 0, "total": 3}));

    // A step id resolves to the same molecule.
    let from_step = ok_json(&f, &cwd, &["mol", "show", &format!("{root}.2")]);
    assert_eq!(from_step["data"], body["data"]);

    // A closed step stays listed and counts in progress.
    run_as(&f, &cwd, &["close", &format!("{root}.1")], "ada").ok();
    let after = ok_json(&f, &cwd, &["mol", "show", &root]);
    assert_eq!(
        after["data"]["progress"],
        serde_json::json!({"done": 1, "total": 3})
    );
    assert_eq!(after["data"]["steps"].as_array().expect("steps").len(), 3);
    assert_eq!(after["data"]["steps"][0]["status"], "closed");
}

#[test]
fn show_text_prints_one_line_per_step_and_progress() {
    let (f, cwd) = store("mol-show-text");
    let root = pour(&f, &cwd);
    let run = run_as(&f, &cwd, &["mol", "show", &root], "ada");
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines,
        vec![
            format!("{root}.1 [open] A"),
            format!("{root}.2 [open] B"),
            format!("{root}.3 [open] C [gate: pending]"),
            "progress 0/3".to_string(),
        ]
    );
}

#[test]
fn show_missing_id_is_exit_3_and_a_plain_issue_is_exit_6() {
    let (f, cwd) = store("mol-show-errors");
    let missing = run_as(&f, &cwd, &["--json", "mol", "show", "nope"], "ada");
    missing.failed(3);
    assert_eq!(missing.json()["error"]["code"], "not_found");

    let plain = create_issue(&f, &cwd, "Plain", "ada");
    let refused = run_as(&f, &cwd, &["--json", "mol", "show", &plain], "ada");
    refused.failed(6);
    let body = refused.json();
    assert_eq!(body["error"]["code"], "validation");
    assert!(
        body["error"]["message"]
            .as_str()
            .expect("a message")
            .contains(&plain),
        "the message names the issue: {body}"
    );
}
