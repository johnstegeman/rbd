mod common;

use common::{call, connect, connect_env, data, Fixture, ACTOR_A};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, GetPromptRequestParams, MetaObject,
    PaginatedRequestParams, ReadResourceRequestParams, RequestMetaObject, Role,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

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
    assert_eq!(instructions, rbd_mcp::server::INSTRUCTIONS);
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn handshake_via_dir_flag() {
    let f = Fixture::new("mcp-dir-flag").expect("fixture");
    let store_dir = store(&f).join(".rbd");
    let empty = f.path("empty");
    f.mkdir("empty").expect("mkdir empty");
    let store_dir_str = store_dir.to_str().expect("store dir is UTF-8");
    let client = connect(&f, &empty, &["--dir", store_dir_str]).await;
    let info = client.peer_info().expect("handshake info");
    assert_eq!(info.server_info.as_ref().expect("server info").name, "rbd");
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn handshake_via_env_dir() {
    let f = Fixture::new("mcp-env-dir").expect("fixture");
    let store_dir = store(&f).join(".rbd");
    let empty = f.path("empty");
    f.mkdir("empty").expect("mkdir empty");
    let store_dir_str = store_dir.to_str().expect("store dir is UTF-8");
    let client = connect_env(
        &f,
        &empty,
        &[],
        &[("RBD_DIR", store_dir_str), ("RBD_ACTOR", ACTOR_A)],
    )
    .await;
    let info = client.peer_info().expect("handshake info");
    assert_eq!(info.server_info.as_ref().expect("server info").name, "rbd");
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn actor_flag_wins_over_the_environment() {
    let f = Fixture::new("mcp-actor-flag").expect("fixture");
    let cwd = store(&f);
    // The server starts with `--actor ada` while the environment names grace:
    // the claim must land for ada.
    let client = connect_env(&f, &cwd, &["--actor", "ada"], &[("RBD_ACTOR", "grace")]).await;
    let created = data(&call(&client, "create", json!({"title": "Claimed by the flag"})).await);
    let id = created["id"].as_str().expect("id").to_string();
    let claimed = data(&call(&client, "claim", json!({"id": id})).await);
    assert_eq!(claimed["status"], json!("in_progress"));
    let shown = data(&call(&client, "show", json!({"id": id})).await);
    assert_eq!(shown["claimed_by"], json!("ada"), "{shown}");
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

/// The `items` array of a paged read tool result.
fn items(result: &CallToolResult) -> Vec<Value> {
    data(result)["items"].as_array().expect("items").clone()
}

fn seed_issues(cwd: &Path, count: usize) {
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
            "labels",
            "updated_at",
        ] {
            assert!(digest.get(key).is_some(), "digest missing {key}: {digest}");
        }
        assert!(
            digest.get("wisp").is_none(),
            "an issue row omits the wisp marker: {digest}"
        );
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
async fn list_and_ready_take_label_filters_and_include_wisps() {
    let f = Fixture::new("mcp-label-filters").expect("fixture");
    let cwd = store(&f);
    let x = common::run_as(
        &f,
        &cwd,
        &["--json", "create", "Labelled x", "--label", "x"],
        ACTOR_A,
    );
    x.ok();
    let y = common::run_as(
        &f,
        &cwd,
        &["--json", "create", "Labelled y", "--label", "y"],
        ACTOR_A,
    );
    y.ok();
    let wisp = common::run_as(&f, &cwd, &["--json", "wisp", "create", "Scratch"], ACTOR_A);
    wisp.ok();
    let client = connect(&f, &cwd, &[]).await;

    // A string value splits on commas, so both `x` and `y` are required (AND).
    assert_eq!(
        items(&call(&client, "list", json!({"label": "x,y"})).await).len(),
        0
    );
    // An array element splits the same way: ["x,y"] also requires both.
    assert_eq!(
        items(&call(&client, "list", json!({"label": ["x,y"]})).await).len(),
        0
    );
    // `label_any` is OR over a comma value.
    assert_eq!(
        items(&call(&client, "list", json!({"label_any": "x,y"})).await).len(),
        2
    );
    // An empty array is no filter at all.
    assert_eq!(
        items(&call(&client, "list", json!({"label": []})).await).len(),
        2
    );
    // `ready` takes the same label filters.
    let labelled = items(&call(&client, "ready", json!({"label": "x"})).await);
    assert_eq!(labelled.len(), 1);
    assert_eq!(labelled[0]["labels"], json!(["x"]));
    // Wisps appear only when asked for, marked, and with no parent.
    let ready = items(&call(&client, "ready", json!({"include_wisps": true})).await);
    assert!(
        ready
            .iter()
            .any(|row| row["wisp"] == json!(true) && row["parent"].is_null()),
        "{ready:?}"
    );
    assert!(
        items(&call(&client, "ready", json!({})).await)
            .iter()
            .all(|row| row.get("wisp").is_none()),
        "an issue row omits the wisp marker"
    );
    // `list` takes `include_wisps` too: the default rows carry no `wisp` key
    // at all, and the merged listing adds the wisp (neither issue has a label
    // filter here, so all three rows come back).
    assert!(
        items(&call(&client, "list", json!({})).await)
            .iter()
            .all(|row| row.get("wisp").is_none()),
        "a list row omits the wisp marker"
    );
    let merged = items(&call(&client, "list", json!({"include_wisps": true})).await);
    assert_eq!(merged.len(), 3, "{merged:?}");
    assert!(
        merged
            .iter()
            .any(|row| row["wisp"] == json!(true) && row["parent"].is_null()),
        "{merged:?}"
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn read_tools_page_across_120_issues() {
    let f = Fixture::new("mcp-paging").expect("fixture");
    let cwd = store(&f);
    seed_issues(&cwd, 120);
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

const VISIBLE: [&str; 14] = [
    "ready",
    "blocked",
    "list",
    "show",
    "create",
    "update",
    "close",
    "claim",
    "dep",
    "comment",
    "context",
    "stats",
    "discover_tools",
    "get_tool_info",
];
const HIDDEN: [&str; 25] = [
    "reopen",
    "release",
    "gate_add",
    "gate_list",
    "gate_resolve",
    "wisp_create",
    "wisp_list",
    "wisp_show",
    "wisp_close",
    "wisp_promote",
    "wisp_delete",
    "wisp_gc",
    "remember",
    "recall",
    "memories",
    "forget",
    "sync",
    "doctor",
    "export",
    "mol_pour",
    "mol_show",
    "mol_current",
    "formula_list",
    "stale",
    "lint",
];
const READ_ONLY_TOOLS: [&str; 19] = [
    "ready",
    "blocked",
    "list",
    "show",
    "context",
    "stats",
    "discover_tools",
    "get_tool_info",
    "gate_list",
    "wisp_list",
    "wisp_show",
    "recall",
    "memories",
    "export",
    "mol_show",
    "mol_current",
    "formula_list",
    "stale",
    "lint",
];
const DESTRUCTIVE_TOOLS: [&str; 4] = ["forget", "wisp_delete", "wisp_gc", "doctor"];

/// Every tool states all three hints explicitly: the read-only set, the
/// destructive set, and `sync` as the only open-world tool.
fn assert_annotations(tools: &[rmcp::model::Tool]) {
    for tool in tools {
        let annotations = tool
            .annotations
            .as_ref()
            .expect("annotations are always stated");
        let name = tool.name.as_ref();
        assert_eq!(
            annotations.read_only_hint,
            Some(READ_ONLY_TOOLS.contains(&name)),
            "{name}: readOnlyHint"
        );
        assert_eq!(
            annotations.destructive_hint,
            Some(DESTRUCTIVE_TOOLS.contains(&name)),
            "{name}: destructiveHint"
        );
        assert_eq!(
            annotations.open_world_hint,
            Some(name == "sync"),
            "{name}: openWorldHint"
        );
    }
}

/// `tools/list` with `params._meta = {"include_hidden": true}`; the struct is
/// `#[non_exhaustive]` in rmcp 3.12, so it is built through `default()`.
fn include_hidden_params() -> PaginatedRequestParams {
    let mut params = PaginatedRequestParams::default();
    let map = json!({"include_hidden": true})
        .as_object()
        .expect("meta object")
        .clone();
    params.meta = Some(RequestMetaObject(MetaObject(map)));
    params
}

#[tokio::test]
async fn initial_tools_list_is_the_fourteen_with_annotations() {
    let f = Fixture::new("mcp-tool-list").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    let list = client.list_tools(None).await.expect("tools/list");
    let names: Vec<&str> = list.tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(names, VISIBLE);
    assert_annotations(&list.tools);
    let chars = serde_json::to_string(&list.tools).expect("serialize").len();
    println!("initial tools/list serialized characters: {chars}");
    assert!(
        chars < 12_000,
        "the initial tools/list is {chars} characters; the budget is 12,000"
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn include_hidden_lists_all_thirty_seven() {
    let f = Fixture::new("mcp-tool-list-all").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    let list = client
        .list_tools(Some(include_hidden_params()))
        .await
        .expect("tools/list with include_hidden");
    let names: Vec<&str> = list.tools.iter().map(|tool| tool.name.as_ref()).collect();
    let all: Vec<&str> = VISIBLE.iter().chain(HIDDEN.iter()).copied().collect();
    assert_eq!(names, all);
    assert_eq!(names.len(), 39);
    assert_annotations(&list.tools);
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn discover_tools_and_get_tool_info() {
    let f = Fixture::new("mcp-discover").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;

    let all = data(&call(&client, "discover_tools", json!({})).await);
    let listed = all["value"].as_array().expect("discover_tools value");
    let names: Vec<&str> = listed
        .iter()
        .map(|entry| entry["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, HIDDEN);
    for entry in listed {
        assert!(
            !entry["summary"].as_str().expect("summary").is_empty(),
            "{entry}"
        );
    }

    let wisp = data(&call(&client, "discover_tools", json!({"query": "WISP"})).await);
    let wisp_names: Vec<&str> = wisp["value"]
        .as_array()
        .expect("filtered value")
        .iter()
        .map(|entry| entry["name"].as_str().expect("name"))
        .collect();
    assert_eq!(
        wisp_names,
        vec![
            "wisp_create",
            "wisp_list",
            "wisp_show",
            "wisp_close",
            "wisp_promote",
            "wisp_delete",
            "wisp_gc"
        ]
    );

    let none = call(
        &client,
        "discover_tools",
        json!({"query": "nothing-matches"}),
    )
    .await;
    assert_eq!(none.is_error, Some(false));
    assert_eq!(
        none.structured_content.clone().expect("body"),
        json!({"value": []})
    );

    let hidden_info = data(&call(&client, "get_tool_info", json!({"name": "wisp_gc"})).await);
    assert_eq!(hidden_info["name"], json!("wisp_gc"));
    assert!(
        !hidden_info["description"]
            .as_str()
            .expect("description")
            .is_empty(),
        "{hidden_info}"
    );
    assert!(
        hidden_info["input_schema"]["properties"]["confirm"].is_object(),
        "{hidden_info}"
    );

    let visible_info = data(&call(&client, "get_tool_info", json!({"name": "ready"})).await);
    assert_eq!(visible_info["name"], json!("ready"));
    assert!(visible_info["input_schema"].is_object(), "{visible_info}");

    let unknown = call(&client, "get_tool_info", json!({"name": "nope"})).await;
    assert_eq!(unknown.is_error, Some(true));
    assert_eq!(
        unknown.structured_content.clone().expect("body")["code"],
        json!("not_found")
    );

    let gc = data(&call(&client, "wisp_gc", json!({"age": "1m"})).await);
    assert_eq!(gc["dry_run"], json!(true));
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn prime_resource_and_prompt() {
    let f = Fixture::new("mcp-prime").expect("fixture");
    let cwd = store(&f);
    let _ready = common::create_issue(&f, &cwd, "Ready one", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;
    let stored = data(
        &call(
            &client,
            "remember",
            json!({"text": "Durable fact for prime", "key": "prime-fact"}),
        )
        .await,
    );
    assert_eq!(stored["changed"], json!(true), "{stored}");

    let lean_text = data(&call(&client, "context", json!({"mode": "lean"})).await)["text"]
        .as_str()
        .expect("lean text")
        .to_string();
    let full_text = data(&call(&client, "context", json!({})).await)["text"]
        .as_str()
        .expect("full text")
        .to_string();
    assert!(full_text.starts_with("# rbd active"), "{full_text:?}");
    assert!(full_text.contains("## Memories"), "{full_text:?}");
    assert!(lean_text.contains("rules: "), "{lean_text:?}");
    assert!(!lean_text.contains("## Memories"), "{lean_text:?}");

    let resources = client.list_resources(None).await.expect("resources/list");
    assert_eq!(resources.resources.len(), 1);
    assert_eq!(resources.resources[0].uri, "rbd://prime");
    let read = client
        .read_resource(ReadResourceRequestParams::new("rbd://prime"))
        .await
        .expect("resources/read");
    let text = match &read.contents[0] {
        rmcp::model::ResourceContents::TextResourceContents { text, .. } => text.clone(),
        other => panic!("expected text contents, got {other:?}"),
    };
    assert_eq!(text, lean_text, "the resource is the lean prime text");

    let prompts = client.list_prompts(None).await.expect("prompts/list");
    assert_eq!(prompts.prompts.len(), 1);
    assert_eq!(prompts.prompts[0].name, "prime");
    let prompt = client
        .get_prompt(GetPromptRequestParams::new("prime"))
        .await
        .expect("prompts/get");
    assert_eq!(prompt.messages.len(), 1);
    assert_eq!(prompt.messages[0].role, Role::User);
    let message = prompt.messages[0]
        .content
        .as_text()
        .expect("a text message")
        .text
        .clone();
    assert_eq!(message, full_text, "the prompt is the full prime text");
    assert!(message.starts_with("# rbd active"), "{message:?}");

    assert!(
        client
            .read_resource(ReadResourceRequestParams::new("rbd://nope"))
            .await
            .is_err(),
        "an unknown resource uri is a protocol error"
    );
    assert!(
        client
            .get_prompt(GetPromptRequestParams::new("nope"))
            .await
            .is_err(),
        "an unknown prompt name is a protocol error"
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn unknown_tool_and_bad_arguments_are_tool_errors() {
    let f = Fixture::new("mcp-tool-errors").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;

    let nope = call(&client, "nope", json!({})).await;
    assert_eq!(nope.is_error, Some(true));
    assert_eq!(
        nope.structured_content.clone().expect("body")["code"],
        json!("not_found")
    );

    let missing = call(&client, "show", json!({})).await;
    assert_eq!(missing.is_error, Some(true));
    assert_eq!(
        missing.structured_content.clone().expect("body")["code"],
        json!("usage")
    );

    let wrong = call(&client, "list", json!({"priority": "high"})).await;
    assert_eq!(wrong.is_error, Some(true));
    assert_eq!(
        wrong.structured_content.clone().expect("body")["code"],
        json!("usage")
    );
    let unknown_key = call(
        &client,
        "update",
        json!({"id": "rbd-dddd", "add_labels": ["x"]}),
    )
    .await;
    assert_eq!(unknown_key.is_error, Some(true));
    let body = unknown_key.structured_content.clone().expect("body");
    assert_eq!(body["code"], json!("usage"));
    assert!(
        body["message"]
            .as_str()
            .expect("message")
            .contains("add_labels"),
        "{body}"
    );

    let stats_key = call(&client, "stats", json!({"bogus": true})).await;
    assert_eq!(stats_key.is_error, Some(true));
    assert_eq!(
        stats_key.structured_content.clone().expect("body")["code"],
        json!("usage")
    );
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
    let closed = data(&call(&client, "close", json!({"ids": [id], "reason": "done"})).await);
    assert_eq!(closed["closed"][0]["status"], json!("closed"), "{closed}");
    assert_eq!(closed["refused"], json!([]), "{closed}");
    assert_eq!(closed["warnings"], json!([]), "{closed}");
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
    assert_eq!(conflict.is_error, Some(true));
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
    assert_eq!(unknown.is_error, Some(true));
    let body = unknown.structured_content.unwrap();
    assert_eq!(body["code"], json!("validation"));
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("a claim needs a real actor"),
        "{body}"
    );
    anon.cancel().await.expect("cancel");
}

#[tokio::test]
async fn the_environment_cannot_make_a_tool_panic() {
    let f = Fixture::new("mcp-no-panic-env").expect("fixture");
    let cwd = store(&f);
    // The seam is a test-only `cfg(test)` field now, so the release binary
    // reads no environment variable that panics a handler: a stale or hostile
    // `RBD_MCP_PANIC_TOOL` changes nothing.
    let client = connect_env(
        &f,
        &cwd,
        &[],
        &[("RBD_ACTOR", ACTOR_A), ("RBD_MCP_PANIC_TOOL", "create")],
    )
    .await;
    let created = call(&client, "create", json!({"title": "Not panicking"})).await;
    assert_eq!(
        created.is_error,
        Some(false),
        "tool error: {:?}",
        created.structured_content
    );
    let body = data(&created);
    let id = body["id"].as_str().expect("id").to_string();
    assert_eq!(body["title"], json!("Not panicking"));
    client.cancel().await.expect("cancel");
    let listed = common::list_all(&f, &cwd);
    let rows = listed.as_array().expect("list data is an array");
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["id"], json!(id));
    assert_eq!(rows[0]["title"], json!("Not panicking"));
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
async fn create_takes_set_metadata_object() {
    let f = Fixture::new("mcp-create-metadata").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;

    let created = data(
        &call(
            &client,
            "create",
            json!({"title": "Costly", "set_metadata": {"cost.total": "0.12"}}),
        )
        .await,
    );
    let id = created["id"].as_str().expect("id").to_string();
    let shown = data(&call(&client, "show", json!({"id": id})).await);
    assert_eq!(shown["metadata"], json!({"cost.total": "0.12"}), "{shown}");
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn update_takes_set_and_remove_metadata() {
    let f = Fixture::new("mcp-update-metadata").expect("fixture");
    let cwd = store(&f);
    let id = common::create_issue(&f, &cwd, "Costly", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;

    let updated = data(
        &call(
            &client,
            "update",
            json!({"id": id, "set_metadata": {"cost.total": "0.12", "other": "1"}}),
        )
        .await,
    );
    assert_eq!(updated["id"], json!(id), "{updated}");
    let shown = data(&call(&client, "show", json!({"id": id})).await);
    assert_eq!(
        shown["metadata"],
        json!({"cost.total": "0.12", "other": "1"}),
        "{shown}"
    );

    let updated = data(
        &call(
            &client,
            "update",
            json!({
                "id": id,
                "set_metadata": {"cost.total": "0.13"},
                "remove_metadata": ["other"]
            }),
        )
        .await,
    );
    assert_eq!(updated["id"], json!(id), "{updated}");
    let shown = data(&call(&client, "show", json!({"id": id})).await);
    assert_eq!(
        shown["metadata"],
        json!({"cost.total": "0.13"}),
        "set and remove in one call: {shown}"
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn update_on_a_gate_id_returns_the_gate_row() {
    let f = Fixture::new("mcp-update-gate-metadata").expect("fixture");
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

    let updated = data(
        &call(
            &client,
            "update",
            json!({"id": gate_id, "set_metadata": {"review.verdict": "done"}}),
        )
        .await,
    );
    assert_eq!(updated["id"], json!(gate_id), "{updated}");
    assert_eq!(updated["state"], json!("pending"), "{updated}");
    assert_eq!(
        updated["metadata"],
        json!({"review.verdict": "done"}),
        "{updated}"
    );

    // Any other field on a gate id is a usage error.
    let refused = call(&client, "update", json!({"id": gate_id, "title": "x"})).await;
    assert_eq!(refused.is_error, Some(true));
    let body = refused.structured_content.expect("error body");
    assert_eq!(body["code"], json!("usage"), "{body}");
    assert_eq!(
        body["message"],
        json!(format!("gate {gate_id} takes metadata only")),
        "{body}"
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn update_on_a_wisp_id_refuses_metadata() {
    let f = Fixture::new("mcp-update-wisp-metadata").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    let wisp = data(&call(&client, "wisp_create", json!({"title": "Scratch"})).await);
    let wisp_id = wisp["id"].as_str().expect("wisp id").to_string();

    let refused = call(
        &client,
        "update",
        json!({"id": wisp_id, "set_metadata": {"k": "v"}}),
    )
    .await;
    assert_eq!(refused.is_error, Some(true));
    let body = refused.structured_content.expect("error body");
    assert_eq!(body["code"], json!("usage"), "{body}");
    assert_eq!(body["message"], json!("wisps have no metadata"), "{body}");
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn metadata_only_update_is_allowed_on_a_closed_issue() {
    let f = Fixture::new("mcp-closed-metadata").expect("fixture");
    let cwd = store(&f);
    let id = common::create_issue(&f, &cwd, "Closed and costly", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;

    data(&call(&client, "close", json!({"ids": [id], "reason": "finished"})).await);

    // Metadata on a closed issue succeeds and the issue stays closed.
    let updated = data(
        &call(
            &client,
            "update",
            json!({"id": id, "set_metadata": {"cost.total": "0.12"}}),
        )
        .await,
    );
    assert_eq!(updated["id"], json!(id), "{updated}");
    let shown = data(&call(&client, "show", json!({"id": id})).await);
    assert_eq!(shown["metadata"], json!({"cost.total": "0.12"}), "{shown}");
    assert_eq!(shown["status"], json!("closed"), "{shown}");
    assert_eq!(shown["close_reason"], json!("finished"), "{shown}");

    // Any other field on a closed issue is still a conflict.
    let refused = call(&client, "update", json!({"id": id, "title": "Nope"})).await;
    assert_eq!(refused.is_error, Some(true));
    let body = refused.structured_content.expect("error body");
    assert_eq!(body["code"], json!("conflict"), "{body}");
    assert_eq!(
        body["message"],
        json!(format!("issue {id} is closed; run `rbd reopen {id}` first")),
        "{body}"
    );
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
        data(&call(&client, "reopen", json!({"ids": [id]})).await)["reopened"][0]["status"],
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
async fn gate_add_takes_type_timeout_and_await_id() {
    let f = Fixture::new("mcp-gate-add-types").expect("fixture");
    let cwd = store(&f);
    let id = common::create_issue(&f, &cwd, "Typed gates", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;

    let timer = data(
        &call(
            &client,
            "gate_add",
            json!({"issue": id, "type": "timer", "timeout": "30m"}),
        )
        .await,
    );
    assert_eq!(timer["type"], json!("timer"), "{timer}");
    assert_eq!(timer["timeout"], json!("30m"), "{timer}");
    assert!(timer["await_id"].is_null(), "{timer}");
    assert_eq!(timer["issue"], json!(id), "{timer}");
    assert!(timer.get("blocks").is_none(), "{timer}");

    // The schema advertises the two new optional fields.
    let info = data(&call(&client, "get_tool_info", json!({"name": "gate_add"})).await);
    for key in ["type", "timeout", "await_id"] {
        assert!(
            info["input_schema"]["properties"][key].is_object(),
            "{info}"
        );
    }

    let run = data(
        &call(
            &client,
            "gate_add",
            json!({"issue": id, "type": "gh:run", "await_id": "1700000"}),
        )
        .await,
    );
    assert_eq!(run["type"], json!("gh:run"), "{run}");
    assert_eq!(run["await_id"], json!("1700000"), "{run}");
    assert!(run["timeout"].is_null(), "{run}");
    assert_eq!(run["issue"], json!(id), "{run}");
    assert!(run.get("blocks").is_none(), "{run}");

    // A bad combination is the CLI's usage error, and nothing is written.
    let refused = call(&client, "gate_add", json!({"issue": id, "type": "timer"})).await;
    assert_eq!(refused.is_error, Some(true));
    let body = refused.structured_content.expect("error body");
    assert_eq!(body["code"], json!("usage"), "{body}");
    assert!(
        body["message"]
            .as_str()
            .expect("message")
            .contains("timeout"),
        "{body}"
    );
    let cli = common::run_as(&f, &cwd, &["gate", "add", &id, "--type", "timer"], ACTOR_A);
    cli.failed(2);
    assert_eq!(body["message"], json!(cli.error_message()), "{body}");

    let listed = data(&call(&client, "gate_list", json!({"issue": id, "all": true})).await);
    assert_eq!(
        listed["value"].as_array().expect("value").len(),
        2,
        "the refused gate was not written: {listed}"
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

    // A confirm-gated `wisp_gc` with force actually deletes: close a wisp,
    // backdate its `closed_at` straight in the graph, then collect it.
    let old = data(&call(&client, "wisp_create", json!({"title": "Old closed wisp"})).await);
    let old_id = old["id"].as_str().expect("old wisp id").to_string();
    data(&call(&client, "wisp_close", json!({"id": old_id})).await);
    let data_dir = cwd.join(".rbd").join("data");
    rbd_core::with_store_write(&data_dir, |conn| {
        conn.query_with_params(
            "MATCH (w:Wisp {name: $id}) SET w.closed_at = $closed_at",
            common::params(&[
                ("id", common::text_param(&old_id)),
                ("closed_at", common::text_param("2020-01-01T00:00:00.000Z")),
            ]),
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("backdate the closed wisp");
    let collected = data(
        &call(
            &client,
            "wisp_gc",
            json!({"age": "1m", "force": true, "confirm": true}),
        )
        .await,
    );
    assert_eq!(collected["dry_run"], json!(false), "{collected}");
    assert_eq!(collected["deleted"], json!([old_id]), "{collected}");
    let wisps = data(&call(&client, "wisp_list", json!({"all": true})).await);
    let wisp_ids: Vec<&str> = wisps["value"]
        .as_array()
        .expect("wisp list")
        .iter()
        .map(|wisp| wisp["id"].as_str().expect("wisp id"))
        .collect();
    assert!(
        !wisp_ids.contains(&old_id.as_str()),
        "the collected wisp is gone: {wisp_ids:?}"
    );
    assert!(
        wisp_ids.contains(&wisp_id.as_str()),
        "the open wisp stays: {wisp_ids:?}"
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
    let fixed = data(&call(&client, "doctor", json!({"fix": true, "confirm": true})).await);
    assert_eq!(fixed["summary"]["fixed"], json!(0), "{fixed}");
    let negative = call(&client, "doctor", json!({"stale_days": -1})).await;
    assert_eq!(negative.is_error, Some(true));
    let body = negative.structured_content.unwrap();
    assert_eq!(body["code"], json!("usage"));
    assert!(
        body["message"].as_str().expect("message").contains("-1"),
        "{body}"
    );

    // The export fast path: the whole store fits, so nothing is truncated,
    // and wisps appear only when asked for.
    data(&call(&client, "create", json!({"title": "Exportable issue"})).await);
    let plain = data(&call(&client, "export", json!({})).await);
    assert_eq!(plain["truncated"], json!(false), "{plain}");
    let text = plain["text"].as_str().expect("export text");
    assert!(text.ends_with('\n'), "text must end with a newline");
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("every exported line is JSON"))
        .collect();
    assert!(
        lines.iter().any(|line| line["kind"] == json!("issue")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line["kind"] == json!("wisp")),
        "wisps are omitted unless include_wisps is set: {lines:?}"
    );
    let with_wisps = data(&call(&client, "export", json!({"include_wisps": true})).await);
    assert_eq!(with_wisps["truncated"], json!(false), "{with_wisps}");
    let wisp_lines: Vec<Value> = with_wisps["text"]
        .as_str()
        .expect("export text")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("JSON line"))
        .filter(|line| line["kind"] == json!("wisp"))
        .collect();
    assert!(
        wisp_lines.iter().any(|line| line["id"] == json!(wisp_id)),
        "{wisp_lines:?}"
    );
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

#[tokio::test]
async fn server_holds_no_lock_between_calls() {
    let f = Fixture::new("mcp-no-lock").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    assert_eq!(
        data(&call(&client, "ready", json!({})).await)["items"],
        json!([])
    );
    let written = common::create_issue(&f, &cwd, "Written while the server is idle", ACTOR_A);
    let items = data(&call(&client, "ready", json!({})).await)["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["id"], json!(written));
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn cli_writers_and_server_reads_run_together() {
    let f = Fixture::new("mcp-mixed-load").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    let writer = tokio::task::spawn_blocking(move || {
        for i in 0..10 {
            let run = common::run_as(&f, &cwd, &["create", &format!("cli {i}")], ACTOR_A);
            assert_eq!(run.code, 0, "create {i} failed: {}", run.stderr);
        }
        (f, cwd) // keep the fixture (and its temp dir) alive until the test ends
    });
    for i in 0..10 {
        let result = call(&client, "ready", json!({})).await;
        assert_eq!(
            result.is_error,
            Some(false),
            "read {i}: {:?}",
            result.structured_content
        );
    }
    let (f, cwd) = writer.await.expect("writer thread");
    let listed = data(&call(&client, "list", json!({"limit": 200})).await)["items"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 10);
    let _ = (f, cwd);
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn server_write_waits_for_a_short_lock() {
    let f = Fixture::new("mcp-lock-wait").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    let data_dir = cwd.join(".rbd").join("data");
    let guard = rbd_core::lock_exclusive(&data_dir).expect("hold the lock");
    let pending = tokio::spawn(async move {
        let result = client
            .call_tool(
                CallToolRequestParams::new("create").with_arguments(
                    serde_json::json!({"title": "Queued behind the lock"})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .expect("tools/call");
        (client, result)
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !pending.is_finished(),
        "the create call finished while the exclusive lock was held"
    );
    drop(guard);
    let (client, result) = pending.await.expect("pending call");
    assert_eq!(
        result.is_error,
        Some(false),
        "{:?}",
        result.structured_content
    );
    client.cancel().await.expect("cancel");
}

/// The four issue-type arguments carry the eight types of `rbd_core::TYPES`
/// as a JSON Schema `enum` on the `type` property, taken from that one list.
#[tokio::test]
async fn type_enum_lists_every_issue_type() {
    let f = Fixture::new("mcp-type-enum").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    let list = client
        .list_tools(Some(include_hidden_params()))
        .await
        .expect("tools/list with include_hidden");
    let types: Vec<Value> = rbd_core::TYPES.iter().map(|t| json!(t)).collect();
    for name in ["create", "update", "list", "wisp_create"] {
        let tool = list
            .tools
            .iter()
            .find(|tool| tool.name == name)
            .unwrap_or_else(|| panic!("no tool named {name}"));
        let schema = serde_json::to_value(tool).expect("tool serializes");
        let type_schema = &schema["inputSchema"]["properties"]["type"];
        assert_eq!(
            type_schema["enum"],
            Value::Array(types.clone()),
            "{name}: inputSchema.properties.type.enum is {type_schema}"
        );
        assert_eq!(type_schema["type"], "string", "{name}: {type_schema}");
    }
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn close_takes_ids_and_returns_the_batch() {
    let f = Fixture::new("mcp-close-batch").expect("fixture");
    let cwd = store(&f);
    let a = common::create_issue(&f, &cwd, "A", ACTOR_A);
    let b = common::create_issue(&f, &cwd, "B", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;

    let closed = data(&call(&client, "close", json!({"ids": [a, b]})).await);
    let closed_rows = closed["closed"].as_array().expect("closed array");
    assert_eq!(closed_rows.len(), 2, "{closed}");
    assert_eq!(closed["refused"], json!([]), "{closed}");
    assert_eq!(closed["warnings"], json!([]), "{closed}");
    for row in closed_rows {
        assert_eq!(row["status"], json!("closed"), "{row}");
    }
    assert_eq!(
        data(&call(&client, "show", json!({"id": a})).await)["status"],
        json!("closed")
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn close_force_without_confirm_is_refused() {
    let f = Fixture::new("mcp-close-force-confirm").expect("fixture");
    let cwd = store(&f);
    let id = common::create_issue(&f, &cwd, "Guarded", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;

    let refused = call(&client, "close", json!({"ids": [id], "force": true})).await;
    assert_eq!(refused.is_error, Some(true));
    let body = refused.structured_content.clone().expect("error body");
    assert_eq!(body["code"], json!("usage"));
    assert!(
        body["message"]
            .as_str()
            .expect("message")
            .contains("confirm"),
        "{body}"
    );
    assert_eq!(
        data(&call(&client, "show", json!({"id": id})).await)["status"],
        json!("open"),
        "the refused close wrote nothing"
    );

    let closed = data(
        &call(
            &client,
            "close",
            json!({"ids": [id], "force": true, "confirm": true}),
        )
        .await,
    );
    assert_eq!(closed["closed"][0]["id"], json!(id), "{closed}");
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn close_refusal_carries_the_cli_details() {
    let f = Fixture::new("mcp-close-refusal").expect("fixture");
    let cwd = store(&f);
    let blocker = common::create_issue(&f, &cwd, "Blocker", ACTOR_A);
    let blocked = common::create_issue(&f, &cwd, "Blocked", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;
    data(
        &call(
            &client,
            "dep",
            json!({"action": "add", "from": blocker, "type": "blocks", "to": blocked}),
        )
        .await,
    );

    let refused = call(&client, "close", json!({"ids": [blocked]})).await;
    assert_eq!(refused.is_error, Some(true));
    let body = refused.structured_content.clone().expect("error body");
    assert_eq!(body["code"], json!("blocked"), "{body}");
    assert_eq!(
        body["message"],
        json!(format!(
            "cannot close blocked issue {blocked}: blocked by [{blocker}] (use --force to override)"
        )),
        "{body}"
    );
    assert_eq!(body["details"]["closed"], json!([]), "{body}");
    assert_eq!(
        body["details"]["refused"][0]["id"],
        json!(blocked),
        "{body}"
    );
    assert_eq!(
        body["details"]["refused"][0]["blockers"],
        json!([blocker]),
        "{body}"
    );
    assert_eq!(body["details"]["refused"][0]["gates"], json!([]), "{body}");
    assert_eq!(
        data(&call(&client, "show", json!({"id": blocked})).await)["status"],
        json!("open")
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn close_reports_the_closed_ids_alongside_a_refusal() {
    let f = Fixture::new("mcp-close-partial").expect("fixture");
    let cwd = store(&f);
    let blocker = common::create_issue(&f, &cwd, "Blocker", ACTOR_A);
    let blocked = common::create_issue(&f, &cwd, "Blocked", ACTOR_A);
    let free = common::create_issue(&f, &cwd, "Free", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;
    data(
        &call(
            &client,
            "dep",
            json!({"action": "add", "from": blocker, "type": "blocks", "to": blocked}),
        )
        .await,
    );

    let refused = call(&client, "close", json!({"ids": [free, blocked]})).await;
    assert_eq!(refused.is_error, Some(true));
    let body = refused.structured_content.clone().expect("error body");
    assert_eq!(body["code"], json!("blocked"), "{body}");
    assert_eq!(body["details"]["closed"], json!([free]), "{body}");
    assert_eq!(
        body["details"]["refused"][0]["id"],
        json!(blocked),
        "{body}"
    );
    assert_eq!(
        data(&call(&client, "show", json!({"id": free})).await)["status"],
        json!("closed"),
        "the free id in the batch closed"
    );
    assert_eq!(
        data(&call(&client, "show", json!({"id": blocked})).await)["status"],
        json!("open")
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn reopen_takes_ids() {
    let f = Fixture::new("mcp-reopen-batch").expect("fixture");
    let cwd = store(&f);
    let a = common::create_issue(&f, &cwd, "A", ACTOR_A);
    let client = connect(&f, &cwd, &[]).await;
    data(&call(&client, "close", json!({"ids": [a]})).await);

    let reopened = data(&call(&client, "reopen", json!({"ids": [a]})).await);
    assert_eq!(reopened["reopened"].as_array().expect("reopened").len(), 1);
    assert_eq!(reopened["reopened"][0]["id"], json!(a), "{reopened}");
    assert_eq!(reopened["reopened"][0]["status"], json!("open"));
    assert_eq!(reopened["refused"], json!([]), "{reopened}");
    assert_eq!(
        data(&call(&client, "show", json!({"id": a})).await)["status"],
        json!("open")
    );

    let refused = call(&client, "reopen", json!({"ids": [a]})).await;
    assert_eq!(refused.is_error, Some(true));
    let body = refused.structured_content.clone().expect("error body");
    assert_eq!(body["code"], json!("conflict"), "{body}");
    assert_eq!(
        body["message"],
        json!(format!("issue {a} is not closed")),
        "{body}"
    );
    assert_eq!(body["details"]["reopened"], json!([]), "{body}");
    assert_eq!(
        body["details"]["refused"][0]["error"]["code"],
        json!("conflict"),
        "{body}"
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn close_and_reopen_refuse_an_empty_id_list() {
    let f = Fixture::new("mcp-empty-ids").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;

    for (tool, message) in [
        ("close", "close needs at least one id"),
        ("reopen", "reopen needs at least one id"),
    ] {
        let refused = call(&client, tool, json!({"ids": []})).await;
        assert_eq!(refused.is_error, Some(true), "{tool}: {refused:?}");
        let body = refused.structured_content.clone().expect("error body");
        assert_eq!(body["code"], json!("usage"), "{tool}: {body}");
        assert_eq!(body["message"], json!(message), "{tool}: {body}");
    }
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn dashed_prefix_ids_resolve_through_mcp() {
    let f = Fixture::new("mcp-dashed-prefix").expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    common::run_as(
        &f,
        &cwd,
        &["init", "--local", "--prefix", "pi-rex"],
        ACTOR_A,
    )
    .ok();
    let id = common::create_issue(&f, &cwd, "Dashed issue", ACTOR_A);
    assert!(id.starts_with("pi-rex-"), "{id}");
    let hash = id.rsplit('-').next().expect("hash").to_string();
    let client = connect(&f, &cwd, &[]).await;
    let shown = data(&call(&client, "show", json!({"id": hash})).await);
    assert_eq!(shown["id"], json!(id));
    let updated = call(
        &client,
        "update",
        json!({"id": id, "set_metadata": {"k": "v"}}),
    )
    .await;
    assert_eq!(
        updated.is_error,
        Some(false),
        "{:?}",
        updated.structured_content
    );
    let shown = data(&call(&client, "show", json!({"id": id})).await);
    assert_eq!(shown["metadata"]["k"], json!("v"));
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn a_dashed_prefix_wisp_id_refuses_metadata_through_mcp() {
    let f = Fixture::new("mcp-dashed-wisp-metadata").expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    common::run_as(
        &f,
        &cwd,
        &["init", "--local", "--prefix", "pi-rex"],
        ACTOR_A,
    )
    .ok();
    let created = common::run_as(&f, &cwd, &["--json", "wisp", "create", "A wisp"], ACTOR_A);
    created.ok();
    let wisp_id = created.json()["data"]["id"]
        .as_str()
        .expect("wisp id")
        .to_string();
    assert!(wisp_id.starts_with("pi-rex-w-"), "{wisp_id}");

    let client = connect(&f, &cwd, &[]).await;
    let refused = call(
        &client,
        "update",
        json!({"id": wisp_id, "set_metadata": {"k": "v"}}),
    )
    .await;
    assert_eq!(
        refused.is_error,
        Some(true),
        "{:?}",
        refused.structured_content
    );
    let body = refused.structured_content.clone().expect("error body");
    assert_eq!(body["code"], json!("usage"), "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| message.contains("wisps have no metadata")),
        "{body}"
    );
    client.cancel().await.expect("cancel");
}

/// ADR 0023 through the server: a marker heading in a body property is
/// escaped on write by `create` and `update`, and `show` returns the stored
/// text with the added space.
#[tokio::test]
async fn create_and_update_escape_a_marker_heading() {
    let f = Fixture::new("mcp-body-markers").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;

    let created = data(
        &call(
            &client,
            "create",
            json!({
                "title": "marker heading",
                "description": "## Acceptance criteria\nbody",
                "acceptance": "acc",
            }),
        )
        .await,
    );
    let id = created["id"].as_str().expect("id").to_string();
    let shown = data(&call(&client, "show", json!({"id": id})).await);
    assert_eq!(
        shown["description"],
        json!(" ## Acceptance criteria\nbody"),
        "{shown}"
    );
    assert_eq!(shown["acceptance"], json!("acc"), "{shown}");

    let updated = call(
        &client,
        "update",
        json!({"id": id, "notes": "## notes\nrow"}),
    )
    .await;
    assert_eq!(
        updated.is_error,
        Some(false),
        "{:?}",
        updated.structured_content
    );

    let shown = data(&call(&client, "show", json!({"id": id})).await);
    assert_eq!(
        shown["description"],
        json!(" ## Acceptance criteria\nbody"),
        "{shown}"
    );
    assert_eq!(shown["notes"], json!(" ## notes\nrow"), "{shown}");
    client.cancel().await.expect("cancel");
}
