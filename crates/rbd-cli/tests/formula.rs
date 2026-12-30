//! CLI integration tests for `rbd formula list` (spec: molecules-and-formulas,
//! "Search and `formula list`").

use std::path::{Path, PathBuf};

mod common;

use common::{run_as_env, Fixture};

/// A fresh store at `ws/.rbd`; returns the fixture and `ws`, the working
/// directory the store resolves from.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.store("ws/.rbd").expect("store");
    let cwd = f.path("ws");
    (f, cwd)
}

/// The repository's formula fixtures directory, absolute.
fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/formulas")
}

/// One `RBD_FORMULA_PATH` entry, as the env pairs the harness takes.
fn formula_path(dir: &Path) -> Vec<(String, String)> {
    vec![("RBD_FORMULA_PATH".to_string(), dir.display().to_string())]
}

/// A minimal valid formula with one step.
fn demo() -> String {
    r#"
formula = "demo"
description = "Demo formula"
version = 1

[[steps]]
id = "only"
title = "Only step"
"#
    .to_string()
}

#[test]
fn formula_list_text_prints_name_version_and_source() {
    let (f, cwd) = store("formula-list-text");
    let dir = fixtures_dir();
    let run = run_as_env(&f, &cwd, &["formula", "list"], "ada", &formula_path(&dir));
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines,
        vec![format!("superpowers-workflow\t3\t{}", dir.display())]
    );
}

#[test]
fn formula_list_json_returns_the_rows() {
    let (f, cwd) = store("formula-list-json");
    let dir = fixtures_dir();
    let run = run_as_env(
        &f,
        &cwd,
        &["--json", "formula", "list"],
        "ada",
        &formula_path(&dir),
    );
    run.ok();
    let body = run.json();
    assert_eq!(body["ok"], true);
    let data = body["data"].as_array().expect("data is an array");
    assert_eq!(data.len(), 1, "one row: {data:?}");
    assert_eq!(data[0]["name"], "superpowers-workflow");
    assert_eq!(data[0]["version"], "3");
    assert_eq!(data[0]["shadowed"], false);
    assert_eq!(data[0]["source"], dir.display().to_string());
    assert!(
        data[0]["description"]
            .as_str()
            .expect("the fixture has a description")
            .starts_with("Brainstorm"),
        "description: {:?}",
        data[0]["description"]
    );
}

#[test]
fn formula_list_with_an_empty_path_lists_nothing() {
    let (f, cwd) = store("formula-list-empty");
    let empty = vec![("RBD_FORMULA_PATH".to_string(), String::new())];

    let run = run_as_env(&f, &cwd, &["--json", "formula", "list"], "ada", &empty);
    run.ok();
    let body = run.json();
    assert_eq!(body["data"].as_array().map(Vec::len), Some(0), "{body}");

    let run = run_as_env(&f, &cwd, &["formula", "list"], "ada", &empty);
    run.ok();
    assert_eq!(run.stdout, "", "the text form prints one line per hit only");
}

#[test]
fn formula_list_marks_a_shadowed_hit() {
    let (f, cwd) = store("formula-list-shadow");
    let env_dir = f.path("formulas-env");
    f.write("formulas-env/demo.formula.toml", &demo())
        .expect("write the env formula");
    f.write("ws/.rbd/formulas/demo.formula.toml", &demo())
        .expect("write the store formula");

    // The env dir's copy shadows the store dir's copy: the env dir comes first
    // on the search path, so the store row is the second, shadowed one.
    let run = run_as_env(
        &f,
        &cwd,
        &["formula", "list"],
        "ada",
        &formula_path(&env_dir),
    );
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    let store_dir = cwd.join(".rbd").join("formulas");
    assert_eq!(
        lines,
        vec![
            format!("demo\t1\t{}", env_dir.display()),
            format!("demo\t1\t{} (shadowed)", store_dir.display()),
        ]
    );

    let run = run_as_env(
        &f,
        &cwd,
        &["--json", "formula", "list"],
        "ada",
        &formula_path(&env_dir),
    );
    run.ok();
    let body = run.json();
    let data = body["data"].as_array().expect("data is an array");
    let shadowed: Vec<bool> = data
        .iter()
        .map(|row| row["shadowed"].as_bool().expect("shadowed is a bool"))
        .collect();
    assert_eq!(shadowed, vec![false, true]);
}

#[test]
fn formula_list_lists_a_broken_file_and_exits_0() {
    let (f, cwd) = store("formula-list-broken");
    let env_dir = f.path("formulas-env");
    f.write(
        "formulas-env/broken.formula.toml",
        "formula = \"broken\"\nnot_a_key = 1\n\n[[steps]]\nid = \"only\"\ntitle = \"Only\"\n",
    )
    .expect("write the broken formula");

    let run = run_as_env(
        &f,
        &cwd,
        &["formula", "list"],
        "ada",
        &formula_path(&env_dir),
    );
    run.ok();
    assert_eq!(
        run.stdout.trim_end(),
        format!("broken\t--\t{}", env_dir.display())
    );

    let run = run_as_env(
        &f,
        &cwd,
        &["--json", "formula", "list"],
        "ada",
        &formula_path(&env_dir),
    );
    run.ok();
    let body = run.json();
    let row = &body["data"][0];
    assert_eq!(row["name"], "broken");
    assert!(row["description"].is_null(), "description: {row}");
    assert!(row["version"].is_null(), "version: {row}");
    assert_eq!(row["shadowed"], false);
}
