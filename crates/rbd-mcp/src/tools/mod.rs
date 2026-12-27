//! The tool registry: each tool's name, one-line summary, annotation flags,
//! schema function and handler, in the contract's order.

use std::sync::Arc;

use rbd_core::Result;
use rmcp::model::ToolAnnotations;
use serde_json::{Map, Value};

use crate::ServerState;

pub mod read;

pub mod write;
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
        summary: "Return ready open issues (unblocked digests) paged as {items, next_cursor}; limit default 50, max 200.",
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
        summary: "Return issue digests filtered by status, type, assignee, label, priority or all, paged as {items, next_cursor}.",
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
        summary: "Create an issue from the given fields and return its digest.",
        hidden: false,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<write::CreateArgs>,
        run: write::create,
    },
    ToolSpec {
        name: "update",
        summary: "Update one issue's fields, status or labels and return its updated digest.",
        hidden: false,
        read_only: false,
        destructive: false,
        open_world: false,
        schema: schema_of::<write::UpdateArgs>,
        run: write::update,
    },
    ToolSpec {
        name: "close",
        summary: "Close an issue, optionally with a reason, and return its digest.",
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

/// When this environment variable names a tool, [`check_panic_seam`] panics
/// inside the blocking closure, so the panic mapping can be tested in a real
/// process.
pub const PANIC_ENV: &str = "RBD_MCP_PANIC_TOOL";

/// Test seam: panic when `PANIC_ENV` equals `name`. Called inside the
/// `spawn_blocking` closure, exactly where a real handler panic would happen.
pub fn check_panic_seam(name: &str) {
    if std::env::var(PANIC_ENV).as_deref() == Ok(name) {
        panic!("panic seam triggered for {name}");
    }
}
