mod common;

use common::{Fixture, ACTOR_A};
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn mcp_command(
    f: &Fixture,
    cwd: &Path,
    extra: &[&str],
    env: &[(&str, &str)],
) -> tokio::process::Command {
    let mut args: Vec<String> = vec!["mcp".to_string()];
    args.extend(extra.iter().map(|a| a.to_string()));
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    tokio::process::Command::from(f.rbd_command(&args, cwd, &f.home, &env))
}

async fn connect_env(
    f: &Fixture,
    cwd: &Path,
    extra: &[&str],
    env: &[(&str, &str)],
) -> RunningService<RoleClient, ()> {
    let transport = TokioChildProcess::new(mcp_command(f, cwd, extra, env)).expect("spawn rbd mcp");
    ().serve(transport).await.expect("MCP handshake")
}

async fn connect(f: &Fixture, cwd: &Path, extra: &[&str]) -> RunningService<RoleClient, ()> {
    connect_env(f, cwd, extra, &[("RBD_ACTOR", ACTOR_A)]).await
}

fn store(f: &Fixture) -> PathBuf {
    let cwd = f.path("project");
    f.mkdir("project").expect("mkdir project");
    common::run_as(f, &cwd, &["init", "--local", "--prefix", "rbd"], ACTOR_A).ok();
    cwd
}

#[tokio::test]
async fn handshake_reports_rbd_and_instructions() {
    let f = Fixture::new("mcp-handshake").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    let info = client.peer_info().expect("handshake info");
    assert_eq!(info.server_info.as_ref().expect("server info").name, "rbd");
    assert!(info.capabilities.tools.is_some(), "tools capability");
    let instructions = info.instructions.as_deref().unwrap_or("");
    assert!(
        instructions.contains("context") && instructions.contains("discover_tools"),
        "{instructions:?}"
    );
    client.cancel().await.expect("cancel");
}

#[test]
fn missing_store_exits_3_with_empty_stdout() {
    let f = Fixture::new("mcp-missing-store").expect("fixture");
    f.mkdir("empty").expect("mkdir");
    let run = common::run_as(&f, &f.path("empty"), &["mcp"], ACTOR_A);
    run.failed(3);
    assert_eq!(run.stdout, "", "stdout must carry only protocol frames");
    assert!(
        run.stderr.contains("no rbd store found"),
        "stderr: {:?}",
        run.stderr
    );
}

#[test]
fn json_flag_is_refused_with_exit_2() {
    let f = Fixture::new("mcp-json-flag").expect("fixture");
    let cwd = store(&f);
    common::run_as(&f, &cwd, &["--json", "mcp"], ACTOR_A).failed(2);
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

fn seed_issues(_f: &Fixture, cwd: &Path, count: usize) {
    let data_dir = cwd.join(".rbd").join("data");
    rbd_core::with_store_write(&data_dir, |conn| {
        for i in 0..count {
            common::insert_issue(
                conn,
                &format!("rbd-{i:04x}"),
                &format!("Issue {i}"),
                "task",
                (i % 5) as i64,
                "open",
                "2026-01-01T00:00:00.000Z",
                "ada",
            )?;
        }
        Ok(())
    })
    .expect("seed issues");
}

#[tokio::test]
async fn read_tools_return_cli_shapes() {
    let f = Fixture::new("mcp-read-tools").expect("fixture");
    let cwd = store(&f);
    let first = common::create_issue(&f, &cwd, "First issue", ACTOR_A);
    common::create_issue(&f, &cwd, "Second issue", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;

    let ready = data(&call(&client, "ready", json!({})).await);
    let items = ready["items"].as_array().expect("ready items");
    assert_eq!(items.len(), 2);
    assert!(ready["next_cursor"].is_null(), "ready: {ready}");
    for digest in items {
        for key in [
            "id",
            "title",
            "status",
            "priority",
            "type",
            "assignee",
            "parent",
            "blocked_by",
        ] {
            assert!(digest.get(key).is_some(), "digest missing {key}: {digest}");
        }
    }

    let blocked = data(&call(&client, "blocked", json!({})).await);
    assert_eq!(blocked["items"], json!([]));
    assert!(blocked["next_cursor"].is_null(), "blocked: {blocked}");

    let list = data(&call(&client, "list", json!({})).await);
    assert_eq!(list["items"].as_array().expect("list items").len(), 2);
    let no_label = data(&call(&client, "list", json!({"label": "none"})).await);
    assert_eq!(no_label["items"], json!([]));

    let shown = data(&call(&client, "show", json!({"id": first})).await);
    assert_eq!(shown["id"], json!(first));
    assert!(shown["edges"].is_object(), "edges: {shown}");
    let missing = call(&client, "show", json!({"id": "rbd-nope"})).await;
    assert_eq!(missing.is_error, Some(true));
    let body = missing.structured_content.clone().expect("error body");
    assert_eq!(body["code"], json!("not_found"));
    assert_eq!(body["retryable"], json!(false));
    assert!(body["message"].is_string(), "message: {body}");

    let context = data(&call(&client, "context", json!({})).await);
    let text = context["text"].as_str().expect("context text");
    assert!(text.starts_with("# rbd active"), "text: {text:?}");
    assert_eq!(context["counts"]["open"], json!(2));
    let lean = data(&call(&client, "context", json!({"mode": "lean"})).await);
    assert_eq!(lean["mode"], json!("lean"));
    let bad_mode = call(&client, "context", json!({"mode": "verbose"})).await;
    assert_eq!(bad_mode.is_error, Some(true));
    assert_eq!(
        bad_mode.structured_content.expect("error body")["code"],
        json!("usage")
    );

    let stats = data(&call(&client, "stats", json!({})).await);
    assert_eq!(stats["issues"]["total"], json!(2));

    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn read_tools_page_across_120_issues() {
    let f = Fixture::new("mcp-paging").expect("fixture");
    let cwd = store(&f);
    seed_issues(&f, &cwd, 120);
    let client = connect(&f, &cwd, &[]).await;

    let mut seen = std::collections::HashSet::new();
    let mut pages = 0;
    let mut cursor: Option<String> = None;
    loop {
        let args = match &cursor {
            Some(cursor) => json!({"limit": 50, "cursor": cursor}),
            None => json!({"limit": 50}),
        };
        let page = data(&call(&client, "list", args).await);
        let items = page["items"].as_array().expect("items");
        assert!(items.len() <= 50, "page size {}", items.len());
        for item in items {
            let id = item["id"].as_str().expect("id").to_string();
            assert!(seen.insert(id), "duplicate id across pages");
        }
        pages += 1;
        cursor = page["next_cursor"].as_str().map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(pages, 3, "120 issues at 50 per page");
    assert_eq!(seen.len(), 120);

    let bad = call(&client, "list", json!({"cursor": "not base64!"})).await;
    assert_eq!(bad.is_error, Some(true));
    assert_eq!(
        bad.structured_content.expect("error body")["code"],
        json!("usage")
    );
    let over = call(&client, "list", json!({"limit": 201})).await;
    assert_eq!(over.is_error, Some(true));
    assert_eq!(
        over.structured_content.expect("error body")["code"],
        json!("usage")
    );
    let zero = call(&client, "ready", json!({"limit": 0})).await;
    assert_eq!(zero.is_error, Some(true));
    assert_eq!(
        zero.structured_content.expect("error body")["code"],
        json!("usage")
    );

    let ready = data(&call(&client, "ready", json!({"limit": 10})).await);
    assert_eq!(ready["items"].as_array().expect("ready items").len(), 10);
    assert!(ready["next_cursor"].is_string(), "ready: {ready}");
    let blocked = data(&call(&client, "blocked", json!({"limit": 10})).await);
    assert!(blocked["next_cursor"].is_null(), "blocked: {blocked}");

    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn initial_tools_list_size_is_measured() {
    let f = Fixture::new("mcp-tools-list").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    let list = client.list_tools(None).await.expect("tools/list");
    let names: Vec<&str> = list.tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(
        names,
        vec!["ready", "blocked", "list", "show", "context", "stats"]
    );
    let size = serde_json::to_string(&list.tools).unwrap().len();
    println!("initial tools/list serialized characters: {size}");
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn read_tool_panic_maps_to_unexpected_with_the_panic_first_line() {
    let f = Fixture::new("mcp-panic-read").expect("fixture");
    let cwd = store(&f);
    // The panic seam prints the panic through the default hook; keep that
    // child stderr off the test output so only the protocol result is checked.
    let cmd = mcp_command(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_MCP_PANIC_TOOL", "ready")],
    );
    let transport = TokioChildProcess::builder(cmd)
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn rbd mcp")
        .0;
    let client = ().serve(transport).await.expect("MCP handshake");
    let result = call(&client, "ready", json!({})).await;
    assert_eq!(result.is_error, Some(true));
    let body = result.structured_content.clone().expect("error body");
    assert_eq!(body["code"], json!("unexpected"));
    assert_eq!(body["message"], json!("panic seam triggered for ready"));
    assert_eq!(body["retryable"], json!(false));
    client.cancel().await.expect("cancel");
}
