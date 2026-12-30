//! MCP integration tests for the molecule tools (`mol_pour`, `mol_show`,
//! `mol_current`, `formula_list`) and `ready`'s `mol` parameter (spec:
//! molecules-and-formulas, "MCP").

mod common;

use std::path::{Path, PathBuf};

use common::{Fixture, ACTOR_A};
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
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

/// Start an `rbd mcp` child for this fixture with the actor and any extra
/// environment, exactly as the other MCP tests do.
async fn connect(
    f: &Fixture,
    cwd: &Path,
    extra: &[(&str, &str)],
) -> RunningService<RoleClient, ()> {
    let mut env: Vec<(String, String)> = vec![("RBD_ACTOR".to_string(), ACTOR_A.to_string())];
    env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let command =
        tokio::process::Command::from(f.rbd_command(&["mcp".to_string()], cwd, &f.home, &env));
    let transport = TokioChildProcess::new(command).expect("spawn rbd mcp");
    ().serve(transport).await.expect("MCP handshake")
}

async fn call(client: &RunningService<RoleClient, ()>, name: &str, args: Value) -> CallToolResult {
    let mut params = CallToolRequestParams::new(name.to_string());
    if let Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    client.call_tool(params).await.expect("tools/call")
}

fn data(result: &CallToolResult) -> Value {
    assert_eq!(
        result.is_error,
        Some(false),
        "tool error: {:?}",
        result.structured_content
    );
    result
        .structured_content
        .clone()
        .expect("structuredContent")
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
    let client = connect(&f, &cwd, &[("RBD_FORMULA_PATH", dir.as_str())]).await;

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
    let client = connect(&f, &cwd, &[("RBD_FORMULA_PATH", dir.as_str())]).await;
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
    let client = connect(&f, &cwd, &[("RBD_FORMULA_PATH", dir.as_str())]).await;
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
