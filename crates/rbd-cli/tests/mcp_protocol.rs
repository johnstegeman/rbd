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

/// A second project store in the same fixture home: the home has no git user
/// name, so a server started there with no `RBD_ACTOR` resolves the actor to
/// `unknown`.
fn store_unnamed(f: &Fixture) -> PathBuf {
    let cwd = f.path("project2");
    f.mkdir("project2").expect("mkdir project2");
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
        vec![
            "ready", "blocked", "list", "show", "create", "update", "close", "claim", "dep",
            "comment", "context", "stats"
        ]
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

#[tokio::test]
async fn create_claim_comment_close_round_trip() {
    let f = Fixture::new("mcp-write-tools").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    let created = data(
        &call(
            &client,
            "create",
            json!({"title": "Ship it", "type": "task", "priority": 1}),
        )
        .await,
    );
    let id = created["id"].as_str().expect("id").to_string();
    assert!(id.starts_with("rbd-"));
    assert_eq!(created["status"], json!("open"));
    let claimed = data(&call(&client, "claim", json!({"id": id})).await);
    assert_eq!(claimed["status"], json!("in_progress"));
    assert_eq!(claimed["changed"], json!(true));
    assert_eq!(
        data(&call(&client, "claim", json!({"id": id})).await)["changed"],
        json!(false)
    );
    let comment = data(
        &call(
            &client,
            "comment",
            json!({"action": "add", "issue": id, "text": "hi"}),
        )
        .await,
    );
    assert!(comment["id"].as_str().unwrap().starts_with("cmt-"));
    let listed = data(&call(&client, "comment", json!({"action": "list", "issue": id})).await);
    assert_eq!(listed["value"].as_array().unwrap().len(), 1);
    let closed = data(&call(&client, "close", json!({"id": id, "reason": "done"})).await);
    assert_eq!(closed["status"], json!("closed"));
    assert_eq!(
        data(&call(&client, "show", json!({"id": id})).await)["status"],
        json!("closed")
    );
    let bad = call(&client, "comment", json!({"action": "list"})).await;
    assert_eq!(bad.structured_content.unwrap()["code"], json!("usage"));
    let no_text = call(&client, "comment", json!({"action": "add", "issue": id})).await;
    let body = no_text.structured_content.unwrap();
    assert_eq!(body["code"], json!("usage"));
    assert!(
        body["message"].as_str().unwrap().contains("needs text"),
        "{body}"
    );
    let no_issue = call(&client, "comment", json!({"action": "add", "text": "hi"})).await;
    let body = no_issue.structured_content.unwrap();
    assert_eq!(body["code"], json!("usage"));
    assert!(
        body["message"].as_str().unwrap().contains("needs issue"),
        "{body}"
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn busy_conflict_and_unknown_actor_map_as_tool_errors() {
    let f = Fixture::new("mcp-write-errors").expect("fixture");
    let cwd = store(&f);
    let id = common::create_issue(&f, &cwd, "Contended", ACTOR_A);
    let client = connect_env(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_LOCK_WAIT_MS", "100")],
    )
    .await;
    {
        let data_dir = cwd.join(".rbd").join("data");
        let guard = rbd_core::lock_exclusive(&data_dir).expect("hold the lock");
        let busy = call(&client, "update", json!({"id": id, "title": "x"})).await;
        assert_eq!(busy.is_error, Some(true));
        let body = busy.structured_content.unwrap();
        assert_eq!(body["code"], json!("busy"));
        assert_eq!(body["retryable"], json!(true));
        drop(guard);
    }
    let other = connect_env(&f, &cwd, &[], &[("RBD_ACTOR", "grace")]).await;
    assert_eq!(
        data(&call(&other, "claim", json!({"id": id})).await)["status"],
        json!("in_progress")
    );
    let conflict = call(&client, "claim", json!({"id": id})).await;
    let body = conflict.structured_content.unwrap();
    assert_eq!(body["code"], json!("conflict"));
    assert_eq!(body["retryable"], json!(false));
    assert!(
        body["message"].as_str().unwrap().contains("grace"),
        "{body}"
    );
    other.cancel().await.expect("cancel");
    client.cancel().await.expect("cancel");

    let anon_dir = store_unnamed(&f);
    // An empty RBD_ACTOR is treated as unset, so the actor falls back to the
    // fixture home's git config (none) and resolves to `unknown`.
    let anon = connect_env(&f, &anon_dir, &[], &[("RBD_ACTOR", "")]).await;
    let nope = common::create_issue(&f, &anon_dir, "Unclaimed", ACTOR_A);
    let unknown = call(&anon, "claim", json!({"id": nope})).await;
    let body = unknown.structured_content.unwrap();
    assert_eq!(body["code"], json!("validation"));
    assert!(
        body["message"].as_str().unwrap().contains("actor"),
        "{body}"
    );
    anon.cancel().await.expect("cancel");
}

#[tokio::test]
async fn panicking_write_handler_returns_outcome_unknown() {
    let f = Fixture::new("mcp-panic").expect("fixture");
    let cwd = store(&f);
    // The panic seam prints the panic through the default hook; keep that
    // child stderr off the test output so only the protocol result is checked.
    let cmd = mcp_command(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_MCP_PANIC_TOOL", "create")],
    );
    let transport = TokioChildProcess::builder(cmd)
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn rbd mcp")
        .0;
    let client = ().serve(transport).await.expect("MCP handshake");
    let panicked = call(&client, "create", json!({"title": "Never written"})).await;
    assert_eq!(panicked.is_error, Some(true));
    let body = panicked.structured_content.unwrap();
    assert_eq!(body["code"], json!("unexpected"));
    assert_eq!(body["retryable"], json!(false));
    assert_eq!(
        body["message"],
        json!("outcome unknown: read the issue before retrying")
    );
    client.cancel().await.expect("cancel");
    assert_eq!(common::list_all(&f, &cwd), json!([]), "nothing was written");
}

#[tokio::test]
async fn update_and_dep_round_trip() {
    let f = Fixture::new("mcp-write-dep").expect("fixture");
    let cwd = store(&f);
    let first = common::create_issue(&f, &cwd, "First", ACTOR_A);
    let second = common::create_issue(&f, &cwd, "Second", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;

    let updated = data(
        &call(
            &client,
            "update",
            json!({
                "id": first,
                "title": "Renamed",
                "status": "in_progress",
                "priority": 0,
                "add_label": ["urgent"]
            }),
        )
        .await,
    );
    assert_eq!(updated["title"], json!("Renamed"));
    assert_eq!(updated["status"], json!("in_progress"));
    assert_eq!(updated["priority"], json!(0));

    let added = data(
        &call(
            &client,
            "dep",
            json!({"action": "add", "from": first, "type": "blocks", "to": second}),
        )
        .await,
    );
    assert_eq!(added["from"], json!(first));
    assert_eq!(added["type"], json!("blocks"));
    assert_eq!(added["to"], json!(second));
    assert_eq!(added["changed"], json!(true));

    let listed = data(&call(&client, "dep", json!({"action": "list", "id": first})).await);
    assert_eq!(listed["BLOCKS"]["out"][0]["id"], json!(second));

    let removed = data(
        &call(
            &client,
            "dep",
            json!({"action": "rm", "from": first, "type": "blocks", "to": second}),
        )
        .await,
    );
    assert_eq!(removed["changed"], json!(true));

    for args in [
        json!({"action": "add", "from": first}),
        json!({"action": "list"}),
        json!({"action": "nope"}),
    ] {
        let bad = call(&client, "dep", args).await;
        assert_eq!(bad.is_error, Some(true));
        assert_eq!(bad.structured_content.unwrap()["code"], json!("usage"));
    }
    let bad = call(&client, "comment", json!({"action": "nope"})).await;
    assert_eq!(bad.is_error, Some(true));
    assert_eq!(bad.structured_content.unwrap()["code"], json!("usage"));
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn gate_wisp_and_memory_tools_work_over_mcp() {
    let f = Fixture::new("mcp-hidden-tools").expect("fixture");
    let cwd = store(&f);
    let id = common::create_issue(&f, &cwd, "Gated", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;

    let gate = data(
        &call(
            &client,
            "gate_add",
            json!({"issue": id, "reason": "Owner review"}),
        )
        .await,
    );
    let gate_id = gate["id"].as_str().expect("gate id").to_string();
    assert!(gate_id.starts_with("gate-"));
    assert_eq!(
        data(&call(&client, "gate_list", json!({})).await)["value"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let passed = data(&call(&client, "gate_resolve", json!({"gate_id": gate_id})).await);
    assert_eq!(passed["state"], json!("passed"));
    assert_eq!(passed["changed"], json!(true));

    let wisp = data(&call(&client, "wisp_create", json!({"title": "Scratch"})).await);
    let wisp_id = wisp["id"].as_str().expect("wisp id").to_string();
    assert!(wisp_id.contains("-w-"));
    assert_eq!(
        data(&call(&client, "wisp_show", json!({"id": wisp_id})).await)["id"],
        json!(wisp_id)
    );
    let promoted = data(&call(&client, "wisp_promote", json!({"id": wisp_id})).await);
    let promoted_id = promoted["issue"].as_str().expect("issue id").to_string();
    assert!(promoted_id.starts_with("rbd-") && !promoted_id.contains("-w-"));
    let second = data(&call(&client, "wisp_create", json!({"title": "Disposable"})).await);
    let second_id = second["id"].as_str().expect("id").to_string();
    let listed = data(&call(&client, "wisp_list", json!({})).await);
    assert!(
        listed["value"]
            .as_array()
            .unwrap()
            .iter()
            .any(|wisp| wisp["id"] == json!(second_id)),
        "wisp_list lists open wisps: {listed}"
    );
    let closable = data(&call(&client, "wisp_create", json!({"title": "Closable"})).await);
    let closable_id = closable["id"].as_str().expect("id").to_string();
    let closed_wisp = data(
        &call(
            &client,
            "wisp_close",
            json!({"id": closable_id, "reason": "done"}),
        )
        .await,
    );
    assert_eq!(closed_wisp["status"], json!("closed"));
    assert_eq!(
        data(
            &call(
                &client,
                "wisp_delete",
                json!({"id": second_id, "confirm": true})
            )
            .await
        ),
        json!({"value": null})
    );
    let gc = data(&call(&client, "wisp_gc", json!({"age": "1m"})).await);
    assert_eq!(gc["dry_run"], json!(true));

    let stored = data(
        &call(
            &client,
            "remember",
            json!({"text": "Always run tests through mise"}),
        )
        .await,
    );
    let key = stored["key"].as_str().expect("key").to_string();
    assert_eq!(stored["changed"], json!(true));
    assert_eq!(
        data(&call(&client, "recall", json!({"key": key})).await)["key"],
        json!(key)
    );
    assert_eq!(
        data(&call(&client, "memories", json!({"query": "mise"})).await)["value"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        data(&call(&client, "forget", json!({"key": key, "confirm": true})).await),
        json!({"value": null})
    );
    assert_eq!(
        data(&call(&client, "memories", json!({})).await)["value"],
        json!([])
    );

    let closed = common::run_as(&f, &cwd, &["close", &id], ACTOR_A);
    closed.ok();
    assert_eq!(
        data(&call(&client, "reopen", json!({"id": id})).await)["status"],
        json!("open")
    );
    assert_eq!(
        data(&call(&client, "claim", json!({"id": id})).await)["status"],
        json!("in_progress")
    );
    assert_eq!(
        data(&call(&client, "release", json!({"id": id})).await)["status"],
        json!("open")
    );

    let no_remote = call(&client, "sync", json!({"dry_run": true})).await;
    let body = no_remote.structured_content.unwrap();
    assert_eq!(body["code"], json!("usage"));
    assert!(
        body["message"].as_str().unwrap().contains("no remote"),
        "{body}"
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn destructive_tools_require_confirm() {
    let f = Fixture::new("mcp-confirm").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;

    let stored = data(&call(&client, "remember", json!({"text": "Guarded memory"})).await);
    let key = stored["key"].as_str().expect("key").to_string();
    let denied = call(&client, "forget", json!({"key": key})).await;
    assert_eq!(denied.is_error, Some(true));
    assert_eq!(denied.structured_content.unwrap()["code"], json!("usage"));
    assert_eq!(
        data(&call(&client, "memories", json!({})).await)["value"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "the refused forget wrote nothing"
    );

    let wisp = data(&call(&client, "wisp_create", json!({"title": "Guarded wisp"})).await);
    let wisp_id = wisp["id"].as_str().expect("wisp id").to_string();
    let denied = call(&client, "wisp_delete", json!({"id": wisp_id})).await;
    assert_eq!(denied.is_error, Some(true));
    assert_eq!(denied.structured_content.unwrap()["code"], json!("usage"));
    assert_eq!(
        data(&call(&client, "wisp_show", json!({"id": wisp_id})).await)["id"],
        json!(wisp_id),
        "the refused wisp_delete wrote nothing"
    );

    let denied = call(&client, "wisp_gc", json!({"age": "1m", "force": true})).await;
    assert_eq!(denied.is_error, Some(true));
    assert_eq!(denied.structured_content.unwrap()["code"], json!("usage"));
    assert_eq!(
        data(&call(&client, "wisp_show", json!({"id": wisp_id})).await)["id"],
        json!(wisp_id),
        "the refused wisp_gc wrote nothing"
    );
    let dry = data(&call(&client, "wisp_gc", json!({"age": "1m"})).await);
    assert_eq!(
        dry["dry_run"],
        json!(true),
        "wisp_gc without force needs no confirm"
    );

    let before = common::read_tree(&cwd.join(".rbd").join("data"));
    let denied = call(&client, "doctor", json!({"fix": true})).await;
    assert_eq!(denied.is_error, Some(true));
    assert_eq!(denied.structured_content.unwrap()["code"], json!("usage"));
    let report = data(&call(&client, "doctor", json!({})).await);
    assert_eq!(report["summary"]["fixed"], json!(0), "{report}");
    assert_eq!(
        common::read_tree(&cwd.join(".rbd").join("data")),
        before,
        "the refused doctor --fix wrote nothing"
    );

    for refused in [
        json!({"conflicts": true, "fix": true}),
        json!({"clear_conflicts": true, "conflicts": true, "confirm": true}),
    ] {
        let denied = call(&client, "doctor", refused).await;
        assert_eq!(denied.is_error, Some(true));
        assert_eq!(denied.structured_content.unwrap()["code"], json!("usage"));
    }
    assert_eq!(
        data(&call(&client, "doctor", json!({"conflicts": true})).await),
        json!({"value": []})
    );
    assert_eq!(
        data(
            &call(
                &client,
                "doctor",
                json!({"clear_conflicts": true, "confirm": true})
            )
            .await
        ),
        json!({"value": 0})
    );
    let report = data(&call(&client, "doctor", json!({})).await);
    assert!(report["checks"].is_array(), "{report}");
    assert!(report["summary"].is_object(), "{report}");
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn export_cap_cuts_at_whole_lines() {
    let f = Fixture::new("mcp-export-cap").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    for i in 0..12 {
        let description = format!(
            "line {i} \"quoted\" \\ backslash \t tab {} {}",
            '\u{0001}',
            "x".repeat(100_000)
        );
        data(
            &call(
                &client,
                "create",
                json!({"title": format!("Big {i}"), "description": description}),
            )
            .await,
        );
    }
    let result = call(&client, "export", json!({})).await;
    assert_eq!(result.is_error, Some(false));
    let body = result.structured_content.clone().expect("export body");
    assert_eq!(body["format"], json!("jsonl"));
    assert_eq!(body["truncated"], json!(true));
    let text = body["text"].as_str().expect("export text");
    assert!(text.ends_with('\n'), "text must end with a newline");
    assert!(!text.is_empty());
    for line in text.lines() {
        serde_json::from_str::<Value>(line).expect("every exported line is JSON");
    }
    let size = serde_json::to_string(&result)
        .expect("serialize result")
        .len();
    assert!(size < 1_048_576, "serialized result is {size} bytes");
    client.cancel().await.expect("cancel");
}
