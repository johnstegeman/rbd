//! The read tools: `ready`, `blocked`, `list`, `show`, `context`, `stats`.
//! Each handler parses its arguments, calls `rbd-core` under the shared lock
//! and returns the CLI's `--json` `data`.

use rbd_core::{Error, ListFilter, PrimeOptions, PrimeWorkspace, Result, DEFAULT_PRIME_BUDGET};
use rmcp::schemars;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::{args, paging, ServerState};

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ReadyArgs {
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct BlockedArgs {
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListArgs {
    pub status: Option<String>,
    #[serde(rename = "type")]
    pub r#type: Option<String>,
    pub assignee: Option<String>,
    pub label: Option<String>,
    pub priority: Option<i64>,
    pub all: Option<bool>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ShowArgs {
    pub id: String,
    pub comments: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ContextArgs {
    pub mode: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct StatsArgs {}

fn serialize<T: serde::Serialize>(value: &T) -> Result<serde_json::Value> {
    serde_json::to_value(value)
        .map_err(|err| Error::Unexpected(format!("cannot serialize the tool result: {err}")))
}

pub fn ready(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: ReadyArgs = args::parse(value.as_object())?;
    let items = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::ready_issues(conn, None)
    })?;
    paging::page(items, args.limit, args.cursor.as_deref())
}

pub fn blocked(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: BlockedArgs = args::parse(value.as_object())?;
    let items = rbd_core::with_store_read(&state.workspace.data, rbd_core::blocked_issues)?;
    paging::page(items, args.limit, args.cursor.as_deref())
}

pub fn list(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: ListArgs = args::parse(value.as_object())?;
    let filter = ListFilter {
        status: args.status,
        type_: args.r#type,
        assignee: args.assignee,
        label: args.label,
        priority: args.priority,
        all: args.all.unwrap_or(false),
        limit: None,
    };
    let items = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::list_issues(conn, &filter)
    })?;
    paging::page(items, args.limit, args.cursor.as_deref())
}

pub fn show(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: ShowArgs = args::parse(value.as_object())?;
    let issue = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::show_issue(conn, &args.id, args.comments.unwrap_or(false))
    })?;
    serialize(&issue)
}

pub fn context(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: ContextArgs = args::parse(value.as_object())?;
    let lean = match args.mode.as_deref() {
        None | Some("full") => false,
        Some("lean") => true,
        Some(other) => {
            return Err(Error::Usage(format!(
                "unknown mode {other:?}; expected full or lean"
            )))
        }
    };
    let workspace = PrimeWorkspace {
        store: state.workspace.store.display().to_string(),
        prefix: state.workspace.prefix.clone(),
        kind: state.workspace.kind.as_str().to_string(),
    };
    let output = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::prime(
            conn,
            &PrimeOptions {
                lean,
                budget: DEFAULT_PRIME_BUDGET,
            },
            &workspace,
            &state.actor,
        )
    })?;
    serialize(&output)
}

pub fn stats(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let _args: StatsArgs = args::parse(value.as_object())?;
    let report = rbd_core::with_store_read(&state.workspace.data, rbd_core::stats)?;
    serialize(&report)
}
