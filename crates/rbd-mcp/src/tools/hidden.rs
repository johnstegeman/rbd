//! The hidden tools — the long tail reached through `discover_tools` and
//! `get_tool_info`, still registered and callable by name: `reopen`,
//! `release`, the `gate_*` and `wisp_*` families, memories, `sync`, `doctor`
//! and `export`. Each handler parses its arguments, calls `rbd-core` (under
//! the shared or exclusive lock, or directly for the store-taking operations
//! that lock internally) and returns the CLI's `--json` `data`.

use rbd_core::{DoctorOptions, Error, NewIssue, Result, SyncOptions, DEFAULT_STALE_DAYS};
use rmcp::schemars;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::tools::{require_confirm, serialize};
use crate::{args, result, ServerState};

/// The cap on the whole serialized `export` result as the client receives it.
const EXPORT_CAP: usize = 1_048_576;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ReopenArgs {
    pub id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ReleaseArgs {
    pub id: String,
    pub force: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GateAddArgs {
    pub issue: String,
    pub reason: Option<String>,
    #[serde(rename = "type")]
    pub r#type: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GateListArgs {
    pub issue: Option<String>,
    pub all: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GateResolveArgs {
    pub gate_id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WispCreateArgs {
    pub title: String,
    #[serde(rename = "type")]
    pub r#type: Option<String>,
    pub priority: Option<i64>,
    pub description: Option<String>,
    pub design: Option<String>,
    pub acceptance: Option<String>,
    pub notes: Option<String>,
    pub label: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WispListArgs {
    pub all: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WispShowArgs {
    pub id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WispCloseArgs {
    pub id: String,
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WispPromoteArgs {
    pub id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WispDeleteArgs {
    pub id: String,
    pub confirm: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WispGcArgs {
    pub age: Option<String>,
    pub abandoned: Option<bool>,
    pub force: Option<bool>,
    pub confirm: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct RememberArgs {
    pub text: String,
    pub key: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct RecallArgs {
    pub key: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct MemoriesArgs {
    pub query: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ForgetArgs {
    pub key: String,
    pub confirm: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct SyncArgs {
    pub dry_run: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct DoctorArgs {
    pub fix: Option<bool>,
    pub stale_days: Option<i64>,
    pub conflicts: Option<bool>,
    pub clear_conflicts: Option<bool>,
    pub confirm: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ExportArgs {
    pub include_wisps: Option<bool>,
}

pub fn reopen(state: &ServerState, value: Value) -> Result<Value> {
    let args: ReopenArgs = args::parse(value.as_object())?;
    let now = rbd_core::now_rfc3339_millis();
    let digest = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::reopen_issue(conn, &args.id, &now)
    })?;
    serialize(&digest)
}

pub fn release(state: &ServerState, value: Value) -> Result<Value> {
    let args: ReleaseArgs = args::parse(value.as_object())?;
    let now = rbd_core::now_rfc3339_millis();
    let result = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::release_issue(
            conn,
            &args.id,
            &state.actor,
            args.force.unwrap_or(false),
            &now,
        )
    })?;
    serialize(&result)
}

pub fn gate_add(state: &ServerState, value: Value) -> Result<Value> {
    let args: GateAddArgs = args::parse(value.as_object())?;
    let now = rbd_core::now_rfc3339_millis();
    let gate = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::add_gate(
            conn,
            &args.issue,
            args.reason.as_deref(),
            args.r#type.as_deref().unwrap_or("human"),
            &state.actor,
            &now,
        )
    })?;
    serialize(&gate)
}

pub fn gate_list(state: &ServerState, value: Value) -> Result<Value> {
    let args: GateListArgs = args::parse(value.as_object())?;
    let gates = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::list_gates(conn, args.issue.as_deref(), args.all.unwrap_or(false))
    })?;
    serialize(&gates)
}

pub fn gate_resolve(state: &ServerState, value: Value) -> Result<Value> {
    let args: GateResolveArgs = args::parse(value.as_object())?;
    let now = rbd_core::now_rfc3339_millis();
    let resolution = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::resolve_gate(conn, &args.gate_id, &now)
    })?;
    serialize(&resolution)
}

pub fn wisp_create(state: &ServerState, value: Value) -> Result<Value> {
    let args: WispCreateArgs = args::parse(value.as_object())?;
    let new = NewIssue {
        title: args.title,
        type_: args.r#type,
        priority: args.priority,
        description: args.description,
        design: args.design,
        acceptance: args.acceptance,
        notes: args.notes,
        parent: None,
        labels: args.label.unwrap_or_default(),
        external_ref: None,
    };
    let now = rbd_core::now_rfc3339_millis();
    let digest = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::create_wisp(conn, &new, &state.workspace.prefix, &state.actor, &now)
    })?;
    serialize(&digest)
}

pub fn wisp_list(state: &ServerState, value: Value) -> Result<Value> {
    let args: WispListArgs = args::parse(value.as_object())?;
    let wisps = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::list_wisps(conn, args.all.unwrap_or(false))
    })?;
    serialize(&wisps)
}

pub fn wisp_show(state: &ServerState, value: Value) -> Result<Value> {
    let args: WispShowArgs = args::parse(value.as_object())?;
    let wisp = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::show_wisp(conn, &args.id, &state.workspace.prefix)
    })?;
    serialize(&wisp)
}

pub fn wisp_close(state: &ServerState, value: Value) -> Result<Value> {
    let args: WispCloseArgs = args::parse(value.as_object())?;
    let now = rbd_core::now_rfc3339_millis();
    let digest = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::close_wisp(
            conn,
            &args.id,
            &state.workspace.prefix,
            args.reason.as_deref(),
            &now,
        )
    })?;
    serialize(&digest)
}

pub fn wisp_promote(state: &ServerState, value: Value) -> Result<Value> {
    let args: WispPromoteArgs = args::parse(value.as_object())?;
    let now = rbd_core::now_rfc3339_millis();
    let outcome = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::promote_wisp(conn, &args.id, &state.workspace.prefix, &now)
    })?;
    serialize(&outcome)
}

pub fn wisp_delete(state: &ServerState, value: Value) -> Result<Value> {
    let args: WispDeleteArgs = args::parse(value.as_object())?;
    require_confirm(args.confirm, "wisp_delete")?;
    rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::delete_wisp(conn, &args.id, &state.workspace.prefix)
    })?;
    serialize(&())
}

pub fn wisp_gc(state: &ServerState, value: Value) -> Result<Value> {
    let args: WispGcArgs = args::parse(value.as_object())?;
    let age_text = args.age.unwrap_or_else(|| "24h".to_string());
    let age = rbd_core::parse_wisp_age(&age_text)?;
    let abandoned = args.abandoned.unwrap_or(false);
    let force = args.force.unwrap_or(false);
    if force {
        require_confirm(args.confirm, "wisp_gc with force")?;
    }
    let now = rbd_core::now_rfc3339_millis();
    let outcome = if force {
        rbd_core::with_store_write(&state.workspace.data, |conn| {
            rbd_core::wisp_gc(conn, age, &age_text, abandoned, true, &now)
        })?
    } else {
        rbd_core::with_store_read(&state.workspace.data, |conn| {
            rbd_core::wisp_gc(conn, age, &age_text, abandoned, false, &now)
        })?
    };
    serialize(&outcome)
}

pub fn remember(state: &ServerState, value: Value) -> Result<Value> {
    let args: RememberArgs = args::parse(value.as_object())?;
    let now = rbd_core::now_rfc3339_millis();
    let outcome = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::remember(conn, &args.text, args.key.as_deref(), &now)
    })?;
    serialize(&outcome)
}

pub fn recall(state: &ServerState, value: Value) -> Result<Value> {
    let args: RecallArgs = args::parse(value.as_object())?;
    let memory = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::recall(conn, &args.key)
    })?;
    serialize(&memory)
}

pub fn memories(state: &ServerState, value: Value) -> Result<Value> {
    let args: MemoriesArgs = args::parse(value.as_object())?;
    let memories = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::list_memories(conn, args.query.as_deref())
    })?;
    serialize(&memories)
}

pub fn forget(state: &ServerState, value: Value) -> Result<Value> {
    let args: ForgetArgs = args::parse(value.as_object())?;
    require_confirm(args.confirm, "forget")?;
    rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::forget(conn, &args.key)
    })?;
    serialize(&())
}

pub fn sync(state: &ServerState, value: Value) -> Result<Value> {
    let args: SyncArgs = args::parse(value.as_object())?;
    let config = rbd_core::Config::load(&state.workspace.store)?;
    let options = SyncOptions {
        store: state.workspace.store.clone(),
        data: state.workspace.data.clone(),
        remote: (!config.remote.is_empty()).then(|| config.remote.clone()),
        actor: state.actor.clone(),
    };
    if args.dry_run.unwrap_or(false) {
        let outcome = rbd_core::sync_dry_run(&options)?;
        return serialize(&outcome);
    }
    let outcome = rbd_core::sync_store(&options)?;
    serialize(&outcome)
}

pub fn doctor(state: &ServerState, value: Value) -> Result<Value> {
    let args: DoctorArgs = args::parse(value.as_object())?;
    let fix = args.fix.unwrap_or(false);
    let conflicts = args.conflicts.unwrap_or(false);
    let clear = args.clear_conflicts.unwrap_or(false);
    if conflicts && (fix || args.stale_days.is_some()) {
        return Err(Error::Usage(
            "doctor conflicts cannot be combined with fix or stale_days".to_string(),
        ));
    }
    if clear && (fix || args.stale_days.is_some() || conflicts) {
        return Err(Error::Usage(
            "doctor clear_conflicts cannot be combined with fix, stale_days or conflicts"
                .to_string(),
        ));
    }
    if fix || clear {
        require_confirm(args.confirm, "doctor with fix or clear_conflicts")?;
    }
    if conflicts {
        let records = rbd_core::doctor_conflicts(&state.workspace.store)?;
        return serialize(&records);
    }
    if clear {
        let cleared = rbd_core::clear_conflicts(&state.workspace.store)?;
        return serialize(&cleared);
    }
    let now = rbd_core::now_rfc3339_millis();
    let report = rbd_core::doctor(
        &state.workspace.store,
        &DoctorOptions {
            fix,
            stale_days: args.stale_days.unwrap_or(DEFAULT_STALE_DAYS),
        },
        &state.actor,
        &now,
    )?;
    serialize(&report)
}

pub fn export(state: &ServerState, value: Value) -> Result<Value> {
    let args: ExportArgs = args::parse(value.as_object())?;
    let lines = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::export_lines(conn, args.include_wisps.unwrap_or(false))
    })?;
    if export_size(&lines) <= EXPORT_CAP {
        return Ok(export_value(&lines, false));
    }
    // The largest prefix whose whole result fits the cap; the empty prefix
    // always fits, and the full list does not.
    let mut lo = 0usize;
    let mut hi = lines.len();
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if export_size(&lines[..mid]) <= EXPORT_CAP {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(export_value(&lines[..lo], true))
}

fn export_value(lines: &[String], truncated: bool) -> Value {
    json!({
        "format": "jsonl",
        "text": join_lines(lines),
        "truncated": truncated,
    })
}

/// The bytes of the whole serialized `CallToolResult` for these lines. Measured
/// with `truncated: false` (one byte longer than `true`), so a prefix that fits
/// here fits with either flag.
fn export_size(lines: &[String]) -> usize {
    let result = result::ok_value(export_value(lines, false));
    serde_json::to_string(&result)
        .expect("an export result serializes")
        .len()
}

fn join_lines(lines: &[String]) -> String {
    let capacity = lines.iter().map(|line| line.len() + 1).sum();
    let mut text = String::with_capacity(capacity);
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    text
}
