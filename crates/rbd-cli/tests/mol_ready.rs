//! CLI integration tests for `rbd ready --mol` (spec: molecules-and-formulas,
//! "Reads → `ready --mol`").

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

/// The formula the tests pour: a three-step chain with a human gate on the
/// last step, so `a` is the only ready step at first.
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

/// Three steps with no `needs` between them: all three are ready at once.
const PARALLEL: &str = r#"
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
"#;

/// Write a formula file under the fixture and return its absolute path.
fn formula_file(f: &Fixture, name: &str, text: &str) -> String {
    let rel = format!("formulas/{name}.formula.toml");
    f.write(&rel, text).expect("write the formula");
    f.path(&rel)
        .to_str()
        .expect("the formula path is UTF-8")
        .to_string()
}

/// Pour `name` from `text` and return its root id.
fn pour(f: &Fixture, cwd: &Path, name: &str, text: &str) -> String {
    let file = formula_file(f, name, text);
    let body = ok_json(f, cwd, &["mol", "pour", name, "--file", &file]);
    body["data"]["root"]
        .as_str()
        .expect("the poured root id")
        .to_string()
}

#[test]
fn mol_json_returns_the_molecule_shape() {
    let (f, cwd) = store("mol-ready-json");
    let root = pour(&f, &cwd, "demo", FORMULA);
    let body = ok_json(&f, &cwd, &["ready", "--mol", &root]);
    assert_eq!(body["ok"], true);
    let data = &body["data"];
    assert_eq!(data["molecule_id"], root);
    assert_eq!(data["molecule_title"], "demo");
    assert_eq!(data["total_steps"], 3);
    assert_eq!(data["ready_steps"], 1);

    let steps = data["steps"].as_array().expect("steps is an array");
    assert_eq!(steps.len(), 1, "only the first step is ready: {steps:?}");
    let row = &steps[0];
    assert_eq!(row["id"], format!("{root}.1"));
    assert_eq!(row["title"], "A");
    assert_eq!(row["status"], "open");
    assert_eq!(row["type"], "task");
    assert_eq!(row["priority"], 2);
    assert_eq!(row["parent"], root);
    assert!(row["blocked_by"].is_array(), "blocked_by: {row}");
    assert!(row["labels"].is_array(), "labels: {row}");
    assert!(row["updated_at"].is_string(), "updated_at: {row}");
    assert!(row["assignee"].is_null(), "assignee: {row}");
    assert!(
        row.get("wisp").is_none(),
        "a wisp field is not printed: {row}"
    );

    // A step id resolves to the same molecule.
    let from_step = ok_json(&f, &cwd, &["ready", "--mol", &format!("{root}.2")]);
    assert_eq!(from_step["data"], body["data"]);
}

#[test]
fn mol_text_prints_a_header_then_the_ready_steps() {
    let (f, cwd) = store("mol-ready-text");
    let root = pour(&f, &cwd, "demo", FORMULA);
    let run = run_as(&f, &cwd, &["ready", "--mol", &root], "ada");
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines,
        vec![
            format!("molecule: {root} — demo · 1/3 ready"),
            // A poured step carries its `step:<id>` label, printed piped.
            format!("{root}.1 open p2 task [step:a] A"),
        ]
    );

    // Closing the first step moves the ready row along and leaves the header
    // counts alone (still 1 ready of 3).
    run_as(&f, &cwd, &["close", &format!("{root}.1")], "ada").ok();
    let after = run_as(&f, &cwd, &["ready", "--mol", &root], "ada");
    after.ok();
    let lines: Vec<&str> = after.stdout.lines().collect();
    assert_eq!(
        lines,
        vec![
            format!("molecule: {root} — demo · 1/3 ready"),
            format!("{root}.2 open p2 task [step:b] B"),
        ]
    );
}

#[test]
fn ready_without_mol_is_still_a_plain_array() {
    let (f, cwd) = store("mol-ready-plain");
    let plain = create_issue(&f, &cwd, "Plain", "ada");
    let body = ok_json(&f, &cwd, &["ready"]);
    let rows = body["data"].as_array().expect("a plain array of digests");
    assert_eq!(rows.len(), 1, "only the plain issue is ready: {rows:?}");
    assert_eq!(rows[0]["id"], plain);
}

#[test]
fn mol_limit_truncates_rows_not_the_ready_count() {
    let (f, cwd) = store("mol-ready-limit");
    let root = pour(&f, &cwd, "par", PARALLEL);
    let all = ok_json(&f, &cwd, &["ready", "--mol", &root]);
    assert_eq!(all["data"]["ready_steps"], 3);
    assert_eq!(all["data"]["steps"].as_array().expect("steps").len(), 3);

    let limited = ok_json(&f, &cwd, &["ready", "--mol", &root, "--limit", "1"]);
    assert_eq!(limited["data"]["ready_steps"], 3);
    assert_eq!(limited["data"]["total_steps"], 3);
    let rows = limited["data"]["steps"].as_array().expect("steps");
    assert_eq!(rows.len(), 1, "the rows are truncated: {rows:?}");
    assert_eq!(rows[0], all["data"]["steps"][0]);
}

#[test]
fn mol_label_filter_applies_and_errors_match_the_store_codes() {
    let (f, cwd) = store("mol-ready-filter");
    let root = pour(&f, &cwd, "demo", FORMULA);

    let none = ok_json(&f, &cwd, &["ready", "--mol", &root, "--label", "nope"]);
    assert_eq!(none["data"]["ready_steps"], 0);
    assert_eq!(none["data"]["total_steps"], 3);
    assert_eq!(none["data"]["steps"], serde_json::json!([]));

    let labelled = ok_json(&f, &cwd, &["ready", "--mol", &root, "--label", "step:a"]);
    assert_eq!(labelled["data"]["ready_steps"], 1);
    assert_eq!(labelled["data"]["steps"][0]["id"], format!("{root}.1"));

    // `--label-any` is keyed the same way: once the first step closes, the
    // second is the ready one and matches on its own `step:` label.
    run_as(&f, &cwd, &["close", &format!("{root}.1")], "ada").ok();
    let any = ok_json(
        &f,
        &cwd,
        &["ready", "--mol", &root, "--label-any", "step:b,step:nope"],
    );
    assert_eq!(any["data"]["ready_steps"], 1);
    assert_eq!(any["data"]["steps"][0]["id"], format!("{root}.2"));
    // `--include-wisps` is a no-op for `--mol`: a wisp carries no `PARENT_OF`
    // parent, so it is never a step of the molecule.
    let with_wisps = ok_json(&f, &cwd, &["ready", "--mol", &root, "--include-wisps"]);
    assert_eq!(with_wisps["data"]["steps"][0]["id"], format!("{root}.2"));

    let missing = run_as(&f, &cwd, &["--json", "ready", "--mol", "nope"], "ada");
    missing.failed(3);
    assert_eq!(missing.json()["error"]["code"], "not_found");

    let plain = create_issue(&f, &cwd, "Plain", "ada");
    let refused = run_as(&f, &cwd, &["--json", "ready", "--mol", &plain], "ada");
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
