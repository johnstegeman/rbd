//! The write tools: `create`, `update`, `close`, `claim`, `dep`, `comment`.
//! Each handler parses its arguments, calls `rbd-core` under the exclusive
//! lock (the read-only `dep list` and `comment list` actions take the shared
//! lock) and returns the CLI's `--json` `data`.

use std::collections::BTreeMap;

use rbd_core::{Error, IssueUpdate, NewIssue, Result};
use rmcp::schemars;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::tools::{require_confirm, serialize};
use crate::{args, ServerState};

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateArgs {
    pub title: String,
    #[serde(rename = "type")]
    #[schemars(schema_with = "crate::tools::issue_type_schema")]
    pub r#type: Option<String>,
    pub priority: Option<i64>,
    pub description: Option<String>,
    pub design: Option<String>,
    pub acceptance: Option<String>,
    pub notes: Option<String>,
    pub parent: Option<String>,
    pub label: Option<Vec<String>>,
    pub external_ref: Option<String>,
    pub set_metadata: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateArgs {
    pub id: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub design: Option<String>,
    pub acceptance: Option<String>,
    pub notes: Option<String>,
    pub status: Option<String>,
    pub priority: Option<i64>,
    #[serde(rename = "type")]
    #[schemars(schema_with = "crate::tools::issue_type_schema")]
    pub r#type: Option<String>,
    pub assignee: Option<String>,
    pub add_label: Option<Vec<String>>,
    pub remove_label: Option<Vec<String>>,
    pub external_ref: Option<String>,
    pub set_metadata: Option<BTreeMap<String, String>>,
    pub remove_metadata: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CloseArgs {
    pub ids: Vec<String>,
    pub reason: Option<String>,
    pub force: Option<bool>,
    pub confirm: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimArgs {
    pub id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DepArgs {
    pub action: String,
    pub from: Option<String>,
    #[serde(rename = "type")]
    pub r#type: Option<String>,
    pub to: Option<String>,
    pub id: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommentArgs {
    pub action: String,
    pub issue: Option<String>,
    pub text: Option<String>,
}

pub fn create(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: CreateArgs = args::parse(value.as_object())?;
    let new = NewIssue {
        title: args.title,
        type_: args.r#type,
        priority: args.priority,
        description: args.description,
        design: args.design,
        acceptance: args.acceptance,
        notes: args.notes,
        parent: args.parent,
        labels: args.label.unwrap_or_default(),
        external_ref: args.external_ref,
        set_metadata: args.set_metadata.unwrap_or_default().into_iter().collect(),
    };
    let now = rbd_core::now_rfc3339_millis();
    let digest = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::create_issue(conn, &new, &state.workspace.prefix, &state.actor, &now)
    })?;
    serialize(&digest)
}

pub fn update(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: UpdateArgs = args::parse(value.as_object())?;
    let update = IssueUpdate {
        id: args.id,
        title: args.title,
        description: args.description,
        design: args.design,
        acceptance: args.acceptance,
        notes: args.notes,
        status: args.status,
        priority: args.priority,
        type_: args.r#type,
        assignee: args.assignee,
        add_labels: args.add_label.unwrap_or_default(),
        remove_labels: args.remove_label.unwrap_or_default(),
        external_ref: args.external_ref,
        set_metadata: args.set_metadata.unwrap_or_default().into_iter().collect(),
        remove_metadata: args.remove_metadata.unwrap_or_default(),
    };
    let now = rbd_core::now_rfc3339_millis();
    let metadata_given = !update.set_metadata.is_empty() || !update.remove_metadata.is_empty();
    rbd_core::with_store_write(&state.workspace.data, |conn| {
        // A gate id takes metadata flags only and returns the gate row.
        if rbd_core::structural_shape_reason("Gate", &update.id).is_none() {
            if !is_metadata_only(&update) {
                return Err(Error::Usage(format!(
                    "gate {} takes metadata only",
                    update.id
                )));
            }
            let gate = rbd_core::update_gate_metadata(
                conn,
                &update.id,
                &update.set_metadata,
                &update.remove_metadata,
                &now,
            )?;
            return serialize(&gate);
        }
        // Wisps have no metadata.
        if metadata_given
            && rbd_core::resolve_wisp_id(conn, &update.id, &state.workspace.prefix).is_ok()
        {
            return Err(Error::Usage("wisps have no metadata".to_string()));
        }
        serialize(&rbd_core::update_issue(conn, &update, &now)?)
    })
}

/// True when an update carries metadata flags and no other field: the only
/// change a gate id accepts (ADR 0016).
fn is_metadata_only(update: &IssueUpdate) -> bool {
    let metadata_only = IssueUpdate {
        id: update.id.clone(),
        set_metadata: update.set_metadata.clone(),
        remove_metadata: update.remove_metadata.clone(),
        ..IssueUpdate::default()
    };
    *update == metadata_only
}

pub fn close(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: CloseArgs = args::parse(value.as_object())?;
    if args.force == Some(true) {
        require_confirm(args.confirm, "close with force")?;
    }
    let now = rbd_core::now_rfc3339_millis();
    let force = args.force.unwrap_or(false);
    let batch = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::close_issues(conn, &args.ids, args.reason.as_deref(), force, &now)
    })?;
    if batch.refused.is_empty() {
        return serialize(&batch);
    }
    let message = batch
        .refused
        .iter()
        .map(|refusal| refusal.message())
        .collect::<Vec<_>>()
        .join("; ");
    let mut closed_ids: Vec<String> = batch
        .closed
        .iter()
        .map(|digest| digest.id.clone())
        .collect();
    closed_ids.sort();
    Err(Error::Blocked(message).with_details(json!({
        "closed": closed_ids,
        "refused": batch.refused,
    })))
}

pub fn claim(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: ClaimArgs = args::parse(value.as_object())?;
    let now = rbd_core::now_rfc3339_millis();
    let result = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::claim_issue(conn, &args.id, &state.actor, &now)
    })?;
    serialize(&result)
}

pub fn dep(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: DepArgs = args::parse(value.as_object())?;
    let now = rbd_core::now_rfc3339_millis();
    match args.action.as_str() {
        "add" => {
            let (from, type_, to) = edge_args(&args)?;
            let edge = rbd_core::with_store_write(&state.workspace.data, |conn| {
                rbd_core::dep_add(conn, &from, &type_, &to, &state.actor, &now)
            })?;
            serialize(&edge)
        }
        "rm" => {
            let (from, type_, to) = edge_args(&args)?;
            let edge = rbd_core::with_store_write(&state.workspace.data, |conn| {
                rbd_core::dep_remove(conn, &from, &type_, &to, &now)
            })?;
            serialize(&edge)
        }
        "list" => {
            let id = args
                .id
                .ok_or_else(|| Error::Usage("dep action \"list\" needs id".to_string()))?;
            let edges = rbd_core::with_store_read(&state.workspace.data, |conn| {
                rbd_core::dep_list(conn, &id)
            })?;
            serialize(&edges)
        }
        other => Err(Error::Usage(format!(
            "unknown dep action {other:?}; expected add, rm or list"
        ))),
    }
}

fn edge_args(args: &DepArgs) -> Result<(String, String, String)> {
    match (&args.from, &args.r#type, &args.to) {
        (Some(from), Some(type_), Some(to)) => Ok((from.clone(), type_.clone(), to.clone())),
        _ => Err(Error::Usage(format!(
            "dep action {:?} needs from, type and to",
            args.action
        ))),
    }
}

pub fn comment(state: &ServerState, value: serde_json::Value) -> Result<serde_json::Value> {
    let args: CommentArgs = args::parse(value.as_object())?;
    let now = rbd_core::now_rfc3339_millis();
    match args.action.as_str() {
        "add" => {
            let issue = args
                .issue
                .as_deref()
                .ok_or_else(|| Error::Usage("comment action \"add\" needs issue".to_string()))?;
            let text = args
                .text
                .as_deref()
                .ok_or_else(|| Error::Usage("comment action \"add\" needs text".to_string()))?;
            let comment = rbd_core::with_store_write(&state.workspace.data, |conn| {
                rbd_core::add_comment(conn, issue, text, &state.actor, &now)
            })?;
            serialize(&comment)
        }
        "list" => {
            let issue = args
                .issue
                .as_deref()
                .ok_or_else(|| Error::Usage("comment action \"list\" needs issue".to_string()))?;
            let comments = rbd_core::with_store_read(&state.workspace.data, |conn| {
                rbd_core::list_comments(conn, issue)
            })?;
            serialize(&comments)
        }
        other => Err(Error::Usage(format!(
            "unknown comment action {other:?}; expected add or list"
        ))),
    }
}
