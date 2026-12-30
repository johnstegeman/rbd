//! The tool registry: each tool's name, one-line summary, annotation flags,
//! schema function and handler, in the contract's order.

use std::sync::Arc;

use rbd_core::Result;
use rmcp::model::ToolAnnotations;
use serde_json::{Map, Value};

use crate::ServerState;

pub mod read;

pub mod write;

pub mod discover;
pub mod hidden;
/// One tool's static description and handler. Hidden tools stay registered
/// and callable by name; only the initial `tools/list` leaves them out.
pub struct ToolSpec {
    pub name: &'static str,
    pub summary: &'static str,
    pub hidden: bool,
    pub read_only: bool,
    pub destructive: bool,
    pub open_world: bool,
    pub schema: fn() -> Arc<Map<String, Value>>,
    pub run: fn(&ServerState, Value) -> Result<Value>,
}

pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "ready",
        summary: "Return ready open issues (unblocked digests), optionally with wisps (include_wisps), label filters (label, label_any) and without molecule steps (exclude_molecule_steps), paged as {items, next_cursor}; with mol (a molecule root or step) return that molecule as {molecule_id, molecule_title, total_steps, ready_steps, steps} (cursor is not accepted with mol, and mol with exclude_molecule_steps is a usage error); limit default 50, max 200.",
        hidden: false,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<read::ReadyArgs>,
        run: read::ready,
    },
    ToolSpec {
        name: "blocked",
        summary: "Return blocked open issues with their reasons paged as {items, next_cursor}; limit default 50, max 200.",
        hidden: false,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<read::BlockedArgs>,
        run: read::blocked,
    },
    ToolSpec {
        name: "list",
        summary: "Return issue digests filtered by status, type, assignee, label, label_any, priority, all or include_wisps, and without molecule steps (exclude_molecule_steps), paged as {items, next_cursor}.",
        hidden: false,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<read::ListArgs>,
        run: read::list,
    },
    ToolSpec {
        name: "show",
        summary: "Return one issue in full (fields, edges, comment count), optionally with its comments.",
        hidden: false,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<read::ShowArgs>,
        run: read::show,
    },
    ToolSpec {
        name: "create",
        summary: "Create an issue from the given fields and return its digest; set_metadata is a flat object of metadata keys to string values.",
        hidden: false,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<write::CreateArgs>,
        run: write::create,
    },
    ToolSpec {
        name: "update",
        summary: "Update one issue's fields, status, labels or metadata (set_metadata, remove_metadata) and return its digest; a gate id takes metadata only and returns the gate row.",
        hidden: false,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<write::UpdateArgs>,
        run: write::update,
    },
    ToolSpec {
        name: "close",
        summary: "Close one or more issues; refuses a blocked or gate-held issue unless force is true (force needs confirm: true).",
        hidden: false,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<write::CloseArgs>,
        run: write::close,
    },
    ToolSpec {
        name: "claim",
        summary: "Claim an open issue for the server's actor and return its digest with changed.",
        hidden: false,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<write::ClaimArgs>,
        run: write::claim,
    },
    ToolSpec {
        name: "dep",
        summary: "Add, remove or list an issue's dependency edge; action is add, rm or list.",
        hidden: false,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<write::DepArgs>,
        run: write::dep,
    },
    ToolSpec {
        name: "comment",
        summary: "Add a comment to an issue or list its comments; action is add or list.",
        hidden: false,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<write::CommentArgs>,
        run: write::comment,
    },
    ToolSpec {
        name: "context",
        summary: "Return the session briefing (prime data: counts, ready work, memories and text); mode is full (default) or lean.",
        hidden: false,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<read::ContextArgs>,
        run: read::context,
    },
    ToolSpec {
        name: "stats",
        summary: "Return store counts: issues by status and type, ready, blocked, gates, comments, memories and wisps.",
        hidden: false,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<read::StatsArgs>,
        run: read::stats,
    },
    ToolSpec {
        name: "discover_tools",
        summary: "List the hidden tools as {name, summary}, optionally filtered by a substring of the name or summary.",
        hidden: false,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<discover::DiscoverToolsArgs>,
        run: discover::discover_tools,
    },
    ToolSpec {
        name: "get_tool_info",
        summary: "Return one tool's name, one-line description and input JSON Schema.",
        hidden: false,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<discover::GetToolInfoArgs>,
        run: discover::get_tool_info,
    },
    ToolSpec {
        name: "reopen",
        summary: "Reopen one or more closed issues.",
        hidden: true,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::ReopenArgs>,
        run: hidden::reopen,
    },
    ToolSpec {
        name: "release",
        summary: "Release a claim on an issue (force releases another actor's claim) and return its digest.",
        hidden: true,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::ReleaseArgs>,
        run: hidden::release,
    },
    ToolSpec {
        name: "gate_add",
        summary: "Add a pending human gate to an open issue and return the gate.",
        hidden: true,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::GateAddArgs>,
        run: hidden::gate_add,
    },
    ToolSpec {
        name: "gate_list",
        summary: "List gates, optionally for one issue (all includes passed gates and closed issues).",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::GateListArgs>,
        run: hidden::gate_list,
    },
    ToolSpec {
        name: "gate_resolve",
        summary: "Mark a gate passed and return it with changed and issue_ready.",
        hidden: true,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::GateResolveArgs>,
        run: hidden::gate_resolve,
    },
    ToolSpec {
        name: "wisp_create",
        summary: "Create a local scratch wisp and return its digest.",
        hidden: true,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::WispCreateArgs>,
        run: hidden::wisp_create,
    },
    ToolSpec {
        name: "wisp_list",
        summary: "List open wisps (all includes closed wisps).",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::WispListArgs>,
        run: hidden::wisp_list,
    },
    ToolSpec {
        name: "wisp_show",
        summary: "Show one wisp in full.",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::WispShowArgs>,
        run: hidden::wisp_show,
    },
    ToolSpec {
        name: "wisp_close",
        summary: "Close a wisp, optionally with a reason, and return its digest.",
        hidden: true,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::WispCloseArgs>,
        run: hidden::wisp_close,
    },
    ToolSpec {
        name: "wisp_promote",
        summary: "Promote a wisp to a durable issue and return the wisp and issue ids.",
        hidden: true,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::WispPromoteArgs>,
        run: hidden::wisp_promote,
    },
    ToolSpec {
        name: "wisp_delete",
        summary: "Delete a wisp and its note; needs confirm: true.",
        hidden: true,
        read_only: false,
        destructive: true,
        open_world: false,
        schema: schema_of::<hidden::WispDeleteArgs>,
        run: hidden::wisp_delete,
    },
    ToolSpec {
        name: "wisp_gc",
        summary: "Collect old wisps: a dry run unless force is true (force needs confirm: true).",
        hidden: true,
        read_only: false,
        destructive: true,
        open_world: false,
        schema: schema_of::<hidden::WispGcArgs>,
        run: hidden::wisp_gc,
    },
    ToolSpec {
        name: "remember",
        summary: "Store a memory (optionally under a key) and return its key and changed.",
        hidden: true,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::RememberArgs>,
        run: hidden::remember,
    },
    ToolSpec {
        name: "recall",
        summary: "Return one memory by key.",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::RecallArgs>,
        run: hidden::recall,
    },
    ToolSpec {
        name: "memories",
        summary: "List memories, optionally filtered by a query substring.",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::MemoriesArgs>,
        run: hidden::memories,
    },
    ToolSpec {
        name: "forget",
        summary: "Delete one memory by key; needs confirm: true.",
        hidden: true,
        read_only: false,
        destructive: true,
        open_world: false,
        schema: schema_of::<hidden::ForgetArgs>,
        run: hidden::forget,
    },
    ToolSpec {
        name: "sync",
        summary: "Sync the store with its configured remote (dry_run reports without writing).",
        hidden: true,
        read_only: false,
        destructive: false,
        open_world: true,
        schema: schema_of::<hidden::SyncArgs>,
        run: hidden::sync,
    },
    ToolSpec {
        name: "doctor",
        summary: "Run store checks; fix repairs, conflicts lists conflict records, clear_conflicts clears them (fix and clear_conflicts need confirm: true).",
        hidden: true,
        read_only: false,
        destructive: true,
        open_world: false,
        schema: schema_of::<hidden::DoctorArgs>,
        run: hidden::doctor,
    },
    ToolSpec {
        name: "export",
        summary: "Export the store as JSONL text, capped at 1 MiB with truncated: true.",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::ExportArgs>,
        run: hidden::export,
    },
    ToolSpec {
        name: "mol_pour",
        summary: "Pour a formula into a molecule and its step issues and return {root, formula, steps}; file reads that one formula file, var maps variable names to values, label adds labels, unique_label refuses when an unfinished molecule already carries it, dry_run reports without writing.",
        hidden: true,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::MolPourArgs>,
        run: hidden::mol_pour,
    },
    ToolSpec {
        name: "mol_show",
        summary: "Show one molecule (root or step id) as {root, steps, progress}; each step carries its digest row, needs and gate.",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::MolShowArgs>,
        run: hidden::mol_show,
    },
    ToolSpec {
        name: "mol_current",
        summary: "Return the molecule's current frame as a one-element array (root or step id; omitted picks the store's single unfinished molecule).",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::MolCurrentArgs>,
        run: hidden::mol_current,
    },
    ToolSpec {
        name: "formula_list",
        summary: "List the formula files on the search path as {name, description, version, source, shadowed} rows.",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::FormulaListArgs>,
        run: hidden::formula_list,
    },
    ToolSpec {
        name: "stale",
        summary: "List issues not updated within N days (default 30) as digest rows plus days_stale; status is open, in_progress, blocked or deferred.",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::StaleArgs>,
        run: hidden::stale,
    },
    ToolSpec {
        name: "lint",
        summary: "Report issues missing required sections (acceptance criteria on a task by default) as {total, issues, checked, results}.",
        hidden: true,
        read_only: true,
        destructive: false,
        open_world: false,
        schema: schema_of::<hidden::LintArgs>,
        run: hidden::lint,
    },
];

/// The tool registered under `name`, hidden or not.
pub fn find(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|spec| spec.name == name)
}

/// The tools `tools/list` shows: always-loaded ones, or every tool when
/// `include_hidden` is set.
pub fn visible(include_hidden: bool) -> Vec<&'static ToolSpec> {
    TOOLS
        .iter()
        .filter(|spec| include_hidden || !spec.hidden)
        .collect()
}

/// The MCP `Tool` for a spec, with all three annotation hints stated.
pub fn tool_of(spec: &ToolSpec) -> rmcp::model::Tool {
    let annotations = ToolAnnotations::new()
        .read_only(spec.read_only)
        .destructive(spec.destructive)
        .open_world(spec.open_world);
    rmcp::model::Tool::new(spec.name, spec.summary, (spec.schema)()).with_annotations(annotations)
}

/// The input JSON Schema of an argument struct, derived from the same Rust
/// type the handler parses.
pub fn schema_of<T: rmcp::schemars::JsonSchema>() -> Arc<Map<String, Value>> {
    let value =
        serde_json::to_value(rmcp::schemars::schema_for!(T)).expect("a JSON schema serializes");
    Arc::new(
        value
            .as_object()
            .expect("a JSON schema is a JSON object")
            .clone(),
    )
}

/// The schema of an issue-type argument: a string restricted to
/// [`rbd_core::TYPES`]. Attached with `#[schemars(schema_with = ...)]` to the
/// four `type` fields (`create`, `update`, `list`, `wisp_create`) so the
/// eight types are stated once and the MCP schemas cannot drift from the CLI.
pub fn issue_type_schema(_gen: &mut rmcp::schemars::SchemaGenerator) -> rmcp::schemars::Schema {
    rmcp::schemars::json_schema!({
        "type": "string",
        "enum": rbd_core::TYPES,
    })
}

/// Serialize a core result to the JSON value the protocol carries; a
/// serialization failure (impossible for `rbd-core`'s own types) is a tool error.
pub(crate) fn serialize<T: serde::Serialize>(value: &T) -> Result<Value> {
    serde_json::to_value(value).map_err(|err| {
        rbd_core::Error::Unexpected(format!("cannot serialize the tool result: {err}"))
    })
}

/// Refuse a destructive tool call unless the caller passed `confirm: true`:
/// the error names the operation and nothing has been written yet.
pub fn require_confirm(confirm: Option<bool>, what: &str) -> Result<()> {
    if confirm == Some(true) {
        Ok(())
    } else {
        Err(rbd_core::Error::Usage(format!(
            "{what} needs `confirm: true`; nothing was written"
        )))
    }
}
