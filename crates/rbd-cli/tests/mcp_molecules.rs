//! MCP integration tests for the molecule tools (`mol_pour`, `mol_show`,
//! `mol_current`, `formula_list`) and `ready`'s `mol` parameter (spec:
//! molecules-and-formulas, "MCP").

mod common;

use std::path::PathBuf;

use common::{call, connect, connect_env, data, Fixture, ACTOR_A};
use rmcp::service::{RoleClient, RunningService};
use serde_json::{json, Value};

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

/// A fresh local-only store (prefix `rbd`) at `ws/.rbd`; returns `ws`, the
/// working directory the store resolves from.
fn store(f: &Fixture) -> PathBuf {
    let cwd = f.path("ws");
    f.mkdir("ws").expect("mkdir ws");
    common::run_as(f, &cwd, &["init", "--local", "--prefix", "rbd"], ACTOR_A).ok();
    cwd
}

/// Write the fixture formula under `formulas/` and return that directory, so
/// the client can pass it as `RBD_FORMULA_PATH`.
fn formula_dir(f: &Fixture) -> String {
    f.write("formulas/demo.formula.toml", FORMULA)
        .expect("write the formula");
    f.path("formulas")
        .to_str()
        .expect("the formula path is UTF-8")
        .to_string()
}

/// Pour the fixture formula through MCP and return the root id.
async fn pour(client: &RunningService<RoleClient, ()>, extra: Value) -> String {
    let mut args = json!({"name": "demo", "var": {"topic": "widgets"}});
    if let (Some(target), Value::Object(extra)) = (args.as_object_mut(), extra) {
        for (key, value) in extra {
            target.insert(key, value);
        }
    }
    let poured = data(&call(client, "mol_pour", args).await);
    poured["root"].as_str().expect("root id").to_string()
}

#[tokio::test]
async fn discover_tools_lists_the_molecule_tools() {
    let f = Fixture::new("mcp-mol-discover").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;

    let all = data(&call(&client, "discover_tools", json!({})).await);
    let listed = all["value"].as_array().expect("discover_tools value");
    for name in ["mol_pour", "mol_show", "mol_current", "formula_list"] {
        let entry = listed
            .iter()
            .find(|entry| entry["name"] == json!(name))
            .unwrap_or_else(|| panic!("discover_tools does not list {name}: {listed:?}"));
        assert!(
            !entry["summary"].as_str().expect("summary").is_empty(),
            "{entry}"
        );
    }
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn get_tool_info_mol_pour_has_no_confirm() {
    let f = Fixture::new("mcp-mol-info").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;

    let info = data(&call(&client, "get_tool_info", json!({"name": "mol_pour"})).await);
    assert_eq!(info["name"], json!("mol_pour"));
    assert!(
        !info["description"]
            .as_str()
            .expect("description")
            .is_empty(),
        "{info}"
    );
    let properties = info["input_schema"]["properties"]
        .as_object()
        .expect("properties");
    assert!(
        !properties.contains_key("confirm"),
        "mol_pour is an ordinary write tool with no confirm field: {info}"
    );
    for key in ["name", "file", "var", "label", "unique_label", "dry_run"] {
        assert!(
            properties.contains_key(key),
            "mol_pour schema is missing {key}: {info}"
        );
    }
    assert_eq!(
        properties["var"]["additionalProperties"]["type"],
        json!("string"),
        "var is an object of string values: {info}"
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn mol_pour_then_mol_current() {
    let f = Fixture::new("mcp-mol-pour-current").expect("fixture");
    let cwd = store(&f);
    let dir = formula_dir(&f);
    let client = connect_env(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_FORMULA_PATH", dir.as_str())],
    )
    .await;

    let poured = data(
        &call(
            &client,
            "mol_pour",
            json!({"name": "demo", "var": {"topic": "widgets"}}),
        )
        .await,
    );
    let root = poured["root"].as_str().expect("root is a string");
    assert_eq!(poured["formula"], json!("demo"));
    let steps = poured["steps"].as_array().expect("steps is an array");
    assert_eq!(steps.len(), 3, "three steps: {steps:?}");
    assert_eq!(steps[0]["key"], json!("a"));
    assert_eq!(steps[0]["id"], json!(format!("{root}.1")));
    assert_eq!(steps[2]["title"], json!("C widgets"));
    assert!(
        steps[2]["gate_id"]
            .as_str()
            .expect("the gated step has a gate id")
            .starts_with("gate-"),
        "gate id: {}",
        steps[2]["gate_id"]
    );

    let frames = data(&call(&client, "mol_current", json!({})).await);
    let frames = frames["value"].as_array().expect("mol current frames");
    assert_eq!(frames.len(), 1, "one frame: {frames:?}");
    let frame = &frames[0];
    assert_eq!(frame["molecule_id"], json!(root));
    assert_eq!(frame["molecule_title"], json!("demo"));
    assert_eq!(frame["current_step"]["id"], json!(format!("{root}.1")));
    assert_eq!(frame["next_step"]["id"], json!(format!("{root}.2")));
    assert_eq!(frame["completed"], json!(0));
    assert_eq!(frame["total"], json!(3));

    let named = data(&call(&client, "mol_current", json!({"root": root})).await);
    assert_eq!(named, frames_value(&frame.clone()));

    let shown = data(&call(&client, "mol_show", json!({"id": root})).await);
    assert_eq!(shown["root"]["id"], json!(root));
    assert_eq!(shown["steps"].as_array().expect("show steps").len(), 3);
    assert_eq!(shown["progress"], json!({"done": 0, "total": 3}));

    let listed = data(&call(&client, "formula_list", json!({})).await);
    let rows = listed["value"].as_array().expect("formula list rows");
    assert_eq!(rows.len(), 1, "one formula: {rows:?}");
    assert_eq!(rows[0]["name"], json!("demo"));
    assert_eq!(rows[0]["version"], json!("2"));
    assert_eq!(rows[0]["source"], json!(dir));
    client.cancel().await.expect("cancel");
}

/// What `mol_current` returns for one frame: the result is an array, which the
/// transport wraps as `{"value": [...]}`.
fn frames_value(frame: &Value) -> Value {
    json!({"value": [frame.clone()]})
}

#[tokio::test]
async fn ready_with_mol_returns_the_object() {
    let f = Fixture::new("mcp-mol-ready").expect("fixture");
    let cwd = store(&f);
    let dir = formula_dir(&f);
    let client = connect_env(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_FORMULA_PATH", dir.as_str())],
    )
    .await;
    let root = pour(&client, json!({})).await;

    let ready = data(&call(&client, "ready", json!({"mol": root})).await);
    assert_eq!(ready["molecule_id"], json!(root));
    assert_eq!(ready["molecule_title"], json!("demo"));
    assert_eq!(ready["total_steps"], json!(3));
    assert_eq!(ready["ready_steps"], json!(1));
    let steps = ready["steps"].as_array().expect("steps is an array");
    assert_eq!(steps.len(), 1, "only the first step is ready: {steps:?}");
    assert_eq!(steps[0]["id"], json!(format!("{root}.1")));
    assert!(ready.get("items").is_none(), "{ready}");
    assert!(ready.get("next_cursor").is_none(), "{ready}");

    // Without `mol` the result is still the paging envelope.
    let plain = data(&call(&client, "ready", json!({})).await);
    assert!(plain["items"].is_array(), "{plain}");
    assert!(plain.get("next_cursor").is_some(), "{plain}");

    // `limit` is validated against the same 1..=200 bounds.
    let over = call(&client, "ready", json!({"mol": root, "limit": 201})).await;
    assert_eq!(over.is_error, Some(true));
    assert_eq!(
        over.structured_content.expect("error body")["code"],
        json!("usage")
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn second_pour_with_unique_label_is_a_tool_error() {
    let f = Fixture::new("mcp-mol-unique").expect("fixture");
    let cwd = store(&f);
    let dir = formula_dir(&f);
    let client = connect_env(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_FORMULA_PATH", dir.as_str())],
    )
    .await;
    let root = pour(&client, json!({"unique_label": "ws:k"})).await;

    let second = call(
        &client,
        "mol_pour",
        json!({"name": "demo", "var": {"topic": "widgets"}, "unique_label": "ws:k"}),
    )
    .await;
    assert_eq!(second.is_error, Some(true));
    let text = second.content[0]
        .as_text()
        .expect("one text item")
        .text
        .clone();
    assert!(text.contains("molecule_exists"), "text: {text}");
    let body = second.structured_content.clone().expect("error body");
    assert_eq!(body["code"], json!("molecule_exists"));
    assert_eq!(body["details"]["existing"][0]["root"], json!(root));
    client.cancel().await.expect("cancel");
}

/// The formula for the `ready --mol` limit test: two independent steps, both
/// ready at once.
const PARALLEL: &str = r#"
formula = "par"

[[steps]]
id = "one"
title = "One"

[[steps]]
id = "two"
title = "Two"
"#;

#[tokio::test]
async fn ready_with_mol_and_limit_truncates_steps_not_the_count() {
    let f = Fixture::new("mcp-mol-ready-limit").expect("fixture");
    let cwd = store(&f);
    let dir = formula_dir(&f);
    f.write("formulas/par.formula.toml", PARALLEL)
        .expect("write the parallel formula");
    let client = connect_env(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_FORMULA_PATH", dir.as_str())],
    )
    .await;

    let poured = data(&call(&client, "mol_pour", json!({"name": "par"})).await);
    let root = poured["root"].as_str().expect("root id");

    let all = data(&call(&client, "ready", json!({"mol": root})).await);
    assert_eq!(all["ready_steps"], json!(2));
    assert_eq!(all["total_steps"], json!(2));
    assert_eq!(all["steps"].as_array().expect("steps").len(), 2);

    let limited = data(&call(&client, "ready", json!({"mol": root, "limit": 1})).await);
    assert_eq!(
        limited["ready_steps"],
        json!(2),
        "the count is taken before the limit: {limited}"
    );
    assert_eq!(limited["total_steps"], json!(2));
    let rows = limited["steps"].as_array().expect("steps");
    assert_eq!(rows.len(), 1, "the rows are truncated: {rows:?}");
    assert_eq!(rows[0], all["steps"][0]);
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn formula_list_with_an_unknown_argument_is_a_usage_error() {
    let f = Fixture::new("mcp-mol-formula-list-args").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;

    let refused = call(&client, "formula_list", json!({"extra": 1})).await;
    assert_eq!(refused.is_error, Some(true));
    let body = refused.structured_content.expect("error body");
    assert_eq!(body["code"], json!("usage"), "{body}");
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn mol_pour_with_a_name_that_leaves_the_search_path_is_a_tool_error() {
    let f = Fixture::new("mcp-mol-name").expect("fixture");
    let cwd = store(&f);
    let dir = formula_dir(&f);
    // A formula one level above the search dir: a traversal name would reach
    // it if the name were joined onto the search dir unchecked.
    f.write("escape.formula.toml", FORMULA)
        .expect("write the escape formula");
    let client = connect_env(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_FORMULA_PATH", dir.as_str())],
    )
    .await;

    for name in ["../escape", "a/b", ".."] {
        let refused = call(
            &client,
            "mol_pour",
            json!({"name": name, "var": {"topic": "widgets"}}),
        )
        .await;
        assert_eq!(refused.is_error, Some(true), "{name:?}: {refused:?}");
        let text = refused.content[0]
            .as_text()
            .expect("one text item")
            .text
            .clone();
        assert!(
            text.contains("formula name"),
            "{name:?}: the tool error names the problem: {text}"
        );
        let body = refused.structured_content.clone().expect("error body");
        assert_eq!(body["code"], json!("usage"), "{name:?}: {body}");
    }

    // Nothing was poured: the store still lists no issue.
    let listed = data(&call(&client, "list", json!({})).await);
    assert_eq!(
        listed["items"].as_array().expect("items").len(),
        0,
        "a refused pour writes nothing: {listed}"
    );
    client.cancel().await.expect("cancel");
}

/// The ids of one `{items, next_cursor}` page.
fn page_ids(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .expect("items array")
        .iter()
        .map(|row| row["id"].as_str().expect("row id").to_string())
        .collect()
}

/// `exclude_molecule_steps` (ADR 0022) drops the poured steps from `list` and
/// `ready`, keeps the root and an ordinary issue, and with `mol` is a tool
/// error (`usage`).
#[tokio::test]
async fn exclude_molecule_steps_drops_the_steps_and_refuses_mol() {
    let f = Fixture::new("mcp-exclude-steps").expect("fixture");
    let cwd = store(&f);
    let dir = formula_dir(&f);
    let client = connect_env(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_FORMULA_PATH", dir.as_str())],
    )
    .await;
    let root = pour(&client, json!({})).await;
    let plain = data(&call(&client, "create", json!({"title": "Plain work"})).await)["id"]
        .as_str()
        .expect("id")
        .to_string();
    let steps: Vec<String> = (1..=3).map(|n| format!("{root}.{n}")).collect();

    // Without the flag the first step and the plain issue are ready, and the
    // root is listed alongside its steps.
    let all_ready = page_ids(&data(&call(&client, "ready", json!({})).await));
    assert!(all_ready.contains(&steps[0]), "{all_ready:?}");
    assert!(all_ready.contains(&plain), "{all_ready:?}");
    let all_list = page_ids(&data(&call(&client, "list", json!({})).await));
    assert!(all_list.contains(&root), "{all_list:?}");
    for step in &steps {
        assert!(all_list.contains(step), "{all_list:?}");
    }

    // With the flag the steps are gone from both listings; the root and the
    // plain issue stay.
    let ready = page_ids(&data(
        &call(&client, "ready", json!({"exclude_molecule_steps": true})).await,
    ));
    assert_eq!(ready, vec![plain.clone()]);
    let list = page_ids(&data(
        &call(&client, "list", json!({"exclude_molecule_steps": true})).await,
    ));
    assert!(list.contains(&root), "{list:?}");
    assert!(list.contains(&plain), "{list:?}");
    for step in &steps {
        assert!(!list.contains(step), "{list:?}");
    }

    // `mol` together with the flag is a usage error through MCP too.
    let bad = call(
        &client,
        "ready",
        json!({"mol": root, "exclude_molecule_steps": true}),
    )
    .await;
    assert_eq!(bad.is_error, Some(true));
    let body = bad.structured_content.expect("error body");
    assert_eq!(body["code"], json!("usage"), "{body}");
    assert_eq!(
        body["message"],
        json!("--exclude-molecule-steps cannot be combined with --mol"),
        "{body}"
    );
    client.cancel().await.expect("cancel");
}

/// The MCP cursor is an opaque offset, not bound to the filters: a cursor from
/// a call without `exclude_molecule_steps` pages the filtered list by that
/// same offset when the flag is on. This pins that behaviour on both sides of
/// the flag.
#[tokio::test]
async fn a_cursor_long_lived_across_the_flag_pages_by_offset() {
    let f = Fixture::new("mcp-exclude-steps-cursor").expect("fixture");
    let cwd = store(&f);
    let dir = formula_dir(&f);
    let client = connect_env(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_FORMULA_PATH", dir.as_str())],
    )
    .await;
    let _root = pour(&client, json!({})).await;
    let mut plain: Vec<String> = Vec::new();
    for n in 0..3 {
        let title = format!("Work {n}");
        plain.push(
            data(&call(&client, "create", json!({"title": title})).await)["id"]
                .as_str()
                .expect("id")
                .to_string(),
        );
    }

    // The whole filtered list: the three plain issues, no steps.
    let filtered = page_ids(&data(
        &call(
            &client,
            "list",
            json!({"exclude_molecule_steps": true, "limit": 200}),
        )
        .await,
    ));
    // The three plain issues plus the molecule root; no step.
    assert_eq!(filtered.len(), 4, "{filtered:?}");
    for plain in &plain {
        assert!(filtered.contains(plain), "{filtered:?}");
    }
    let first = data(&call(&client, "list", json!({"limit": 2})).await);

    // The first page without the flag yields a cursor after its two rows.
    let cursor = first["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_string();
    assert_eq!(page_ids(&first).len(), 2, "{first}");

    // Paging that cursor with the flag on applies the offset to the filtered
    // list: offset 2 of the four filtered rows leaves the last two.
    let paged = data(
        &call(
            &client,
            "list",
            json!({"limit": 2, "cursor": cursor, "exclude_molecule_steps": true}),
        )
        .await,
    );
    assert_eq!(page_ids(&paged), filtered[2..].to_vec(), "{paged}");
    assert!(paged["next_cursor"].is_null(), "{paged}");

    // And without the flag the same cursor pages the unfiltered list.
    let unfiltered = data(&call(&client, "list", json!({"limit": 2, "cursor": cursor})).await);
    assert_eq!(page_ids(&unfiltered).len(), 2, "{unfiltered}");
    client.cancel().await.expect("cancel");
}
