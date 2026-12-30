//! CLI integration tests for `rbd mol current` (spec: molecules-and-formulas,
//! "Reads → `mol current`").

mod common;

use std::path::{Path, PathBuf};

use common::{ok_json, run_as, Fixture};

/// A fresh local-only store (prefix `rbd`) at `ws/.rbd`; returns the fixture
/// and `ws`, the working directory the store resolves from.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    let cwd = f.path("ws");
    f.mkdir("ws").expect("create the working directory");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

/// The formula the short tests pour: two steps, `a` then `b`.
const FORMULA: &str = r#"
formula = "demo"

[[steps]]
id = "a"
title = "A"

[[steps]]
id = "b"
title = "B"
needs = ["a"]
"#;

/// The real superpowers workflow: 12 steps and 3 human gates.
fn superpowers_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/formulas/superpowers-workflow.formula.toml")
}

/// Write the short formula and pour it, returning the root id.
fn pour(f: &Fixture, cwd: &Path) -> String {
    f.write("formulas/demo.formula.toml", FORMULA)
        .expect("write the formula");
    let file = f
        .path("formulas/demo.formula.toml")
        .to_str()
        .expect("the formula path is UTF-8")
        .to_string();
    let body = ok_json(f, cwd, &["mol", "pour", "demo", "--file", &file]);
    body["data"]["root"]
        .as_str()
        .expect("the poured root id")
        .to_string()
}

#[test]
fn current_json_is_a_one_element_array_of_the_frame() {
    let (f, cwd) = store("mol-current-json");
    let root = pour(&f, &cwd);
    let body = ok_json(&f, &cwd, &["mol", "current"]);
    assert_eq!(body["ok"], true);
    let frames = body["data"].as_array().expect("data is an array");
    assert_eq!(frames.len(), 1, "one frame: {frames:?}");
    let frame = &frames[0];
    assert_eq!(frame["molecule_id"], root.as_str());
    assert_eq!(frame["molecule_title"], "demo");
    assert_eq!(frame["current_step"]["id"], format!("{root}.1"));
    assert_eq!(frame["next_step"]["id"], format!("{root}.2"));
    assert_eq!(frame["completed"], 0);
    assert_eq!(frame["total"], 2);
    let steps = frame["steps"].as_array().expect("steps is an array");
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["status"], "ready");
    assert_eq!(steps[1]["status"], "blocked");
    assert_eq!(steps[0]["is_current"], false);
    assert!(steps[0]["gate"].is_null(), "{}", steps[0]);
    assert!(
        frame["current_step"].get("issue_type").is_none(),
        "no issue_type alias: {}",
        frame["current_step"]
    );
    assert!(frame["current_step"]["created_at"].is_string());

    // The explicit root, and a step id, give the same frame.
    let named = ok_json(&f, &cwd, &["mol", "current", &root]);
    assert_eq!(named["data"], body["data"]);
    let from_step = ok_json(&f, &cwd, &["mol", "current", &format!("{root}.2")]);
    assert_eq!(from_step["data"], body["data"]);
}

#[test]
fn current_text_prints_the_current_and_next_step() {
    let (f, cwd) = store("mol-current-text");
    let root = pour(&f, &cwd);
    let run = run_as(&f, &cwd, &["mol", "current"], "ada");
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines,
        vec![
            format!("molecule {root} demo"),
            "current: a".to_string(),
            "next: b".to_string(),
            "progress 0/2".to_string(),
            format!("* {root}.1 [ready] A"),
            format!("  {root}.2 [blocked] B"),
        ]
    );
}

#[test]
fn current_errors_when_the_store_has_no_unfinished_molecule() {
    let (f, cwd) = store("mol-current-none");
    let run = run_as(&f, &cwd, &["--json", "mol", "current"], "ada");
    run.failed(3);
    assert_eq!(run.json()["error"]["code"], "not_found");

    let missing = run_as(&f, &cwd, &["--json", "mol", "current", "nope"], "ada");
    missing.failed(3);
    assert_eq!(missing.json()["error"]["code"], "not_found");
}

#[test]
fn walking_the_superpowers_formula_walks_the_current_step() {
    let (f, cwd) = store("mol-current-superpowers");
    let file = superpowers_file();
    let body = ok_json(
        &f,
        &cwd,
        &[
            "mol",
            "pour",
            "superpowers-workflow",
            "--file",
            file.to_str().expect("the fixture path is UTF-8"),
            "--var",
            "topic=demo",
        ],
    );
    let root = body["data"]["root"]
        .as_str()
        .expect("the poured root id")
        .to_string();
    let steps = body["data"]["steps"]
        .as_array()
        .expect("steps is an array")
        .clone();
    assert_eq!(steps.len(), 12, "the fixture has 12 steps");

    for (index, step) in steps.iter().enumerate() {
        let id = step["id"].as_str().expect("a step id").to_string();
        let key = step["key"].as_str().expect("a step key").to_string();
        let gate_id = step["gate_id"].as_str().map(str::to_string);

        let frame = ok_json(&f, &cwd, &["mol", "current"])["data"][0].clone();
        assert_eq!(frame["molecule_id"], root.as_str());
        assert_eq!(
            frame["current_step"]["id"],
            id.as_str(),
            "step {index} ({key}) is the current step: {frame}"
        );

        if let Some(gate_id) = &gate_id {
            let gate = frame["steps"]
                .as_array()
                .expect("steps")
                .iter()
                .find(|entry| entry["issue"]["id"] == id.as_str())
                .expect("the gated step is listed")
                .clone();
            assert_eq!(gate["status"], "blocked", "{gate}");
            assert_eq!(gate["gate"]["id"], gate_id.as_str(), "{gate}");
            assert_eq!(gate["gate"]["state"], "pending", "{gate}");

            // The close guard refuses while the gate is pending, naming it.
            let refused = run_as(&f, &cwd, &["--json", "close", &id], "ada");
            refused.failed(4);
            let value = refused.json();
            assert_eq!(value["error"]["code"], "blocked", "{value}");
            assert!(
                value["error"]["message"]
                    .as_str()
                    .expect("a message")
                    .contains(gate_id),
                "the refusal names the gate: {value}"
            );

            let resolved = run_as(&f, &cwd, &["gate", "resolve", gate_id], "ada");
            resolved.ok();

            // The step stays current with the gate passed.
            let after_gate = ok_json(&f, &cwd, &["mol", "current"])["data"][0].clone();
            assert_eq!(after_gate["current_step"]["id"], id.as_str());
        }

        run_as(&f, &cwd, &["claim", &id], "ada").ok();
        let claimed = ok_json(&f, &cwd, &["mol", "current"])["data"][0].clone();
        let entry = claimed["steps"]
            .as_array()
            .expect("steps")
            .iter()
            .find(|entry| entry["issue"]["id"] == id.as_str())
            .expect("the claimed step is listed")
            .clone();
        assert_eq!(entry["status"], "current", "{entry}");
        assert_eq!(entry["is_current"], true, "{entry}");

        run_as(&f, &cwd, &["close", &id], "ada").ok();
        let closed = ok_json(&f, &cwd, &["mol", "current"])["data"][0].clone();
        assert_eq!(closed["completed"], index + 1, "{closed}");
    }

    let finished = ok_json(&f, &cwd, &["mol", "current"])["data"][0].clone();
    assert!(finished["current_step"].is_null(), "{finished}");
    assert!(finished["next_step"].is_null(), "{finished}");
    assert_eq!(finished["completed"], 12, "{finished}");
    assert_eq!(finished["total"], 12, "{finished}");

    // The root is still open: the molecule is still the unfinished one.
    let root_show = ok_json(&f, &cwd, &["show", &root]);
    assert_eq!(root_show["data"]["status"], "open");
    let by_none = ok_json(&f, &cwd, &["mol", "current"])["data"][0].clone();
    assert_eq!(by_none["molecule_id"], root.as_str());
}
