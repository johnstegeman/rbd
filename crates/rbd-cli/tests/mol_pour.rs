//! CLI integration tests for `rbd mol pour` (spec: molecules-and-formulas,
//! "Pour").

mod common;

use std::path::PathBuf;

use common::{list_all, ok_json, run_as, Fixture};

/// A fresh local-only store (prefix `rbd`) at `ws/.rbd`; returns the fixture
/// and `ws`, the working directory the store resolves from.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    let cwd = f.path("ws");
    f.mkdir("ws").expect("create the working directory");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

/// The formula the tests pour: three steps, a gate on the last and one
/// required variable.
const FORMULA: &str = r#"
formula = "demo"
description = "Demo of {{topic}}"
version = 2

[vars.topic]
required = true

[[steps]]
id = "a"
title = "A"

[[steps]]
id = "b"
title = "B"
needs = ["a"]

[[steps]]
id = "c"
title = "C {{topic}}"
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

#[test]
fn pour_json_returns_root_and_steps() {
    let (f, cwd) = store("mol-pour-json");
    let file = formula_file(&f);
    let body = ok_json(
        &f,
        &cwd,
        &[
            "mol",
            "pour",
            "demo",
            "--file",
            &file,
            "--var",
            "topic=widgets",
        ],
    );
    assert_eq!(body["ok"], true);
    let data = &body["data"];
    let root = data["root"].as_str().expect("root is a string");
    assert_eq!(data["formula"], "demo");
    let steps = data["steps"].as_array().expect("steps is an array");
    assert_eq!(steps.len(), 3, "three steps: {steps:?}");
    assert_eq!(steps[0]["key"], "a");
    assert_eq!(steps[0]["id"], format!("{root}.1"));
    assert_eq!(steps[0]["title"], "A");
    assert!(steps[0]["gate_id"].is_null(), "no gate: {}", steps[0]);
    assert_eq!(steps[1]["key"], "b");
    assert_eq!(steps[1]["id"], format!("{root}.2"));
    assert_eq!(steps[1]["title"], "B");
    assert!(steps[1]["gate_id"].is_null(), "no gate: {}", steps[1]);
    assert_eq!(steps[2]["key"], "c");
    assert_eq!(steps[2]["id"], format!("{root}.3"));
    assert_eq!(steps[2]["title"], "C widgets");
    assert!(
        steps[2]["gate_id"]
            .as_str()
            .expect("the gated step has a gate id")
            .starts_with("gate-"),
        "gate id: {}",
        steps[2]["gate_id"]
    );
}

#[test]
fn pour_text_ends_with_the_root_id() {
    let (f, cwd) = store("mol-pour-text");
    let file = formula_file(&f);
    let run = run_as(
        &f,
        &cwd,
        &[
            "mol",
            "pour",
            "demo",
            "--file",
            &file,
            "--var",
            "topic=widgets",
        ],
        "ada",
    );
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(lines.len(), 4, "three steps then the root: {lines:?}");
    let root = *lines.last().expect("a last line");
    // `<prefix>-<base36>` with the fixture store's `rbd` prefix.
    let hash = root.strip_prefix("rbd-").unwrap_or_else(|| {
        panic!("the last line is the root id `rbd-<base36>`, got {root:?}");
    });
    assert!(
        !hash.is_empty()
            && hash
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit()),
        "the root id's hash is lowercase base 36, got {root:?}"
    );
    assert_eq!(lines[0], format!("a {root}.1 A"));
    assert_eq!(lines[1], format!("b {root}.2 B"));
    assert_eq!(lines[2], format!("c {root}.3 C widgets"));

    let shown = ok_json(&f, &cwd, &["show", root]);
    assert_eq!(shown["data"]["type"], "molecule");
    assert_eq!(shown["data"]["title"], "demo");
}

#[test]
fn dry_run_writes_nothing_and_prints_dry_run_lines() {
    let (f, cwd) = store("mol-pour-dry-run");
    let file = formula_file(&f);
    let before = list_all(&f, &cwd);
    assert_eq!(before.as_array().map(Vec::len), Some(0));
    let run = run_as(
        &f,
        &cwd,
        &[
            "mol",
            "pour",
            "demo",
            "--file",
            &file,
            "--var",
            "topic=widgets",
            "--dry-run",
        ],
        "ada",
    );
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines,
        vec![
            "a (dry run) A",
            "b (dry run) B",
            "c (dry run) C widgets",
            "(dry run)",
        ]
    );
    assert_eq!(list_all(&f, &cwd), before, "a dry run writes no note");
}

#[test]
fn dry_run_json_nulls_every_id() {
    let (f, cwd) = store("mol-pour-dry-run-json");
    let file = formula_file(&f);
    let body = ok_json(
        &f,
        &cwd,
        &[
            "mol",
            "pour",
            "demo",
            "--file",
            &file,
            "--var",
            "topic=widgets",
            "--dry-run",
        ],
    );
    let data = &body["data"];
    assert!(data["root"].is_null(), "root is null on a dry run: {data}");
    assert_eq!(data["formula"], "demo");
    let steps = data["steps"].as_array().expect("steps is an array");
    assert_eq!(steps.len(), 3, "three steps: {steps:?}");
    for step in steps {
        assert!(step["id"].is_null(), "every step id is null: {step}");
        assert!(step["gate_id"].is_null(), "no gate is minted: {step}");
        assert!(step["key"].is_string(), "{step}");
        assert!(step["title"].is_string(), "{step}");
    }
    assert_eq!(steps[2]["title"], "C widgets");
}

#[test]
fn var_without_equals_is_exit_2() {
    let (f, cwd) = store("mol-pour-var-usage");
    let file = formula_file(&f);
    let run = run_as(
        &f,
        &cwd,
        &["mol", "pour", "demo", "--file", &file, "--var", "topic"],
        "ada",
    );
    run.failed(2);
    assert!(
        run.error_message().contains("--var"),
        "the message names --var: {:?}",
        run.stderr
    );
}

#[test]
fn a_missing_required_var_is_exit_6() {
    let (f, cwd) = store("mol-pour-missing-var");
    let file = formula_file(&f);
    let run = run_as(
        &f,
        &cwd,
        &["--json", "mol", "pour", "demo", "--file", &file],
        "ada",
    );
    run.failed(6);
    let body = run.json();
    assert_eq!(body["error"]["code"], "validation");
    assert!(
        body["error"]["message"]
            .as_str()
            .expect("a message")
            .contains("topic"),
        "the message names the missing variable: {body}"
    );
}

#[test]
fn unique_label_refusal_is_exit_4_molecule_exists() {
    let (f, cwd) = store("mol-pour-unique-label");
    let file = formula_file(&f);
    let args = [
        "mol",
        "pour",
        "demo",
        "--file",
        &file,
        "--var",
        "topic=widgets",
        "--unique-label",
        "ws:k",
    ];
    let first = ok_json(&f, &cwd, &args);
    let root = first["data"]["root"]
        .as_str()
        .expect("the first pour's root id")
        .to_string();
    // `--unique-label L` also labels the new molecule with `L` (ruling 2).
    let shown = ok_json(&f, &cwd, &["show", &root]);
    let labels = shown["data"]["labels"]
        .as_array()
        .expect("labels is an array");
    assert!(
        labels.iter().any(|label| label == "ws:k"),
        "the root carries ws:k: {labels:?}"
    );

    let mut json_args = vec!["--json"];
    json_args.extend_from_slice(&args);
    let second = run_as(&f, &cwd, &json_args, "ada");
    second.failed(4);
    let body = second.json();
    assert_eq!(body["error"]["code"], "molecule_exists");
    assert_eq!(body["error"]["details"]["existing"][0]["root"], root);
    assert!(
        body["error"]["message"]
            .as_str()
            .expect("a message")
            .contains(&root),
        "the message names the existing root: {body}"
    );
}

#[test]
fn a_formula_name_that_leaves_the_search_path_is_exit_2_and_writes_nothing() {
    let (f, cwd) = store("mol-pour-name");
    // A formula that a traversal name would find if the name were joined
    // blindly: `<ws>/escape.formula.toml` sits one level above the search dir.
    f.write("escape.formula.toml", FORMULA)
        .expect("write the escape formula");
    let search_dir = f.path("formulas");
    f.write("formulas/demo.formula.toml", FORMULA)
        .expect("write the fixture formula");
    let before = list_all(&f, &cwd);
    assert_eq!(before.as_array().map(Vec::len), Some(0));

    for name in ["../escape", "a/b", "..", ""] {
        let run = run_as(
            &f,
            &cwd,
            &["--json", "mol", "pour", name, "--var", "topic=widgets"],
            "ada",
        );
        run.failed(2);
        let body = run.json();
        assert_eq!(
            body["error"]["code"], "usage",
            "{name:?} should be a usage error: {body}"
        );
        assert!(
            body["error"]["message"]
                .as_str()
                .expect("a message")
                .contains("formula name"),
            "{name:?}: the message names the formula name: {body}"
        );
        assert_eq!(list_all(&f, &cwd), before, "{name:?} writes no note");
    }

    // The same name with `--file`: the name is part of the request and is
    // still refused (exit 2), and nothing is written.
    let file = search_dir.join("demo.formula.toml");
    let file = file.to_str().expect("the fixture path is UTF-8");
    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "mol",
            "pour",
            "../escape",
            "--file",
            file,
            "--var",
            "topic=widgets",
            "--dry-run",
        ],
        "ada",
    );
    run.failed(2);
    assert_eq!(
        run.json()["error"]["code"],
        "usage",
        "a dry run with a bad name is still exit 2: {}",
        run.stdout
    );
    assert_eq!(list_all(&f, &cwd), before, "nothing is written");
}
