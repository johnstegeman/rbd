//! The hidden tools — the long tail reached through `discover_tools` and
//! `get_tool_info`, still registered and callable by name: `reopen`,
//! `release`, the `gate_*` and `wisp_*` families, memories, `sync`, `doctor`,
//! `export` and the molecule tools (`mol_pour`, `mol_show`, `mol_current`,
//! `formula_list`) and the read-only hygiene tools (`stale`, `lint`). Each
//! handler parses its arguments, calls `rbd-core` (under
//! the shared or exclusive lock, or directly for the store-taking operations
//! that lock internally) and returns the CLI's `--json` `data`.

use std::collections::BTreeMap;

use rbd_core::{
    DoctorOptions, Error, GateFields, NewIssue, PourRequest, Result, SyncOptions,
    DEFAULT_STALE_DAYS, DEFAULT_WISP_GC_AGE,
};
use rmcp::schemars;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::tools::{require_confirm, serialize};
use crate::{args, result, ServerState};

/// The cap on the whole serialized `export` result as the client receives it.
const EXPORT_CAP: usize = 1_048_576;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReopenArgs {
    pub ids: Vec<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseArgs {
    pub id: String,
    pub force: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateAddArgs {
    pub issue: String,
    pub reason: Option<String>,
    #[serde(rename = "type")]
    pub r#type: Option<String>,
    pub timeout: Option<String>,
    #[serde(rename = "await_id")]
    pub await_id: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateListArgs {
    pub issue: Option<String>,
    pub all: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateResolveArgs {
    pub gate_id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WispCreateArgs {
    pub title: String,
    #[serde(rename = "type")]
    #[schemars(schema_with = "crate::tools::issue_type_schema")]
    pub r#type: Option<String>,
    pub priority: Option<i64>,
    pub description: Option<String>,
    pub design: Option<String>,
    pub acceptance: Option<String>,
    pub notes: Option<String>,
    pub label: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WispListArgs {
    pub all: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WispShowArgs {
    pub id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WispCloseArgs {
    pub id: String,
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WispPromoteArgs {
    pub id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WispDeleteArgs {
    pub id: String,
    pub confirm: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WispGcArgs {
    pub age: Option<String>,
    pub abandoned: Option<bool>,
    pub force: Option<bool>,
    pub confirm: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RememberArgs {
    pub text: String,
    pub key: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecallArgs {
    pub key: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoriesArgs {
    pub query: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForgetArgs {
    pub key: String,
    pub confirm: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SyncArgs {
    pub dry_run: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DoctorArgs {
    pub fix: Option<bool>,
    pub stale_days: Option<i64>,
    pub conflicts: Option<bool>,
    pub clear_conflicts: Option<bool>,
    pub confirm: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportArgs {
    pub include_wisps: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MolPourArgs {
    pub name: String,
    /// Reads that one formula file instead of searching the formula path.
    pub file: Option<String>,
    /// Variable name to value: the formula's `{{name}}` placeholders.
    pub var: Option<BTreeMap<String, String>>,
    /// Labels applied to the root and every step.
    pub label: Option<Vec<String>>,
    /// Refuses when an unfinished molecule already carries this label, and
    /// also labels the new molecule with it.
    pub unique_label: Option<String>,
    pub dry_run: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MolShowArgs {
    pub id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MolCurrentArgs {
    pub root: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FormulaListArgs {}

pub fn reopen(state: &ServerState, value: Value) -> Result<Value> {
    let args: ReopenArgs = args::parse(value.as_object())?;
    if args.ids.is_empty() {
        return Err(Error::Usage("reopen needs at least one id".to_string()));
    }
    let now = rbd_core::now_rfc3339_millis();
    let batch = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::reopen_issues(conn, &args.ids, &now)
    })?;
    serialize(&batch.into_result()?)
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
    let mut fields = GateFields::human();
    if let Some(type_) = args.r#type {
        fields.type_ = type_;
    }
    fields.timeout = args.timeout;
    fields.await_id = args.await_id;
    let now = rbd_core::now_rfc3339_millis();
    let gate = rbd_core::with_store_write(&state.workspace.data, |conn| {
        rbd_core::add_gate_fields(
            conn,
            &args.issue,
            args.reason.as_deref(),
            &fields,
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
        set_metadata: Vec::new(),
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
    let age_text = args.age.unwrap_or_else(|| DEFAULT_WISP_GC_AGE.to_string());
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
    let options =
        SyncOptions::from_store(&state.workspace.store, &state.workspace.data, &state.actor)?;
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
    if let Some(stale_days) = args.stale_days {
        if stale_days < 0 {
            return Err(Error::Usage(format!(
                "doctor stale_days must not be negative (got {stale_days})"
            )));
        }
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
    let (keep, truncated) = cap_prefix(&lines);
    Ok(export_value(&lines[..keep], truncated))
}

fn export_value(lines: &[String], truncated: bool) -> Value {
    json!({
        "format": "jsonl",
        "text": join_lines(lines),
        "truncated": truncated,
    })
}

/// The bytes of the whole serialized `CallToolResult` for these lines. Measured
/// with `truncated: false` (two bytes longer than `true`: one in
/// `structuredContent` and one in the text item), so a prefix that fits here
/// fits with either flag.
fn export_size(lines: &[String]) -> usize {
    export_size_with(lines, false)
}

/// [`export_size`] with an explicit `truncated` flag (the test measure).
fn export_size_with(lines: &[String], truncated: bool) -> usize {
    let result = result::ok_value(export_value(lines, truncated));
    serde_json::to_string(&result)
        .expect("an export result serializes")
        .len()
}

/// The bytes one line adds to the serialized `CallToolResult`: its text
/// JSON-escaped once inside `structuredContent` and escaped again inside the
/// duplicate text item, plus the newline joining it to the next line. JSON
/// string escaping is per character, so the per-line costs add up to the
/// whole.
fn line_cost(line: &str) -> usize {
    let chunk = format!("{line}\n");
    let once = serde_json::to_string(&chunk).expect("a line serializes");
    let once_body = &once[1..once.len() - 1];
    let twice = serde_json::to_string(once_body).expect("an escaped line serializes");
    (once.len() - 2) + (twice.len() - 2)
}

/// The lines the cap admits and whether anything was cut: the whole list
/// while it fits, else the largest prefix whose serialized result fits. The
/// fixed overhead is measured once and each line costs [`line_cost`], so one
/// `export` call is linear in the size of the text rather than a binary
/// search that re-serializes growing prefixes.
fn cap_prefix(lines: &[String]) -> (usize, bool) {
    let mut size = export_size(&[]);
    for (index, line) in lines.iter().enumerate() {
        size += line_cost(line);
        if size > EXPORT_CAP {
            return (index, true);
        }
    }
    (lines.len(), false)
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

pub fn mol_pour(state: &ServerState, value: Value) -> Result<Value> {
    let args: MolPourArgs = args::parse(value.as_object())?;
    let request = PourRequest {
        name: args.name,
        file: args.file.map(Into::into),
        vars: args
            .var
            .map(|vars| vars.into_iter().collect())
            .unwrap_or_default(),
        labels: args.label.unwrap_or_default(),
        unique_label: args.unique_label,
        dry_run: args.dry_run.unwrap_or(false),
    };
    let now = rbd_core::now_rfc3339_millis();
    // A real pour holds the exclusive lock so the `--unique-label` guard
    // reads the store in the same transaction as the new notes; a dry run
    // writes nothing, so it runs under the shared lock as the CLI's does.
    let pour = |conn: &mut _| {
        rbd_core::mol_pour(
            conn,
            &state.workspace.store,
            &request,
            &state.workspace.prefix,
            &state.actor,
            &now,
        )
    };
    let outcome = if request.dry_run {
        rbd_core::with_store_read(&state.workspace.data, pour)?
    } else {
        rbd_core::with_store_write(&state.workspace.data, pour)?
    };
    serialize(&outcome)
}

pub fn mol_show(state: &ServerState, value: Value) -> Result<Value> {
    let args: MolShowArgs = args::parse(value.as_object())?;
    let show = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::mol_show(conn, &args.id)
    })?;
    serialize(&show)
}

pub fn mol_current(state: &ServerState, value: Value) -> Result<Value> {
    let args: MolCurrentArgs = args::parse(value.as_object())?;
    let frames = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::mol_current(conn, args.root.as_deref())
    })?;
    serialize(&frames)
}

pub fn formula_list(state: &ServerState, value: Value) -> Result<Value> {
    // `FormulaListArgs` has no fields; parsing still rejects unknown keys.
    args::parse::<FormulaListArgs>(value.as_object())?;
    let hits = rbd_core::list_formulas(&state.workspace.store)?;
    serialize(&hits)
}
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StaleArgs {
    pub days: Option<i64>,
    pub status: Option<String>,
    pub limit: Option<i64>,
    pub label: Option<crate::args::OneOrMany>,
    pub label_any: Option<crate::args::OneOrMany>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LintArgs {
    pub ids: Option<Vec<String>>,
    pub status: Option<String>,
    #[serde(rename = "type")]
    #[schemars(schema_with = "crate::tools::issue_type_schema")]
    pub r#type: Option<String>,
}

pub fn stale(state: &ServerState, value: Value) -> Result<Value> {
    let args: StaleArgs = args::parse(value.as_object())?;
    let filter = rbd_core::StaleFilter {
        days: args.days.unwrap_or(rbd_core::STALE_DEFAULT_DAYS),
        status: args.status,
        limit: args.limit.unwrap_or(rbd_core::STALE_DEFAULT_LIMIT),
        labels: args
            .label
            .map(crate::args::OneOrMany::values)
            .unwrap_or_default(),
        label_any: args
            .label_any
            .map(crate::args::OneOrMany::values)
            .unwrap_or_default(),
    };
    let now = rbd_core::now_unix_millis();
    let report = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::stale_issues(conn, &filter, now)
    })?;
    serialize(&report)
}

pub fn lint(state: &ServerState, value: Value) -> Result<Value> {
    let args: LintArgs = args::parse(value.as_object())?;
    // The lint rules (and their `lint_sections_<type>` config keys) are read
    // by `lint` only, so a bad key is exit 6 here and nowhere else (ADR 0019).
    let config = rbd_core::Config::load(&state.workspace.store)?;
    let rules = rbd_core::LintRules::from_config(&config)?;
    let filter = rbd_core::LintFilter {
        ids: args.ids.unwrap_or_default(),
        status: args.status,
        type_: args.r#type,
    };
    let report = rbd_core::with_store_read(&state.workspace.data, |conn| {
        rbd_core::lint_issues(conn, &rules, &filter)
    })?;
    serialize(&report)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn sample_lines() -> Vec<String> {
        vec![
            r#"{"kind":"issue","id":"rbd-0001","title":"plain"}"#.to_string(),
            "{\"kind\":\"issue\",\"title\":\"quote \\\" backslash \\\\ tab \\t ctl \\u0001\"}"
                .to_string(),
            // A line with raw control bytes (a literal 0x01 and a tab), not
            // their already-escaped spelling: escaping happens on serialize.
            "{\"kind\":\"issue\",\"title\":\"raw ctl \u{0001} tab \t\"}".to_string(),
            "{\"kind\":\"comment\",\"text\":\"héllo — ünïcode ✓\"}".to_string(),
            format!("{{\"kind\":\"memory\",\"text\":\"{}\"}}", "x".repeat(1000)),
        ]
    }

    #[test]
    fn linear_export_size_matches_the_serialized_size() {
        let lines = sample_lines();
        let mut size = export_size(&[]);
        for (index, line) in lines.iter().enumerate() {
            size += line_cost(line);
            let prefix = &lines[..=index];
            assert_eq!(size, export_size(prefix), "prefix of {}", index + 1);
            // `truncated: false` is two bytes longer than `true`: one in
            // `structuredContent` and one in the duplicate text item.
            assert_eq!(
                size,
                export_size_with(prefix, true) + 2,
                "truncated prefix of {}",
                index + 1
            );
        }
    }

    #[test]
    fn cap_prefix_picks_the_largest_prefix_that_fits() {
        let lines: Vec<String> = (0..6)
            .map(|i| {
                format!(
                    "{{\"kind\":\"issue\",\"id\":\"rbd-{i}\",\"text\":\"{}\"}}",
                    "a\\\"\u{0001}".repeat(12_000)
                )
            })
            .collect();
        let (keep, truncated) = cap_prefix(&lines);
        assert!(truncated);
        assert!(keep > 0 && keep < lines.len(), "keep {keep}");
        let overhead = export_size(&[]);
        let fitted = overhead
            + lines[..keep]
                .iter()
                .map(|line| line_cost(line))
                .sum::<usize>();
        assert!(fitted <= EXPORT_CAP, "fitted {fitted}");
        let result = result::ok_value(export_value(&lines[..keep], true));
        let size = serde_json::to_string(&result)
            .expect("an export result serializes")
            .len();
        assert!(size <= EXPORT_CAP, "serialized {size}");
        let next = fitted + line_cost(&lines[keep]);
        assert!(next > EXPORT_CAP, "the next line would still fit: {next}");
    }

    #[test]
    fn cap_prefix_keeps_everything_when_it_fits() {
        let lines = sample_lines();
        assert_eq!(cap_prefix(&lines), (lines.len(), false));
    }
}
