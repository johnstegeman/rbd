//! The read tools: `ready`, `blocked`, `list`, `show`, `context`, `stats`.
//! Each handler parses its arguments, calls `rbd-core` under the shared lock
//! and returns the CLI's `--json` `data`.

use rbd_core::{
    Error, ListFilter, PrimeOptions, PrimeOutput, PrimeWorkspace, Result, DEFAULT_PRIME_BUDGET,
};
use rmcp::schemars;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::args::OneOrMany;
use crate::tools::serialize;
use crate::{args, paging, ServerState};

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadyArgs {
    pub label: Option<OneOrMany>,
    pub label_any: Option<OneOrMany>,
    pub include_wisps: Option<bool>,
    pub exclude_molecule_steps: Option<bool>,
    pub mol: Option<String>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BlockedArgs {
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListArgs {
    pub status: Option<String>,
    #[serde(rename = "type")]
    #[schemars(schema_with = "crate::tools::issue_type_schema")]
    pub r#type: Option<String>,
    pub assignee: Option<String>,
    pub label: Option<OneOrMany>,
    pub label_any: Option<OneOrMany>,
    pub include_wisps: Option<bool>,
    pub exclude_molecule_steps: Option<bool>,
    pub priority: Option<i64>,
    pub all: Option<bool>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowArgs {
    pub id: String,
    pub comments: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextArgs {
    pub mode: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatsArgs {}

/// The label filters of a read tool: each value may carry commas, which
/// `rbd_core` splits and validates.
fn label_filter(
    label: Option<OneOrMany>,
    label_any: Option<OneOrMany>,
) -> (Vec<String>, Vec<String>) {
    (
        label.map(OneOrMany::values).unwrap_or_default(),
        label_any.map(OneOrMany::values).unwrap_or_default(),
    )
}

pub fn ready(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: ReadyArgs = args::parse(value.as_object())?;
    let (labels, label_any) = label_filter(args.label, args.label_any);
    if let Some(mol) = args.mol {
        if args.cursor.is_some() {
            return Err(Error::Usage(
                "cursor cannot be combined with mol".to_string(),
            ));
        }
        let filter = ListFilter {
            labels,
            label_any,
            include_wisps: args.include_wisps.unwrap_or(false),
            exclude_molecule_steps: args.exclude_molecule_steps.unwrap_or(false),
            limit: Some(paging::parse_limit(args.limit)?),
            ..ListFilter::default()
        };
        let ready = rbd_core::with_store_read(&state.workspace.data, |conn| {
            rbd_core::mol_ready(conn, &mol, &filter)
        })?;
        return serialize(&ready);
    }
    let filter = ListFilter {
        labels,
        label_any,
        include_wisps: args.include_wisps.unwrap_or(false),
        exclude_molecule_steps: args.exclude_molecule_steps.unwrap_or(false),
        ..ListFilter::default()
    };
    let items = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::ready_issues(conn, &filter)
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
    let (labels, label_any) = label_filter(args.label, args.label_any);
    let filter = ListFilter {
        status: args.status,
        type_: args.r#type,
        assignee: args.assignee,
        labels,
        label_any,
        priority: args.priority,
        all: args.all.unwrap_or(false),
        include_wisps: args.include_wisps.unwrap_or(false),
        exclude_molecule_steps: args.exclude_molecule_steps.unwrap_or(false),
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
    let output = prime_output(state, lean)?;
    serialize(&output)
}

/// The prime output for this server's workspace and actor under the shared
/// lock: `context` serializes it and the `rbd://prime` resource takes its
/// text.
pub(crate) fn prime_output(state: &ServerState, lean: bool) -> Result<PrimeOutput> {
    let workspace = PrimeWorkspace {
        store: state.workspace.store.display().to_string(),
        prefix: state.workspace.prefix.clone(),
        kind: state.workspace.kind.as_str().to_string(),
    };
    rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::prime(
            conn,
            &PrimeOptions {
                lean,
                budget: DEFAULT_PRIME_BUDGET,
            },
            &workspace,
            &state.actor,
        )
    })
}

pub fn stats(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    // `StatsArgs` has no fields; parsing still rejects unknown keys.
    args::parse::<StatsArgs>(value.as_object())?;
    let report = rbd_core::with_store_read(&state.workspace.data, rbd_core::stats)?;
    serialize(&report)
}
