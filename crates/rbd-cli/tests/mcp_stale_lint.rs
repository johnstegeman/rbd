//! MCP integration tests for `stale` and `lint` (ADR 0019): both are read-only
//! tools behind `discover_tools`, their schemas carry the documented
//! parameters, and the results match the CLI's `--json` data.

mod common;

use std::path::{Path, PathBuf};

use common::{call, connect, data, run_as, Fixture};
use serde_json::{json, Value};

/// A fresh local-only store at `ws/.rbd` (prefix `rbd`), initialised as `ada`.
fn store(f: &Fixture) -> PathBuf {
    let cwd = f.path("ws");
    f.mkdir("ws").expect("mkdir ws");
    run_as(f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada");
    cwd
}

/// Create one issue through the CLI and return its id.
fn create(f: &Fixture, cwd: &Path, args: &[&str]) -> String {
    let mut all = vec!["create"];
    all.extend_from_slice(args);
    let run = run_as(f, cwd, &all, "ada");
    assert_eq!(run.code, 0, "{}", run.stderr);
    run.stdout.trim().to_string()
}

/// Rewrite one note's `updated_at`.
fn set_updated_at(data: &Path, id: &str, value: &str) {
    let path = data.join("Issue").join(format!("{id}.md"));
    let text = std::fs::read_to_string(&path).expect("read the note");
    let rewritten: String = text
        .lines()
        .map(|line| {
            if line.starts_with("updated_at:") {
                format!("updated_at: {value}\n")
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    std::fs::write(&path, rewritten).expect("write the note");
}

#[tokio::test]
async fn discover_tools_lists_stale_and_lint_with_their_parameters() {
    let f = Fixture::new("mcp-stale-lint-discover").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;

    let all = data(&call(&client, "discover_tools", json!({})).await);
    let listed = all["value"].as_array().expect("discover_tools value");
    for name in ["stale", "lint"] {
        let entry = listed
            .iter()
            .find(|entry| entry["name"] == json!(name))
            .unwrap_or_else(|| panic!("discover_tools does not list {name}: {listed:?}"));
        assert!(
            !entry["summary"].as_str().expect("summary").is_empty(),
            "{entry}"
        );
    }

    let stale = data(&call(&client, "get_tool_info", json!({"name": "stale"})).await);
    let properties = stale["input_schema"]["properties"]
        .as_object()
        .expect("stale properties");
    for key in ["days", "status", "limit", "label", "label_any"] {
        assert!(
            properties.contains_key(key),
            "stale is missing {key}: {stale}"
        );
    }

    let lint = data(&call(&client, "get_tool_info", json!({"name": "lint"})).await);
    let properties = lint["input_schema"]["properties"]
        .as_object()
        .expect("lint properties");
    for key in ["ids", "status", "type"] {
        assert!(
            properties.contains_key(key),
            "lint is missing {key}: {lint}"
        );
    }
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn stale_and_lint_return_the_cli_json_data() {
    let f = Fixture::new("mcp-stale-lint-call").expect("fixture");
    let cwd = store(&f);
    let old = create(&f, &cwd, &["old task", "--label", "x"]);
    let _fresh = create(&f, &cwd, &["fresh task"]);
    create(&f, &cwd, &["has acceptance", "--acceptance", "yes"]);
    set_updated_at(&f.path("ws/.rbd/data"), &old, "2026-01-01T00:00:00.000Z");
    let client = connect(&f, &cwd, &[]).await;

    let stale: Value = data(&call(&client, "stale", json!({"days": 30, "limit": 10})).await);
    assert_eq!(stale["days"], json!(30));
    assert_eq!(stale["limit"], json!(10));
    assert!(stale["status"].is_null(), "{stale}");
    assert_eq!(stale["total"], json!(1));
    let rows = stale["issues"].as_array().expect("issues");
    assert_eq!(rows[0]["id"], json!(old));
    assert_eq!(rows[0]["labels"], json!(["x"]));
    assert!(rows[0]["days_stale"].as_i64().expect("days_stale") > 100);

    // Label filters take the same grammar as the CLI: one string with commas.
    let none: Value = data(&call(&client, "stale", json!({"label": "x,y"})).await);
    assert_eq!(none["total"], json!(0));

    let lint: Value = data(&call(&client, "lint", json!({})).await);
    assert_eq!(lint["checked"], json!(3));
    assert_eq!(lint["issues"], json!(2));
    assert_eq!(lint["total"], json!(2));
    let results = lint["results"].as_array().expect("results");
    assert_eq!(results.len(), 2);
    for result in results {
        assert_eq!(result["missing"], json!(["acceptance"]));
        assert_eq!(result["warnings"], json!(1));
    }

    // An unknown id is a tool error (NotFound, exit 3 in the CLI).
    let failed = call(&client, "lint", json!({"ids": ["rbd-00000000"]})).await;
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    client.cancel().await.expect("cancel");
}
