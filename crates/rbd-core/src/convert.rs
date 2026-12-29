//! Conversion of a bd store into rbd (`rbd convert-from-bd`; contract
//! `docs/design/convert-from-bd.md` sections 2 to 8).
//!
//! The module has two layers. The pure mapping layer (no store and no
//! process) reads a bd export (JSONL), classifies each issue line and maps
//! bd's status, type, priority, timestamp, label, title, dropped-field,
//! dependency and gate tables onto rbd's, applies the six edge rules to the
//! dependency candidates, derives the gates the converted issues hold, plans
//! the comments, wisps and memories, runs the preflight, and assembles the
//! plan and the report of contract section 8. Built on top of it is the
//! store and process layer: the store reader and writer of contract section 9
//! and the `bd export` subprocess of contract section 1.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use relate::Connection;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::deps::{find_cycle, precedence_edge};
use crate::error::{Error, Result};
use crate::ids::{
    domain_digest_suffix, hash_length, label_shape_reason, MAX_ID_LEN, PADDED_BASE36_LEN,
    SHORT_ID_LEN,
};
use crate::issues::{
    list_of_strings, normalise_labels_collecting, opt_str, run, text, texts, DEFAULT_PRIORITY,
    DEFAULT_TYPE, TYPES,
};
use crate::lock::{exclusive, sleep_short_random, LockDeadline};
use crate::memories::{derive_key, is_valid_key, truncate_key, MAX_MEMORY_BYTES, SUFFIX_BASE_LEN};
use crate::store::{
    is_write_conflict, map_relate_error, open_within, refuse_unfinished_merge, OpenMode,
    WRITE_CONFLICT_RETRIES,
};
use crate::time::{format_rfc3339_millis, parse_rfc3339_any_millis};
/// The domain tag every id and digest a conversion derives hashes with, so a
/// converted record's derived id is deterministic and a re-run finds it.
pub const CONVERSION_TAG: &str = "convert-from-bd";

/// One line of a bd export, after dispatch on `_type`.
#[derive(Debug, Clone, PartialEq)]
pub enum Record {
    /// An issue line: `_type` absent, or `"issue"` (older bd versions write
    /// no `_type`).
    Issue(BdIssue),
    /// A memory line: `_type: "memory"`.
    Memory {
        /// The bd memory key, kept or derived by the conversion.
        key: String,
        /// The memory text.
        value: String,
    },
    /// Any other `_type`, which is skipped and counted under
    /// `skipped.unknown_type`.
    Unknown(String),
}

/// One bd issue line: its bd id and the whole JSON object as exported.
#[derive(Debug, Clone, PartialEq)]
pub struct BdIssue {
    /// The bd id (`<prefix>-<hash>`), kept as it is when the record converts.
    pub id: String,
    /// Every field of the export line, unchanged.
    pub map: Map<String, Value>,
}

impl BdIssue {
    /// The value of a non-empty string field: `None` when the field is
    /// missing, not a string, or the empty string.
    pub fn str(&self, key: &str) -> Option<String> {
        field_text(self.map.get(key))
    }

    /// The raw value of a field, whatever its JSON type.
    pub fn raw(&self, key: &str) -> Option<&Value> {
        self.map.get(key)
    }

    /// True only when the field is the JSON boolean `true`.
    pub fn bool(&self, key: &str) -> bool {
        self.map.get(key) == Some(&Value::Bool(true))
    }

    /// The string items of `labels`, in order. `null`, a non-array value or
    /// a non-string item is ignored rather than failing the line.
    pub fn labels(&self) -> Vec<String> {
        string_items(self.map.get("labels"))
    }

    /// The objects of the `dependencies` array as [`BdDependency`] values;
    /// `null`, a non-array value or a non-object item is ignored.
    pub fn dependencies(&self) -> Vec<BdDependency> {
        object_items(self.map.get("dependencies"))
            .map(BdDependency::from_map)
            .collect()
    }

    /// The objects of the `comments` array as [`BdComment`] values; `null`, a
    /// non-array value or a non-object item is ignored.
    pub fn comments(&self) -> Vec<BdComment> {
        object_items(self.map.get("comments"))
            .map(BdComment::from_map)
            .collect()
    }
}

/// One entry of a bd issue's `dependencies` array: `issue_id` depends on
/// `depends_on_id` with type `dep_type`.
#[derive(Debug, Clone, PartialEq)]
pub struct BdDependency {
    /// The dependent bd issue.
    pub issue_id: Option<String>,
    /// The bd issue it depends on.
    pub depends_on_id: Option<String>,
    /// The bd dependency type (`blocks`, `parent-child`, ...).
    pub dep_type: Option<String>,
    /// The bd timestamp the edge was created at.
    pub created_at: Option<String>,
    /// The actor that created the edge.
    pub created_by: Option<String>,
    /// The edge's bd metadata, unchanged (usually the JSON string `"{}"`).
    pub metadata: Option<Value>,
}

impl BdDependency {
    /// Read one dependency object; missing or non-string fields are absent.
    fn from_map(map: &Map<String, Value>) -> BdDependency {
        BdDependency {
            issue_id: field_text(map.get("issue_id")),
            depends_on_id: field_text(map.get("depends_on_id")),
            dep_type: field_text(map.get("type")),
            created_at: field_text(map.get("created_at")),
            created_by: field_text(map.get("created_by")),
            metadata: map
                .get("metadata")
                .filter(|value| !value.is_null())
                .cloned(),
        }
    }
}

/// One entry of a bd issue's `comments` array.
#[derive(Debug, Clone, PartialEq)]
pub struct BdComment {
    /// The bd comment id the rbd comment id is derived from.
    pub id: Option<String>,
    /// The bd author; the conversion writes `unknown` when absent.
    pub author: Option<String>,
    /// The bd timestamp the comment was written at.
    pub created_at: Option<String>,
    /// The comment text; an empty text is kept so the conversion can drop
    /// and count it.
    pub text: String,
}

impl BdComment {
    /// Read one comment object; missing fields are absent and a missing text
    /// is empty.
    fn from_map(map: &Map<String, Value>) -> BdComment {
        BdComment {
            id: field_text(map.get("id")),
            author: field_text(map.get("author")),
            created_at: field_text(map.get("created_at")),
            text: map
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }
    }
}

/// Parse a bd export: one JSON object per line (JSONL).
///
/// A leading UTF-8 BOM and `\r\n` line endings are tolerated and blank lines
/// are skipped. `_type` decides the record: absent or `"issue"` is an issue
/// line, `"memory"` a memory line, and any other value [`Record::Unknown`].
/// A line that is not valid JSON, or not a JSON object, is
/// [`Error::Validation`] (exit 6) naming the 1-based line number.
pub fn parse_export(text: &str) -> Result<Vec<Record>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut records = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let line_number = index + 1;
        let value: Value = serde_json::from_str(line).map_err(|err| {
            Error::Validation(format!(
                "bd export line {line_number} is not valid JSON: {err}"
            ))
        })?;
        let map = match value {
            Value::Object(map) => map,
            other => {
                return Err(Error::Validation(format!(
                    "bd export line {line_number} is not a JSON object (found {})",
                    json_kind(&other)
                )))
            }
        };
        let record = match map.get("_type") {
            None => issue_record(map),
            Some(Value::String(kind)) if kind == "issue" => issue_record(map),
            Some(Value::String(kind)) if kind == "memory" => Record::Memory {
                key: field_text(map.get("key")).unwrap_or_default(),
                value: map
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
            Some(Value::String(kind)) => Record::Unknown(kind.clone()),
            Some(other) => Record::Unknown(other.to_string()),
        };
        records.push(record);
    }
    Ok(records)
}

/// One issue line: its `id` (empty when missing or not a string) and the
/// whole JSON object.
fn issue_record(map: Map<String, Value>) -> Record {
    let id = map
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Record::Issue(BdIssue { id, map })
}

/// What a bd issue line becomes (contract section 4), first match wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Class {
    /// A gate: `issue_type` is `gate` or `await_type` is set.
    Gate,
    /// An infra bead: skipped and counted under `skipped.infra`. The string
    /// is the infra kind: the `issue_type` when it is one of the infra types,
    /// else `molecule` (for `mol_type`) or `event` (for `event_kind`).
    Infra(String),
    /// An ephemeral bead: becomes an rbd Wisp.
    Wisp,
    /// Everything else: becomes an rbd Issue.
    Issue,
}

/// The `issue_type` values that are infra beads, never issues.
const INFRA_TYPES: &[&str] = &[
    "message", "molecule", "agent", "role", "rig", "convoy", "event",
];

/// Classify a bd issue line in the contract's order: gate, then infra, then
/// wisp, then issue.
pub fn classify(issue: &BdIssue) -> Class {
    if issue.str("issue_type").as_deref() == Some("gate") || issue.str("await_type").is_some() {
        return Class::Gate;
    }
    if let Some(kind) = issue
        .str("issue_type")
        .filter(|kind| INFRA_TYPES.contains(&kind.as_str()))
    {
        return Class::Infra(kind);
    }
    if issue.str("mol_type").is_some() {
        return Class::Infra("molecule".to_string());
    }
    if issue.str("event_kind").is_some() {
        return Class::Infra("event".to_string());
    }
    if issue.bool("ephemeral") {
        return Class::Wisp;
    }
    Class::Issue
}

/// The rbd status and the notes one row of the status table yields
/// (contract section 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusMapping {
    /// The rbd status to write.
    pub status: &'static str,
    /// True when the issue becomes `in_progress` and is claimed by its
    /// assignee (`claimed_by` = assignee, `claimed_at` = `started_at`).
    pub claim: bool,
    /// True when the bd status was `pinned`: the issue is `open` and gets the
    /// `pinned` label.
    pub pinned_label: bool,
    /// True when the bd status was `blocked` and became `open`
    /// (`notes.blocked_to_open`).
    pub blocked_to_open: bool,
    /// True when the bd status was `in_progress` or `hooked` with no
    /// assignee and became `open` (`notes.in_progress_unclaimed`).
    pub in_progress_unclaimed: bool,
    /// The unrecognised bd status, when there was one
    /// (`notes.unknown_status`).
    pub unknown_status: Option<String>,
}

/// Map one bd status onto rbd's (contract section 4). `has_assignee` decides
/// whether an `in_progress` or `hooked` issue can be claimed.
pub fn map_status(bd_status: Option<&str>, has_assignee: bool) -> StatusMapping {
    let plain = |status: &'static str| StatusMapping {
        status,
        claim: false,
        pinned_label: false,
        blocked_to_open: false,
        in_progress_unclaimed: false,
        unknown_status: None,
    };
    match bd_status {
        None | Some("") | Some("open") => plain("open"),
        Some("in_progress") | Some("hooked") => {
            if has_assignee {
                StatusMapping {
                    claim: true,
                    ..plain("in_progress")
                }
            } else {
                StatusMapping {
                    in_progress_unclaimed: true,
                    ..plain("open")
                }
            }
        }
        Some("blocked") => StatusMapping {
            blocked_to_open: true,
            ..plain("open")
        },
        Some("deferred") => plain("deferred"),
        Some("closed") => plain("closed"),
        Some("pinned") => StatusMapping {
            pinned_label: true,
            ..plain("open")
        },
        Some(other) => StatusMapping {
            unknown_status: Some(other.to_string()),
            ..plain("open")
        },
    }
}

/// Map a bd `issue_type` onto rbd's: a kept type passes through, absent or
/// empty becomes [`DEFAULT_TYPE`], and any other value becomes
/// [`DEFAULT_TYPE`] plus the label `bd-type:<value>` to carry it.
pub fn map_type(issue_type: Option<&str>) -> (String, Option<String>) {
    match issue_type {
        None | Some("") => (DEFAULT_TYPE.to_string(), None),
        Some(kind) if TYPES.contains(&kind) => (kind.to_string(), None),
        Some(other) => (DEFAULT_TYPE.to_string(), Some(format!("bd-type:{other}"))),
    }
}

/// A bd priority as an rbd one (contract section 4): absent or `null` is
/// [`DEFAULT_PRIORITY`], the integers 0 to 4 are kept, and anything else is
/// an error (a `bad_priority` preflight problem). The unit error is the
/// deliberate signal: there is nothing to say beyond "not a valid priority".
#[allow(clippy::result_unit_err)]
pub fn parse_priority(value: Option<&Value>) -> std::result::Result<i64, ()> {
    match value {
        None | Some(Value::Null) => Ok(DEFAULT_PRIORITY),
        Some(value) => match value.as_i64() {
            Some(priority) if (0..=4).contains(&priority) => Ok(priority),
            _ => Err(()),
        },
    }
}

/// A bd timestamp in rbd's stored form (RFC 3339 UTC with milliseconds), or
/// `None` when it does not parse as RFC 3339 — which includes Go's zero time,
/// before 1970, so an unparsable optional timestamp is treated as absent.
pub fn normalise_ts(text: &str) -> Option<String> {
    parse_rfc3339_any_millis(text).map(format_rfc3339_millis)
}

/// The labels to write for one converted issue: the bd labels plus the
/// labels the conversion adds (`pinned`, `template`, `bd-type:...`,
/// `bd-id:...`), sorted and deduplicated, with the number of empty labels
/// dropped (`dropped.labels`).
pub fn normalise_labels(bd_labels: &[String], extra: &[String]) -> (Vec<String>, usize) {
    // Only bd labels are counted as dropped: the extras are the conversion's
    // own, never blank (`debug_assert!` below), and go straight into the set.
    let (bd, dropped) = normalise_labels_collecting(bd_labels.iter());
    let mut kept: BTreeSet<String> = bd.into_iter().collect();
    for label in extra {
        debug_assert!(
            !label.trim().is_empty(),
            "a conversion extra label is never blank: {label:?}"
        );
        kept.insert(label.clone());
    }
    (kept.into_iter().collect(), dropped)
}

/// The title to write and whether bd's was empty or blank
/// (`notes.empty_title`): a missing or blank bd title becomes `(untitled)`.
pub fn title_of(issue: &BdIssue) -> (String, bool) {
    match issue.str("title") {
        Some(title) if !title.trim().is_empty() => (title, false),
        _ => ("(untitled)".to_string(), true),
    }
}

/// The bd fields rbd has no property for (contract section 4). A present one
/// is dropped and counted by name under `dropped.fields`.
const DROPPED_FIELDS: &[&str] = &[
    "bonded_from",
    "closed_by_session",
    "defer_until",
    "due_at",
    "estimated_minutes",
    "heartbeat_at",
    "lease_expires_at",
    "lease_owner",
    "metadata",
    "no_history",
    "owner",
    "sender",
    "source_formula",
    "source_location",
    "source_system",
    "spec_id",
    "started_at",
    "storage_class",
    "wisp_type",
    "work_type",
];

/// Field-name prefixes whose fields are dropped too (`compaction_*`).
const DROPPED_FIELD_PREFIXES: &[&str] = &["compaction_"];

/// The sorted names of the dropped fields present on one bd issue: every
/// present name in [`DROPPED_FIELDS`] and every `compaction_*` field.
pub fn dropped_fields(issue: &BdIssue) -> Vec<String> {
    let mut names: Vec<String> = issue
        .map
        .keys()
        .filter(|key| {
            DROPPED_FIELDS.contains(&key.as_str())
                || DROPPED_FIELD_PREFIXES
                    .iter()
                    .any(|prefix| key.starts_with(prefix))
        })
        .cloned()
        .collect();
    names.sort();
    names
}

// --- dependencies (contract section 5) ---------------------------------------

/// What one bd dependency maps to (contract section 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DepMapping {
    /// One of the four identity types (`authored-by`, `assigned-to`,
    /// `approved-by`, `attests`): not an issue relation, counted under
    /// `dropped.edges.identity` and dropped.
    Identity,
    /// An rbd edge between two issues.
    Edge {
        /// The rbd edge label: `BLOCKS`, `WAITS_FOR`, `PARENT_OF`, `RELATED`
        /// or `DISCOVERED_FROM`.
        type_: &'static str,
        /// The issue the edge leaves: the blocker, the parent, or the
        /// dependency's own issue for the forward types.
        from: String,
        /// The issue the edge enters: the blocked issue, the child, or the
        /// issue depended on for the forward types.
        to: String,
        /// The bd dependency type the edge keeps in its metadata, for the
        /// types that are downgraded to `RELATED` and the unknown ones;
        /// `None` for the plain relations.
        bd_type: Option<String>,
        /// True for a bd dependency type the table does not know
        /// (`notes.unknown_dep_type`).
        unknown: bool,
    },
}

/// Map one bd dependency — `{issue_id depends on depends_on_id, type}` — onto
/// an rbd edge (contract section 5).
///
/// `blocks` and `parent-child` point from `depends_on_id` to `issue_id`;
/// `waits-for`, `related`/`relates-to` and `discovered-from` point from
/// `issue_id` to `depends_on_id`. The bd types with no rbd edge of their own
/// become `RELATED` with the bd type kept in `bd_type`, and so does an unknown
/// type, which also sets `unknown`.
pub fn map_dependency(dep_type: &str, issue_id: &str, depends_on_id: &str) -> DepMapping {
    let forward = |type_: &'static str, bd_type: Option<&str>, unknown: bool| DepMapping::Edge {
        type_,
        from: issue_id.to_string(),
        to: depends_on_id.to_string(),
        bd_type: bd_type.map(str::to_string),
        unknown,
    };
    match dep_type {
        "blocks" => DepMapping::Edge {
            type_: "BLOCKS",
            from: depends_on_id.to_string(),
            to: issue_id.to_string(),
            bd_type: None,
            unknown: false,
        },
        "parent-child" => DepMapping::Edge {
            type_: "PARENT_OF",
            from: depends_on_id.to_string(),
            to: issue_id.to_string(),
            bd_type: None,
            unknown: false,
        },
        "waits-for" => forward("WAITS_FOR", None, false),
        "related" | "relates-to" => forward("RELATED", None, false),
        "discovered-from" => forward("DISCOVERED_FROM", None, false),
        "conditional-blocks" | "tracks" | "duplicates" | "supersedes" | "replies-to" | "until"
        | "caused-by" | "validates" | "delegated-from" => forward("RELATED", Some(dep_type), false),
        "authored-by" | "assigned-to" | "approved-by" | "attests" => DepMapping::Identity,
        other => forward("RELATED", Some(other), true),
    }
}

/// The `metadata` JSON string one planned edge carries: bd's dependency
/// metadata with `bd_type` merged into it when the edge keeps a bd dependency
/// type.
///
/// bd writes `metadata` as a JSON string (`"{}"` in a real export). With no
/// `bd_type` the metadata is passed through unchanged, except that empty
/// metadata (`{}` or blank) is nothing to write and comes back as `None`; with
/// a `bd_type` the JSON object is extended with it, and a metadata value that
/// is not a JSON object is replaced by the object holding `bd_type` alone.
pub fn merge_metadata(bd_metadata: Option<&Value>, bd_type: Option<&str>) -> Option<String> {
    let raw = match bd_metadata {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => Some(other.to_string()),
    };
    let Some(bd_type) = bd_type else {
        return raw.filter(|text| !metadata_is_empty(text));
    };
    let mut object = match raw
        .as_deref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
    {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    object.insert("bd_type".to_string(), Value::String(bd_type.to_string()));
    Some(Value::Object(object).to_string())
}

/// True when bd metadata holds nothing: blank text or an empty JSON object.
fn metadata_is_empty(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.is_empty()
        || matches!(
            serde_json::from_str::<Value>(trimmed),
            Ok(Value::Object(map)) if map.is_empty()
        )
}

/// The created edges counted by label, serialised under the edge labels for
/// the report's `created.edges`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct EdgeCounts {
    /// `BLOCKS` edges created.
    #[serde(rename = "BLOCKS")]
    pub blocks: usize,
    /// `WAITS_FOR` edges created.
    #[serde(rename = "WAITS_FOR")]
    pub waits_for: usize,
    /// `PARENT_OF` edges created.
    #[serde(rename = "PARENT_OF")]
    pub parent_of: usize,
    /// `RELATED` edges created.
    #[serde(rename = "RELATED")]
    pub related: usize,
    /// `DISCOVERED_FROM` edges created.
    #[serde(rename = "DISCOVERED_FROM")]
    pub discovered_from: usize,
}

impl EdgeCounts {
    /// Count one created edge by its label. Every label [`plan_edges`]
    /// creates is one of the five; anything else trips a `debug_assert!`.
    fn add(&mut self, type_: &str) {
        match type_ {
            "BLOCKS" => self.blocks += 1,
            "WAITS_FOR" => self.waits_for += 1,
            "PARENT_OF" => self.parent_of += 1,
            "RELATED" => self.related += 1,
            "DISCOVERED_FROM" => self.discovered_from += 1,
            other => debug_assert!(false, "not an edge label: {other}"),
        }
    }
}

/// One edge the conversion will create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedEdge {
    /// The rbd edge label.
    pub type_: &'static str,
    /// The issue the edge leaves.
    pub from: String,
    /// The issue the edge enters.
    pub to: String,
    /// The bd dependency's `created_at` (the owning issue's when the
    /// dependency has none), in rbd's stored timestamp form.
    pub created_at: String,
    /// The bd dependency's `created_by`, when it has one.
    pub created_by: Option<String>,
    /// The edge's `metadata` JSON string, from [`merge_metadata`].
    pub metadata: Option<String>,
}

/// An rbd gate the store already holds: the issue it gates and its `reason`
/// text, so a derived gate name from an earlier run is told from an id
/// collision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingGate {
    /// The issue the gate is on.
    pub issue: String,
    /// The gate's `reason` text, when it has one.
    pub reason: Option<String>,
}

/// What the store already holds, as the plan sees it. `StoreState::default()`
/// is an empty store.
#[derive(Debug, Clone, Default)]
pub struct StoreState {
    /// Existing `Issue` names.
    pub issue_ids: BTreeSet<String>,
    /// Existing `Wisp` names.
    pub wisp_ids: BTreeSet<String>,
    /// Existing wisps by their `bd-id:<id>` label, to the wisp name, so a
    /// re-run finds a wisp whose derived hash length has since changed.
    pub wisp_bd_ids: BTreeMap<String, String>,
    /// Existing `Gate` names with the issue each gates and its reason.
    pub gate_ids: BTreeMap<String, ExistingGate>,
    /// Existing `Comment` names.
    pub comment_ids: BTreeSet<String>,
    /// Existing memories: key to text.
    pub memory_texts: BTreeMap<String, String>,
    /// Existing Issue-to-Issue edges as `(type, from, to)`.
    pub edges: BTreeSet<(String, String, String)>,
    /// Existing `PARENT_OF` parents by child id.
    pub parent_of: BTreeMap<String, Vec<String>>,
    /// Existing blocking precedence pairs, as `deps::precedence_edges` returns
    /// them.
    pub precedence: Vec<(String, String)>,
}

/// One bd dependency the conversion may turn into an edge, as the planner
/// hands the candidates to [`plan_edges`].
#[derive(Debug, Clone, PartialEq)]
pub struct DependencyCandidate {
    /// The dependent bd issue.
    pub issue_id: String,
    /// The bd issue it depends on.
    pub depends_on_id: String,
    /// The bd dependency type (`blocks`, `parent-child`, ...).
    pub dep_type: String,
    /// The bd dependency's `created_at`, or the owning issue's when the
    /// dependency has none, in rbd's stored timestamp form.
    pub created_at: String,
    /// The bd dependency's `created_by`, when it has one.
    pub created_by: Option<String>,
    /// The bd dependency's `metadata`, unchanged.
    pub metadata: Option<Value>,
}

/// What [`plan_edges`] decides: the edges to create and every count the
/// report needs to explain what happened to the rest.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EdgeOutcome {
    /// The edges to create, sorted by `(type, from, to)`.
    pub edges: Vec<PlannedEdge>,
    /// The created edges counted by label.
    pub created: EdgeCounts,
    /// Edges the store already holds (`existing_skipped.edges`).
    pub existing_skipped: usize,
    /// Edges with an endpoint that is not a converted issue
    /// (`dropped.edges.dangling`).
    pub dangling: usize,
    /// Edges touching a wisp (`dropped.edges.wisp`).
    pub wisp: usize,
    /// Identity edges (`dropped.edges.identity`).
    pub identity: usize,
    /// Self edges (`dropped.edges.self`).
    pub self_edge: usize,
    /// Edges that collapse onto one already kept (`dropped.edges.duplicate`).
    pub duplicate: usize,
    /// Second parents downgraded to `RELATED` (`notes.extra_parent`), one
    /// count per downgraded edge. The downgrade is counted whether or not the
    /// downgraded `RELATED` edge then turns out to be one the store already
    /// holds; that store hit is counted in `existing_skipped` as well.
    pub extra_parent: usize,
    /// The precedence edges downgraded to `RELATED` by the cycle rule, each
    /// named as `"<RBD TYPE> <from> -> <to>"` in the order they were walked;
    /// the report sorts them (`notes.cycle_downgraded`). A downgraded edge the
    /// store already holds is still named here and is counted in
    /// `existing_skipped` as well.
    pub cycle_downgraded: Vec<String>,
    /// Unknown bd dependency types by name (`notes.unknown_dep_type`).
    pub unknown_dep_type: BTreeMap<String, usize>,
}

/// One edge that survived the mapping and filtering, while the second-parent
/// and cycle rules are still to run. `bd_type` is the bd dependency type the
/// edge keeps in its metadata, so a downgrade sets it to the type it came
/// from.
#[derive(Debug, Clone)]
struct WorkingEdge {
    type_: &'static str,
    from: String,
    to: String,
    created_at: String,
    created_by: Option<String>,
    bd_type: Option<String>,
    metadata: Option<Value>,
}

/// The `(type, from, to)` key an edge is deduplicated and looked up in the
/// store by.
fn edge_key(edge: &WorkingEdge) -> (String, String, String) {
    (edge.type_.to_string(), edge.from.clone(), edge.to.clone())
}

/// The precedence name [`precedence_edge`] expects and the bd dependency type
/// a downgraded edge keeps, for the three precedence edge labels.
fn precedence_type(type_: &str) -> Option<(&'static str, &'static str)> {
    match type_ {
        "BLOCKS" => Some(("blocks", "blocks")),
        "WAITS_FOR" => Some(("waits_for", "waits-for")),
        "PARENT_OF" => Some(("parent_of", "parent-child")),
        _ => None,
    }
}

/// The order the candidates are walked in: by `created_at`, then the mapped
/// edge label, then the endpoints.
fn walk_order(a: &WorkingEdge, b: &WorkingEdge) -> std::cmp::Ordering {
    (
        a.created_at.as_str(),
        a.type_,
        a.from.as_str(),
        a.to.as_str(),
    )
        .cmp(&(
            b.created_at.as_str(),
            b.type_,
            b.from.as_str(),
            b.to.as_str(),
        ))
}

/// The order the planned edges come back in: by edge label, then the
/// endpoints, then `created_at` so a collision keeps the earliest edge.
fn report_order(a: &WorkingEdge, b: &WorkingEdge) -> std::cmp::Ordering {
    (
        a.type_,
        a.from.as_str(),
        a.to.as_str(),
        a.created_at.as_str(),
    )
        .cmp(&(
            b.type_,
            b.from.as_str(),
            b.to.as_str(),
            b.created_at.as_str(),
        ))
}

/// Apply the six edge rules of contract section 5 to one conversion's
/// dependency candidates, and return the edges to create with the counts the
/// report needs.
///
/// The rules run in this order: identity types are counted and dropped; an
/// edge touching a wisp is counted under `wisp`; a `blocks`/`waits-for` edge
/// onto a converted gate is the gate attachment and is skipped silently; an
/// edge with an endpoint outside `converted_issues` is `dangling`; a self edge
/// is dropped; the type is mapped, an unknown one bumping `unknown_dep_type`.
/// The surviving candidates are ordered by `(created_at, type, from, to)` and
/// collapsed to one edge per `(type, from, to)`, then every edge the store
/// already holds is skipped. `PARENT_OF` candidates then keep one parent per
/// child — the parent a dotted child's id names when it is among them, else
/// the earliest `created_at` (ties: the smaller parent id); a child the store
/// already has a parent for keeps that parent — and each loser becomes
/// `RELATED` with `bd_type: parent-child` and counts under `extra_parent`.
/// The precedence edges then go in that walk order against `state.precedence`
/// plus the accepted ones: an edge that would close a cycle becomes `RELATED`
/// with its bd type, is named in `cycle_downgraded`, and is not added to the
/// precedence set. The downgraded edges are deduplicated and checked against
/// the store again, and the result comes back sorted by `(type, from, to)`
/// with `created` counting it by label.
///
/// `converted_issues` already holds the store's existing issue ids;
/// `wisp_endpoints` is the bd wisp ids plus the store's wisp ids.
pub fn plan_edges(
    candidates: &[DependencyCandidate],
    state: &StoreState,
    converted_issues: &BTreeSet<String>,
    converted_gates: &BTreeSet<String>,
    wisp_endpoints: &BTreeSet<String>,
) -> EdgeOutcome {
    let mut outcome = EdgeOutcome::default();
    let mut mapped: Vec<WorkingEdge> = Vec::new();

    for candidate in candidates {
        let DepMapping::Edge {
            type_,
            from,
            to,
            bd_type,
            unknown,
        } = map_dependency(
            &candidate.dep_type,
            &candidate.issue_id,
            &candidate.depends_on_id,
        )
        else {
            outcome.identity += 1;
            continue;
        };
        if wisp_endpoints.contains(&candidate.issue_id)
            || wisp_endpoints.contains(&candidate.depends_on_id)
        {
            outcome.wisp += 1;
            continue;
        }
        if matches!(candidate.dep_type.as_str(), "blocks" | "waits-for")
            && converted_gates.contains(&candidate.depends_on_id)
        {
            continue;
        }
        if !converted_issues.contains(&candidate.issue_id)
            || !converted_issues.contains(&candidate.depends_on_id)
        {
            outcome.dangling += 1;
            continue;
        }
        if candidate.issue_id == candidate.depends_on_id {
            outcome.self_edge += 1;
            continue;
        }
        if unknown {
            *outcome
                .unknown_dep_type
                .entry(candidate.dep_type.clone())
                .or_insert(0) += 1;
        }
        mapped.push(WorkingEdge {
            type_,
            from,
            to,
            created_at: candidate.created_at.clone(),
            created_by: candidate.created_by.clone(),
            bd_type,
            metadata: candidate.metadata.clone(),
        });
    }

    mapped.sort_by(walk_order);

    // One edge per `(type, from, to)`: the first in walk order is kept.
    let mut collapsed: Vec<WorkingEdge> = Vec::with_capacity(mapped.len());
    let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    for edge in mapped {
        if seen.insert(edge_key(&edge)) {
            collapsed.push(edge);
        } else {
            outcome.duplicate += 1;
        }
    }

    // An edge the store already holds is skipped and never changed.
    let mut kept: Vec<WorkingEdge> = Vec::with_capacity(collapsed.len());
    for edge in collapsed {
        if state.edges.contains(&edge_key(&edge)) {
            outcome.existing_skipped += 1;
        } else {
            kept.push(edge);
        }
    }

    let mut resolved = resolve_parents(kept, state, &mut outcome);
    resolved.sort_by(walk_order);
    let accepted = resolve_cycles(resolved, state, &mut outcome);
    finish_edges(accepted, state, &mut outcome);
    outcome
}

/// Rule 3 of the contract: an issue keeps one `PARENT_OF` parent. The other
/// parent edges become `RELATED` with `bd_type: parent-child` and count under
/// `extra_parent`.
fn resolve_parents(
    edges: Vec<WorkingEdge>,
    state: &StoreState,
    outcome: &mut EdgeOutcome,
) -> Vec<WorkingEdge> {
    let mut parents_by_child: BTreeMap<String, Vec<WorkingEdge>> = BTreeMap::new();
    let mut resolved: Vec<WorkingEdge> = Vec::new();
    for edge in edges {
        if edge.type_ == "PARENT_OF" {
            parents_by_child
                .entry(edge.to.clone())
                .or_default()
                .push(edge);
        } else {
            resolved.push(edge);
        }
    }
    for (child, parents) in parents_by_child {
        // A child that already has a parent in the store keeps it; a new edge
        // never replaces an existing one.
        let store_parents: Vec<String> = state.parent_of.get(&child).cloned().unwrap_or_default();
        // The edges arrive in walk order, so the first is the earliest
        // `created_at`, with the smaller parent id on a tie. The parent the
        // child's dotted id names wins while it is one of them.
        let keep = if !store_parents.is_empty() {
            None
        } else {
            child
                .rsplit_once('.')
                .map(|(parent, _)| parent)
                .filter(|named| parents.iter().any(|edge| edge.from == *named))
                .map(str::to_string)
                .or_else(|| parents.first().map(|edge| edge.from.clone()))
        };
        for mut edge in parents {
            if keep.as_deref() != Some(edge.from.as_str()) {
                outcome.extra_parent += 1;
                edge.type_ = "RELATED";
                edge.bd_type = Some("parent-child".to_string());
            }
            resolved.push(edge);
        }
    }
    resolved
}

/// Rule 4 of the contract: the precedence edges are added in walk order, and
/// one that would close a cycle becomes `RELATED` with its bd type and is not
/// added to the precedence set. A pair the blocking relation already holds but
/// that closes no cycle keeps its edge: the contract downgrades only edges
/// that would close a cycle.
fn resolve_cycles(
    edges: Vec<WorkingEdge>,
    state: &StoreState,
    outcome: &mut EdgeOutcome,
) -> Vec<WorkingEdge> {
    let mut precedence = state.precedence.clone();
    let mut accepted: Vec<WorkingEdge> = Vec::with_capacity(edges.len());
    for mut edge in edges {
        let Some((dep_name, bd_type)) = precedence_type(edge.type_) else {
            accepted.push(edge);
            continue;
        };
        let Some(pair) = precedence_edge(dep_name, &edge.from, &edge.to) else {
            accepted.push(edge);
            continue;
        };
        if find_cycle(&precedence, &pair).is_some() {
            outcome
                .cycle_downgraded
                .push(format!("{} {} -> {}", edge.type_, edge.from, edge.to));
            edge.type_ = "RELATED";
            edge.bd_type = Some(bd_type.to_string());
        } else {
            precedence.push(pair);
        }
        accepted.push(edge);
    }
    accepted
}

/// The last pass: the result is sorted by `(type, from, to)`, the downgraded
/// `RELATED` edges are deduplicated and checked against the store like the
/// rest, and every edge left is counted in `created`.
fn finish_edges(mut edges: Vec<WorkingEdge>, state: &StoreState, outcome: &mut EdgeOutcome) {
    edges.sort_by(report_order);
    let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut planned: Vec<PlannedEdge> = Vec::with_capacity(edges.len());
    for edge in edges {
        let key = edge_key(&edge);
        if !seen.insert(key.clone()) {
            outcome.duplicate += 1;
            continue;
        }
        if state.edges.contains(&key) {
            outcome.existing_skipped += 1;
            continue;
        }
        outcome.created.add(edge.type_);
        planned.push(PlannedEdge {
            type_: edge.type_,
            from: edge.from,
            to: edge.to,
            created_at: edge.created_at,
            created_by: edge.created_by,
            metadata: merge_metadata(edge.metadata.as_ref(), edge.bd_type.as_deref()),
        });
    }
    outcome.edges = planned;
}

// --- gates (contract section 6) ---------------------------------------------

/// The derived rbd Gate id for one `(gate, gated issue)` pair: `gate-` plus
/// the last [`SHORT_ID_LEN`] characters of the SHA-256 digest of
/// ([`CONVERSION_TAG`], the bd gate id, the gated issue id), with `attempt`
/// hashed in for a collision retry. Deterministic, so a re-run derives the
/// same id and finds the gate it made.
pub fn gate_id(gate_bd_id: &str, issue_id: &str, attempt: u32) -> String {
    format!(
        "gate-{}",
        domain_digest_suffix(
            &[CONVERSION_TAG, gate_bd_id, issue_id],
            attempt,
            SHORT_ID_LEN
        )
    )
}

/// The reason text a converted gate carries (contract section 6): the gate's
/// title (`(untitled)` when it is blank), a blank line, the gate's description
/// when it has one, a blank line, and a final `bd gate <id>:` line listing the
/// condition fields that are set, in the order `await_type`, `await_id`,
/// `timeout` and `waiters` (comma-joined). Nothing of the bd gate is lost.
pub fn gate_reason(issue: &BdIssue) -> String {
    let (title, _) = title_of(issue);
    let mut paragraphs = vec![title];
    if let Some(description) = issue.str("description") {
        paragraphs.push(description);
    }
    let mut condition = format!("bd gate {}:", issue.id);
    if let Some(await_type) = issue.str("await_type") {
        condition.push_str(&format!(" await_type={await_type}"));
    }
    if let Some(await_id) = issue.str("await_id") {
        condition.push_str(&format!(" await_id={await_id}"));
    }
    if let Some(timeout) = issue.str("timeout") {
        condition.push_str(&format!(" timeout={timeout}"));
    }
    let waiters = string_items(issue.raw("waiters"));
    if !waiters.is_empty() {
        condition.push_str(&format!(" waiters={}", waiters.join(",")));
    }
    paragraphs.push(condition);
    paragraphs.join("\n\n")
}

/// One rbd Gate the conversion will create (contract section 6): the derived
/// id, the converted issue it holds, its state and reason text, and the
/// timestamps and actor taken from the bd gate record. A converted gate is
/// always of type `human`, whatever the bd gate awaited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedGate {
    /// The derived gate id from [`gate_id`].
    pub id: String,
    /// The converted issue the gate holds.
    pub issue: String,
    /// `passed` when the bd gate's status is `closed`, otherwise `pending`.
    pub state: &'static str,
    /// The built reason text from [`gate_reason`].
    pub reason: String,
    /// The bd gate's `closed_at` (else `updated_at`) for a passed gate, in
    /// rbd's stored timestamp form; `None` for a pending gate.
    pub checked_at: Option<String>,
    /// The bd gate's `created_at`, in rbd's stored timestamp form.
    pub created_at: String,
    /// The bd gate's `updated_at`, falling back to `created_at`.
    pub updated_at: String,
    /// The bd gate's `created_by`, when it has one.
    pub created_by: Option<String>,
}

/// What [`plan_gates`] decides: the gates to create and every count the report
/// needs to explain the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateOutcome {
    /// The gates to create.
    pub gates: Vec<PlannedGate>,
    /// Gates created in this run (`created.gates`).
    pub created: usize,
    /// Gate pairs an earlier run already converted (`existing_skipped.gates`).
    pub existing_skipped: usize,
    /// Bd gate ids with no converted gated issue (`skipped.orphan_gates`), in
    /// gate-record order: the report sorts the list by id.
    pub orphans: Vec<String>,
    /// The created gates counted by the bd gate's `await_type`
    /// (`gates.by_await_type`); `none` for a gate classified by
    /// `issue_type: gate` alone.
    pub by_await_type: BTreeMap<String, usize>,
    /// Labels on gate records, dropped and counted (`dropped.labels`).
    pub dropped_labels: usize,
    /// Comments on gate records, dropped and counted (`dropped.comments`).
    pub dropped_comments: usize,
}

/// Plan the rbd gates for one conversion (contract section 6).
///
/// A bd gate becomes one rbd gate for each converted issue that depends on it
/// with a `blocks` or `waits-for` dependency, with the id [`gate_id`] derives
/// for the pair. A derived id the store already holds for a gate on the same
/// issue with the same reason is this pair's gate from an earlier run and is
/// skipped (`existing_skipped`); an id held by any other gate is a collision
/// and retries with the next attempt. A gate with no converted gated issue is
/// an orphan, listed in `orphans`. A gate record's own labels and comments
/// are dropped and counted, and each created gate bumps `by_await_type` under
/// the gate's `await_type` or `none`. A repeated gate record for the same bd
/// id in one export is skipped and counted under `existing_skipped`; the
/// first record wins, and the repeat's own labels and comments are dropped and
/// counted like any other record's.
pub fn plan_gates(
    gate_records: &[BdIssue],
    candidates: &[DependencyCandidate],
    converted_issues: &BTreeSet<String>,
    state: &StoreState,
) -> GateOutcome {
    let mut outcome = GateOutcome::default();
    let mut seen_gate_ids: BTreeSet<String> = BTreeSet::new();
    for gate in gate_records {
        // A gate record's own labels and comments are dropped whatever
        // happens to the record, including a repeat of a bd id this export
        // already holds.
        outcome.dropped_labels += gate.labels().len();
        outcome.dropped_comments += gate.comments().len();
        if !seen_gate_ids.insert(gate.id.clone()) {
            // A second record for the same bd gate in one export: the first
            // wins and the repeat is skipped.
            outcome.existing_skipped += 1;
            continue;
        }
        let mut gated: BTreeSet<String> = BTreeSet::new();
        for candidate in candidates {
            if !matches!(candidate.dep_type.as_str(), "blocks" | "waits-for") {
                continue;
            }
            if candidate.depends_on_id != gate.id {
                continue;
            }
            if converted_issues.contains(&candidate.issue_id) {
                gated.insert(candidate.issue_id.clone());
            }
        }
        if gated.is_empty() {
            outcome.orphans.push(gate.id.clone());
            continue;
        }
        let reason = gate_reason(gate);
        let closed = gate.str("status").as_deref() == Some("closed");
        let gate_updated_at = gate.str("updated_at").as_deref().and_then(normalise_ts);
        let created_at = gate
            .str("created_at")
            .as_deref()
            .and_then(normalise_ts)
            .unwrap_or_default();
        let updated_at = gate_updated_at
            .clone()
            .unwrap_or_else(|| created_at.clone());
        let checked_at = if closed {
            gate.str("closed_at")
                .as_deref()
                .and_then(normalise_ts)
                .or_else(|| Some(updated_at.clone()))
        } else {
            None
        };
        let created_by = gate.str("created_by");
        let await_type = gate.str("await_type").unwrap_or_else(|| "none".to_string());
        for issue in gated {
            let mut attempt = 0;
            let id = loop {
                let id = gate_id(&gate.id, &issue, attempt);
                match state.gate_ids.get(&id) {
                    Some(existing)
                        if existing.issue == issue
                            && existing.reason.as_deref() == Some(reason.as_str()) =>
                    {
                        outcome.existing_skipped += 1;
                        break None;
                    }
                    Some(_) => attempt += 1,
                    None => break Some(id),
                }
            };
            let Some(id) = id else {
                continue;
            };
            outcome.created += 1;
            *outcome.by_await_type.entry(await_type.clone()).or_insert(0) += 1;
            outcome.gates.push(PlannedGate {
                id,
                issue,
                state: if closed { "passed" } else { "pending" },
                reason: reason.clone(),
                checked_at: checked_at.clone(),
                created_at: created_at.clone(),
                updated_at: updated_at.clone(),
                created_by: created_by.clone(),
            });
        }
    }
    outcome
}

// --- comments, wisps, memories, preflight and the plan -----------------------

/// The derived rbd Comment id for one bd comment: `cmt-` plus the last
/// [`SHORT_ID_LEN`] characters of the SHA-256 digest of
/// ([`CONVERSION_TAG`], the issue id, the bd comment id), with `attempt`
/// hashed in for a collision retry. Deterministic, so a re-run derives the
/// same id and finds the comment it made.
pub fn comment_id(issue_id: &str, bd_comment_id: &str, attempt: u32) -> String {
    format!(
        "cmt-{}",
        domain_digest_suffix(
            &[CONVERSION_TAG, issue_id, bd_comment_id],
            attempt,
            SHORT_ID_LEN
        )
    )
}

/// The minted rbd Wisp id for one bd ephemeral issue: `<prefix>-w-<hash>`,
/// the hash cut from the SHA-256 digest of ([`CONVERSION_TAG`], the bd id) at
/// `length` characters (the length `create` would use for a new wisp). The
/// bd id is kept as the label `bd-id:<id>` so a re-run finds the wisp even if
/// the hash length grew. A `length` past the padded digest's width repeats the
/// same digest, so a collision search must stop at [`max_wisp_hash_len`].
pub fn wisp_id(prefix: &str, bd_id: &str, length: usize) -> String {
    format!(
        "{prefix}-w-{}",
        domain_digest_suffix(&[CONVERSION_TAG, bd_id], 0, length)
    )
}

/// The longest hash a converted wisp id can use for `prefix`: the padded
/// digest's width ([`PADDED_BASE36_LEN`], past which [`wisp_id`] repeats the
/// same digest) and the room left inside [`MAX_ID_LEN`] beside `<prefix>-w-`,
/// whichever is smaller. A collision search beyond it cannot find a new id.
fn max_wisp_hash_len(prefix: &str) -> usize {
    let room = MAX_ID_LEN.saturating_sub(prefix.chars().count() + "-w-".len());
    room.min(PADDED_BASE36_LEN)
}

/// One Issue or Wisp note the conversion will create (contract sections 4 and
/// 7): every property the note carries, with timestamps in rbd's stored form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedNote {
    /// The relate label: `Issue` or `Wisp`.
    pub label: &'static str,
    /// The note name: the bd id for an Issue, the [`wisp_id`] for a Wisp.
    pub id: String,
    /// The title; `(untitled)` when bd's was empty or blank.
    pub title: String,
    /// The rbd status after the status table and template handling.
    pub status: String,
    /// The priority, 0 to 4.
    pub priority: i64,
    /// The rbd type (`task`, `bug`, `feature`, `epic` or `chore`).
    pub type_: String,
    /// The assignee, when bd had one.
    pub assignee: Option<String>,
    /// The labels, sorted and deduplicated, including the ones the conversion
    /// adds (`bd-type:`, `pinned`, `template`, `bd-id:`).
    pub labels: Vec<String>,
    /// The bd `created_at` in rbd's stored timestamp form.
    pub created_at: String,
    /// The bd `updated_at`, falling back to `created_at`.
    pub updated_at: String,
    /// The bd `created_by`, when it had one.
    pub created_by: Option<String>,
    /// The bd `closed_at` (for a closed record, falling back to `updated_at`).
    pub closed_at: Option<String>,
    /// The bd `close_reason`.
    pub close_reason: Option<String>,
    /// The claimant for an `in_progress` issue: the assignee.
    pub claimed_by: Option<String>,
    /// When the issue was claimed: `started_at`, else `updated_at`.
    pub claimed_at: Option<String>,
    /// The bd `external_ref`.
    pub external_ref: Option<String>,
    /// The bd `description` body.
    pub description: Option<String>,
    /// The bd `design` body.
    pub design: Option<String>,
    /// The bd `acceptance_criteria` body.
    pub acceptance: Option<String>,
    /// The bd `notes` body.
    pub notes: Option<String>,
}

/// One rbd Comment the conversion will create (contract section 8): a bd
/// comment on a converted Issue, with its derived id and its `ON` edge target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedComment {
    /// The derived comment id from [`comment_id`].
    pub id: String,
    /// The converted issue the comment is on.
    pub issue: String,
    /// The bd author, or `unknown` when bd had none.
    pub author: String,
    /// The bd `created_at` (the issue's when the comment has none), in rbd's
    /// stored timestamp form.
    pub created_at: String,
    /// The comment text, as bd had it.
    pub text: String,
}

/// One rbd Memory the conversion will create (contract section 8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedMemory {
    /// The memory key, kept or derived.
    pub key: String,
    /// The memory text.
    pub text: String,
}

/// A preflight problem: one record that cannot convert (contract section 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// The problem code: `bad_id`, `duplicate_id`, `bad_priority`,
    /// `bad_timestamp` or `bad_text`.
    pub code: &'static str,
    /// The id of the record that cannot convert (the bd memory key for a
    /// memory line).
    pub id: String,
    /// What is wrong, in words the user can act on.
    pub detail: String,
}

/// An existing memory with a different text under the same key: skipped and
/// listed under `conflicts` (contract section 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryConflict {
    /// The memory key the conflict is on.
    pub key: String,
    /// Why the memory was skipped.
    pub detail: String,
}

/// One memory whose key was derived from its text, listed under
/// `notes.memory_key_changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryKeyChange {
    /// The bd key, which is not a valid rbd key.
    pub old: String,
    /// The key the conversion uses instead.
    pub new: String,
}

/// The `source` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SourceReport {
    /// `bd_export` when `bd export` was run, `file` for `--from`; the caller
    /// sets it.
    pub kind: String,
    /// The number of records read from the export.
    pub records: usize,
    /// The sorted set of id prefixes seen on Issue-classified records.
    pub prefixes: Vec<String>,
}

/// The `created` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CreatedReport {
    /// Issues created.
    pub issues: usize,
    /// Wisps created.
    pub wisps: usize,
    /// Gates created.
    pub gates: usize,
    /// Comments created.
    pub comments: usize,
    /// Memories created.
    pub memories: usize,
    /// Edges created, by label.
    pub edges: EdgeCounts,
}

/// The `existing_skipped` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ExistingSkippedReport {
    /// Issues the store already held.
    pub issues: usize,
    /// Wisps the store already held (found by their `bd-id:` label).
    pub wisps: usize,
    /// Gates an earlier run already converted.
    pub gates: usize,
    /// Comments the store already held.
    pub comments: usize,
    /// Memories the store already held with the same text.
    pub memories: usize,
    /// Edges the store already held.
    pub edges: usize,
}

/// The `skipped.infra` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct InfraSkipped {
    /// Infra beads skipped in total.
    pub total: usize,
    /// Infra beads skipped, by kind.
    pub by_type: BTreeMap<String, usize>,
}

/// The `skipped` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SkippedReport {
    /// Infra beads, skipped with the per-type counts.
    pub infra: InfraSkipped,
    /// Bd gate ids with no converted gated issue, sorted by id.
    pub orphan_gates: Vec<String>,
    /// Records whose `_type` is an issue kind the conversion does not know.
    pub unknown_type: usize,
}

/// The `gates` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GatesReport {
    /// Created gates, counted by the bd gate's `await_type` (`none` for a bare
    /// gate).
    pub by_await_type: BTreeMap<String, usize>,
}

/// The `dropped.edges` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DroppedEdges {
    /// Edges with an endpoint that is not a converted issue.
    pub dangling: usize,
    /// Edges touching a wisp.
    pub wisp: usize,
    /// Identity edges (`authored-by`, `assigned-to`, `approved-by`, `attests`).
    pub identity: usize,
    /// Self edges.
    #[serde(rename = "self")]
    pub self_edge: usize,
    /// Edges that collapse onto one already kept.
    pub duplicate: usize,
}

/// The `dropped` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DroppedReport {
    /// Dropped edges, by reason.
    pub edges: DroppedEdges,
    /// Dropped fields, counted by name.
    pub fields: BTreeMap<String, usize>,
    /// Labels rbd would refuse (blank ones).
    pub labels: usize,
    /// Comments dropped (empty texts, or on records that do not carry them).
    pub comments: usize,
}

/// The `notes` block of the conversion report (contract section 8, plus
/// `empty_title`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NotesReport {
    /// Bd `blocked` statuses that became `open`.
    pub blocked_to_open: usize,
    /// Bd `in_progress`/`hooked` issues with no assignee that became `open`.
    pub in_progress_unclaimed: usize,
    /// Second parents downgraded to `RELATED`.
    pub extra_parent: usize,
    /// Precedence edges downgraded to `RELATED` by the cycle rule, as edge
    /// texts (`"<TYPE> <from> -> <to>"`), sorted.
    pub cycle_downgraded: Vec<String>,
    /// Bd statuses rbd does not know, counted by value.
    pub unknown_status: BTreeMap<String, usize>,
    /// Unknown bd dependency types, counted by type.
    pub unknown_dep_type: BTreeMap<String, usize>,
    /// Memories whose key was derived, sorted by old then new key.
    pub memory_key_changed: Vec<MemoryKeyChange>,
    /// Empty or blank bd titles that became `(untitled)`.
    pub empty_title: usize,
}

/// The conversion report: the `--json` `data` object of contract section 8,
/// in field order (plus `notes.empty_title`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ConversionReport {
    /// `convert` or `dry_run`; the caller sets it.
    pub mode: String,
    /// The input the records came from.
    pub source: SourceReport,
    /// Records created.
    pub created: CreatedReport,
    /// Records the store already held.
    pub existing_skipped: ExistingSkippedReport,
    /// Records skipped by design.
    pub skipped: SkippedReport,
    /// Created gates by await type.
    pub gates: GatesReport,
    /// Records and fields dropped and counted.
    pub dropped: DroppedReport,
    /// Mapping notes.
    pub notes: NotesReport,
    /// Templates converted to plain `deferred` issues.
    pub templates: usize,
    /// Preflight problems, sorted by code then id.
    pub problems: Vec<Problem>,
    /// Memory conflicts, sorted by key.
    pub conflicts: Vec<MemoryConflict>,
}

impl ConversionReport {
    /// Zero the counts of what a blocked real conversion would have created:
    /// the `created` block, the created gates by await type and the template
    /// count. A blocked dry run keeps them, since it reports what it would
    /// have made.
    pub fn zero_blocked_counts(&mut self) {
        self.created = CreatedReport::default();
        self.gates.by_await_type.clear();
        self.templates = 0;
    }
}

/// Everything one planning pass decided, plus the report of contract section
/// 8 and whether preflight blocks the conversion.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The Issue and Wisp notes to create.
    pub notes: Vec<PlannedNote>,
    /// The gates to create.
    pub gates: Vec<PlannedGate>,
    /// The comments to create.
    pub comments: Vec<PlannedComment>,
    /// The edges to create.
    pub edges: Vec<PlannedEdge>,
    /// The memories to create.
    pub memories: Vec<PlannedMemory>,
    /// The counts and lists the report carries.
    pub report: ConversionReport,
    /// True when preflight blocks the conversion: problems are present and
    /// `--skip-invalid` did not drop them (`!report.problems.is_empty() &&
    /// !skip_invalid`). Nothing is written then.
    pub blocked: bool,
}

impl Plan {
    /// True when the plan creates nothing: no notes, gates, comments, edges
    /// or memories. A re-run that finds everything already in the store is
    /// empty, so it commits nothing and checkpoints nothing.
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
            && self.gates.is_empty()
            && self.comments.is_empty()
            && self.edges.is_empty()
            && self.memories.is_empty()
    }
}

/// What a conversion returns: the report and whether preflight blocks it.
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionOutcome {
    /// The report of contract section 8.
    pub report: ConversionReport,
    /// True when preflight blocks the conversion: problems are present and
    /// `--skip-invalid` did not drop them (`!problems.is_empty() &&
    /// !skip_invalid`). Nothing is written then.
    pub blocked: bool,
}

/// The prefix part of a bd id: everything before the first `-`, or the whole
/// id when it has none.
fn id_prefix(id: &str) -> &str {
    match id.split_once('-') {
        Some((prefix, _)) => prefix,
        None => id,
    }
}

/// The mutable state of one planning pass over the export records.
struct Planner<'a> {
    prefix: &'a str,
    state: &'a StoreState,
    report: ConversionReport,
    notes: Vec<PlannedNote>,
    comments: Vec<PlannedComment>,
    memories: Vec<PlannedMemory>,
    gate_records: Vec<BdIssue>,
    candidates: Vec<DependencyCandidate>,
    seen_issue_ids: BTreeSet<String>,
    prefixes: BTreeSet<String>,
    planned_issue_ids: BTreeSet<String>,
    planned_wisp_ids: BTreeSet<String>,
    wisp_bd_ids: BTreeSet<String>,
    planned_wisp_bd_labels: BTreeSet<String>,
    planned_comment_ids: BTreeSet<String>,
    planned_memory_texts: BTreeMap<String, String>,
}

/// Plan one conversion over the parsed bd export records (contract sections 3
/// to 8): classification, preflight, issue and wisp mapping, comments,
/// memories, the gates and the six edge rules, and every count the report
/// carries. Pure over `records` and the store state `state`: no store and no
/// process.
///
/// `prefix` is the store's id prefix, which decides which Issue-classified bd
/// ids are valid. Problem records are never planned in either mode;
/// `skip_invalid` decides only whether they block the conversion, which is
/// recorded in [`Plan::blocked`] and carried into
/// [`ConversionOutcome::blocked`]. `report.mode` and `report.source.kind`
/// stay empty for the caller to set.
pub fn plan(records: &[Record], state: &StoreState, prefix: &str, skip_invalid: bool) -> Plan {
    let mut planner = Planner {
        prefix,
        state,
        report: ConversionReport::default(),
        notes: Vec::new(),
        comments: Vec::new(),
        memories: Vec::new(),
        gate_records: Vec::new(),
        candidates: Vec::new(),
        seen_issue_ids: BTreeSet::new(),
        prefixes: BTreeSet::new(),
        planned_issue_ids: BTreeSet::new(),
        planned_wisp_ids: BTreeSet::new(),
        wisp_bd_ids: BTreeSet::new(),
        planned_wisp_bd_labels: BTreeSet::new(),
        planned_comment_ids: BTreeSet::new(),
        planned_memory_texts: BTreeMap::new(),
    };
    planner.report.source.records = records.len();
    for record in records {
        planner.record(record);
    }
    let mut plan = planner.finish();
    plan.blocked = !plan.report.problems.is_empty() && !skip_invalid;
    plan
}

impl Planner<'_> {
    /// Walk one record, in export order.
    fn record(&mut self, record: &Record) {
        match record {
            Record::Unknown(_) => self.report.skipped.unknown_type += 1,
            Record::Memory { key, value } => self.memory(key, value),
            Record::Issue(issue) => match classify(issue) {
                Class::Gate => self.gate(issue),
                Class::Infra(kind) => self.infra(issue, &kind),
                Class::Wisp => self.wisp(issue),
                Class::Issue => self.issue(issue),
            },
        }
    }

    /// An infra bead: skipped and counted by kind; its comments are dropped
    /// and its dependencies still become candidates (they dangle).
    fn infra(&mut self, issue: &BdIssue, kind: &str) {
        self.report.skipped.infra.total += 1;
        *self
            .report
            .skipped
            .infra
            .by_type
            .entry(kind.to_string())
            .or_insert(0) += 1;
        self.report.dropped.comments += issue.comments().len();
        self.gather_candidates(issue);
    }

    /// Gather the dependency candidates of one issue record. A dependency's
    /// `created_at` falls back to the owning record's normalised `created_at`.
    fn gather_candidates(&mut self, issue: &BdIssue) {
        let owner_created_at = issue.str("created_at").as_deref().and_then(normalise_ts);
        for dependency in issue.dependencies() {
            let (Some(depends_on_id), Some(dep_type)) =
                (dependency.depends_on_id, dependency.dep_type)
            else {
                continue;
            };
            let created_at = dependency
                .created_at
                .as_deref()
                .and_then(normalise_ts)
                .or_else(|| owner_created_at.clone())
                .unwrap_or_default();
            self.candidates.push(DependencyCandidate {
                issue_id: dependency.issue_id.unwrap_or_else(|| issue.id.clone()),
                depends_on_id,
                dep_type,
                created_at,
                created_by: dependency.created_by,
                metadata: dependency.metadata,
            });
        }
    }

    /// Check and map a bd priority; an invalid one is a `bad_priority`
    /// problem.
    fn checked_priority(&self, issue: &BdIssue, problems: &mut Vec<Problem>) -> Option<i64> {
        match parse_priority(issue.raw("priority")) {
            Ok(priority) => Some(priority),
            Err(()) => {
                let raw = issue
                    .raw("priority")
                    .map(Value::to_string)
                    .unwrap_or_else(|| "null".to_string());
                problems.push(Problem {
                    code: "bad_priority",
                    id: issue.id.clone(),
                    detail: format!("priority must be 0 to 4, got {raw}"),
                });
                None
            }
        }
    }

    /// Check and normalise a bd `created_at`; a missing or unparsable one is
    /// a `bad_timestamp` problem.
    fn checked_created_at(&self, issue: &BdIssue, problems: &mut Vec<Problem>) -> Option<String> {
        let created_at = issue.str("created_at").as_deref().and_then(normalise_ts);
        if created_at.is_none() {
            let detail = match issue.raw("created_at") {
                None | Some(Value::Null) => "created_at is missing".to_string(),
                Some(Value::String(raw)) => {
                    format!("created_at {raw:?} is not an RFC 3339 timestamp")
                }
                Some(other) => format!("created_at is not a timestamp string: {other}"),
            };
            problems.push(Problem {
                code: "bad_timestamp",
                id: issue.id.clone(),
                detail,
            });
        }
        created_at
    }

    /// An Issue-classified record: preflight, then a planned note unless the
    /// store already holds the id. Its comments are planned either way.
    fn issue(&mut self, issue: &BdIssue) {
        self.prefixes.insert(id_prefix(&issue.id).to_string());
        let mut problems = Vec::new();
        if let Some(reason) = label_shape_reason("Issue", &issue.id, self.prefix) {
            let export_prefix = id_prefix(&issue.id);
            problems.push(Problem {
                code: "bad_id",
                id: issue.id.clone(),
                detail: format!(
                    "bd id {:?} cannot be kept in a store with prefix {:?}: {reason}; the export uses the prefix {export_prefix:?} (create the store with `rbd init --prefix {export_prefix}`)",
                    issue.id, self.prefix
                ),
            });
        }
        if !self.seen_issue_ids.insert(issue.id.clone()) {
            problems.push(Problem {
                code: "duplicate_id",
                id: issue.id.clone(),
                detail: format!(
                    "id {:?} appears more than once in the export; the first occurrence is kept",
                    issue.id
                ),
            });
        }
        let priority = self.checked_priority(issue, &mut problems);
        let created_at = self.checked_created_at(issue, &mut problems);
        if !problems.is_empty() {
            self.report.problems.extend(problems);
            self.report.dropped.comments += issue.comments().len();
            self.gather_candidates(issue);
            return;
        }
        self.gather_candidates(issue);
        let priority = priority.unwrap_or(DEFAULT_PRIORITY);
        let created_at = created_at.unwrap_or_default();
        if self.state.issue_ids.contains(&issue.id) {
            self.report.existing_skipped.issues += 1;
            self.comments_for(issue, &created_at);
            return;
        }
        let note = self.build_note(
            issue,
            issue.id.clone(),
            "Issue",
            Vec::new(),
            priority,
            created_at.clone(),
        );
        self.notes.push(note);
        self.planned_issue_ids.insert(issue.id.clone());
        self.report.created.issues += 1;
        self.comments_for(issue, &created_at);
    }

    /// An ephemeral record: a Wisp with a minted id, unless the store already
    /// holds a wisp labelled with this bd id. Wisps carry no edges or
    /// comments, so those are dropped and counted.
    fn wisp(&mut self, issue: &BdIssue) {
        self.wisp_bd_ids.insert(issue.id.clone());
        let mut problems = Vec::new();
        let priority = self.checked_priority(issue, &mut problems);
        let created_at = self.checked_created_at(issue, &mut problems);
        if !problems.is_empty() {
            self.report.problems.extend(problems);
            self.report.dropped.comments += issue.comments().len();
            self.gather_candidates(issue);
            return;
        }
        self.gather_candidates(issue);
        self.report.dropped.comments += issue.comments().len();
        let bd_label = format!("bd-id:{}", issue.id);
        if self.state.wisp_bd_ids.contains_key(&bd_label)
            || self.planned_wisp_bd_labels.contains(&bd_label)
        {
            self.report.existing_skipped.wisps += 1;
            return;
        }
        self.planned_wisp_bd_labels.insert(bd_label.clone());
        let mut length =
            hash_length((self.state.wisp_ids.len() + self.planned_wisp_ids.len()) as u64);
        let max_length = max_wisp_hash_len(self.prefix);
        let id = loop {
            let candidate = wisp_id(self.prefix, &issue.id, length);
            if !self.state.wisp_ids.contains(&candidate)
                && !self.planned_wisp_ids.contains(&candidate)
            {
                break Some(candidate);
            }
            length += 1;
            if length > max_length {
                break None;
            }
        };
        let Some(id) = id else {
            self.report.problems.push(Problem {
                code: "bad_id",
                id: issue.id.clone(),
                detail: format!(
                    "no unused wisp id is available for the store prefix {:?}: every hash length up to {max_length} characters is taken",
                    self.prefix
                ),
            });
            return;
        };
        self.planned_wisp_ids.insert(id.clone());
        let note = self.build_note(
            issue,
            id,
            "Wisp",
            vec![bd_label],
            priority.unwrap_or(DEFAULT_PRIORITY),
            created_at.unwrap_or_default(),
        );
        self.notes.push(note);
        self.report.created.wisps += 1;
    }

    /// A gate record: preflight, then handed to [`plan_gates`]. Its comments
    /// and labels are counted there (or dropped here when the record cannot
    /// convert), and an empty title counts under `notes.empty_title`.
    fn gate(&mut self, issue: &BdIssue) {
        let mut problems = Vec::new();
        let _ = self.checked_created_at(issue, &mut problems);
        if !problems.is_empty() {
            self.report.problems.extend(problems);
            self.report.dropped.comments += issue.comments().len();
            self.gather_candidates(issue);
            return;
        }
        self.gather_candidates(issue);
        if title_of(issue).1 {
            self.report.notes.empty_title += 1;
        }
        self.gate_records.push(issue.clone());
    }

    /// Plan the comments of one converted Issue (new or already in the store):
    /// a blank text is dropped and counted, an id the store or this plan
    /// already holds is skipped as existing, and the rest become
    /// [`PlannedComment`]s. A bd comment with no id is hashed with its
    /// 0-based index on the issue (`#idx-<index>`, which no bd comment id
    /// can be) so two id-less comments on one issue get distinct ids.
    fn comments_for(&mut self, issue: &BdIssue, issue_created_at: &str) {
        for (index, comment) in issue.comments().into_iter().enumerate() {
            if comment.text.trim().is_empty() {
                self.report.dropped.comments += 1;
                continue;
            }
            let bd_comment_id = match &comment.id {
                Some(id) => id.clone(),
                None => format!("#idx-{index}"),
            };
            let id = comment_id(&issue.id, &bd_comment_id, 0);
            if self.state.comment_ids.contains(&id) || self.planned_comment_ids.contains(&id) {
                self.report.existing_skipped.comments += 1;
                continue;
            }
            let author = comment
                .author
                .clone()
                .unwrap_or_else(|| "unknown".to_string());
            let created_at = comment
                .created_at
                .as_deref()
                .and_then(normalise_ts)
                .unwrap_or_else(|| issue_created_at.to_string());
            self.planned_comment_ids.insert(id.clone());
            self.comments.push(PlannedComment {
                id,
                issue: issue.id.clone(),
                author,
                created_at,
                text: comment.text,
            });
            self.report.created.comments += 1;
        }
    }

    /// Build one Issue or Wisp note from a validated bd record, applying the
    /// Task 4 tables: status (and its notes counters), type with a `bd-type:`
    /// label, labels with `pinned`, `template` and `extra_labels`, the claim
    /// fields for `in_progress`, the timestamp fallbacks and the dropped
    /// fields.
    fn build_note(
        &mut self,
        issue: &BdIssue,
        id: String,
        label: &'static str,
        extra_labels: Vec<String>,
        priority: i64,
        created_at: String,
    ) -> PlannedNote {
        let (title, untitled) = title_of(issue);
        if untitled {
            self.report.notes.empty_title += 1;
        }
        let assignee = issue.str("assignee");
        let mapping = map_status(issue.str("status").as_deref(), assignee.is_some());
        if mapping.blocked_to_open {
            self.report.notes.blocked_to_open += 1;
        }
        if mapping.in_progress_unclaimed {
            self.report.notes.in_progress_unclaimed += 1;
        }
        if let Some(unknown) = &mapping.unknown_status {
            *self
                .report
                .notes
                .unknown_status
                .entry(unknown.clone())
                .or_insert(0) += 1;
        }
        let template = issue.bool("is_template");
        let mut status = mapping.status.to_string();
        if template {
            self.report.templates += 1;
            if status != "closed" {
                status = "deferred".to_string();
            }
        }
        let (type_, bd_type_label) = map_type(issue.str("issue_type").as_deref());
        let updated_at = issue
            .str("updated_at")
            .as_deref()
            .and_then(normalise_ts)
            .unwrap_or_else(|| created_at.clone());
        let closed = status == "closed";
        let closed_at = if closed {
            issue
                .str("closed_at")
                .as_deref()
                .and_then(normalise_ts)
                .or_else(|| Some(updated_at.clone()))
        } else {
            None
        };
        let close_reason = if closed {
            issue.str("close_reason")
        } else {
            None
        };
        let claimed = mapping.claim && status == "in_progress";
        let claimed_by = if claimed { assignee.clone() } else { None };
        let claimed_at = if claimed {
            Some(
                issue
                    .str("started_at")
                    .as_deref()
                    .and_then(normalise_ts)
                    .unwrap_or_else(|| updated_at.clone()),
            )
        } else {
            None
        };
        let mut added: Vec<String> = Vec::new();
        if let Some(label) = bd_type_label {
            added.push(label);
        }
        if mapping.pinned_label || issue.bool("pinned") {
            added.push("pinned".to_string());
        }
        if template {
            added.push("template".to_string());
        }
        added.extend(extra_labels);
        let (labels, dropped) = normalise_labels(&issue.labels(), &added);
        self.report.dropped.labels += dropped;
        for field in dropped_fields(issue) {
            *self.report.dropped.fields.entry(field).or_insert(0) += 1;
        }
        PlannedNote {
            label,
            id,
            title,
            status,
            priority,
            type_,
            assignee,
            labels,
            created_at,
            updated_at,
            created_by: issue.str("created_by"),
            closed_at,
            close_reason,
            claimed_by,
            claimed_at,
            external_ref: issue.str("external_ref"),
            description: issue.str("description"),
            design: issue.str("design"),
            acceptance: issue.str("acceptance_criteria"),
            notes: issue.str("notes"),
        }
    }

    /// Plan one memory line: keep a valid key, else derive one with the
    /// `-2`..`-9` suffix search; skip an existing memory with the same text,
    /// report a different text as a conflict, and record a derived key under
    /// `notes.memory_key_changed`.
    fn memory(&mut self, key: &str, value: &str) {
        if value.len() > MAX_MEMORY_BYTES {
            self.report.problems.push(Problem {
                code: "bad_text",
                id: key.to_string(),
                detail: format!(
                    "the memory text is {} bytes; the limit is {MAX_MEMORY_BYTES}",
                    value.len()
                ),
            });
            return;
        }
        let resolved = if is_valid_key(key) {
            key.to_string()
        } else {
            match derive_key(value) {
                Ok(base) => self.free_memory_key(base, value),
                Err(_) => {
                    self.report.problems.push(Problem {
                        code: "bad_id",
                        id: key.to_string(),
                        detail: format!(
                            "memory key {key:?} is not valid and its text has no word to derive a key from"
                        ),
                    });
                    return;
                }
            }
        };
        if resolved != key {
            self.report.notes.memory_key_changed.push(MemoryKeyChange {
                old: key.to_string(),
                new: resolved.clone(),
            });
        }
        match self.memory_text(&resolved).map(str::to_string) {
            Some(existing) if existing == value => {
                self.report.existing_skipped.memories += 1;
            }
            Some(_) => {
                self.report.conflicts.push(MemoryConflict {
                    key: resolved.clone(),
                    detail: format!(
                        "a memory with key {resolved:?} already exists with different text"
                    ),
                });
            }
            None => {
                self.planned_memory_texts
                    .insert(resolved.clone(), value.to_string());
                self.memories.push(PlannedMemory {
                    key: resolved,
                    text: value.to_string(),
                });
                self.report.created.memories += 1;
            }
        }
    }

    /// The key a memory is stored under when bd's key is not a valid rbd key:
    /// `derive_key`'s base, then the `-2`..`-9` suffixes on the base cut to
    /// [`SUFFIX_BASE_LEN`] the way `remember` cuts it ([`truncate_key`]),
    /// looking at the store's memories and the ones this plan already holds.
    /// When every suffix is taken by different text the base comes back and
    /// the caller reports the conflict on it.
    fn free_memory_key(&self, base: String, value: &str) -> String {
        match self.memory_text(&base) {
            None => base,
            Some(existing) if existing == value => base,
            Some(_) => {
                let suffix_base = truncate_key(&base, SUFFIX_BASE_LEN);
                for suffix in 2..=9 {
                    let candidate = format!("{suffix_base}-{suffix}");
                    match self.memory_text(&candidate) {
                        None => return candidate,
                        Some(existing) if existing == value => return candidate,
                        Some(_) => continue,
                    }
                }
                base
            }
        }
    }

    /// The text of a memory this plan or the store already holds under `key`.
    fn memory_text(&self, key: &str) -> Option<&str> {
        self.planned_memory_texts
            .get(key)
            .or_else(|| self.state.memory_texts.get(key))
            .map(String::as_str)
    }

    /// Fold the gathered records into the plan: the edge rules, the gates,
    /// the sorted arrays and the report.
    fn finish(mut self) -> Plan {
        self.report.source.prefixes = std::mem::take(&mut self.prefixes).into_iter().collect();
        let mut converted_issues = self.state.issue_ids.clone();
        converted_issues.extend(self.planned_issue_ids.iter().cloned());
        let converted_gates: BTreeSet<String> = self
            .gate_records
            .iter()
            .map(|gate| gate.id.clone())
            .collect();
        let mut wisp_endpoints = self.wisp_bd_ids.clone();
        wisp_endpoints.extend(self.state.wisp_ids.iter().cloned());
        for label in self.state.wisp_bd_ids.keys() {
            if let Some(bd_id) = label.strip_prefix("bd-id:") {
                wisp_endpoints.insert(bd_id.to_string());
            }
        }
        let EdgeOutcome {
            edges: planned_edges,
            created: edge_counts,
            existing_skipped: edges_existing_skipped,
            dangling,
            wisp,
            identity,
            self_edge,
            duplicate,
            extra_parent,
            cycle_downgraded,
            unknown_dep_type,
        } = plan_edges(
            &self.candidates,
            self.state,
            &converted_issues,
            &converted_gates,
            &wisp_endpoints,
        );
        self.report.created.edges = edge_counts;
        self.report.existing_skipped.edges = edges_existing_skipped;
        self.report.dropped.edges.dangling = dangling;
        self.report.dropped.edges.wisp = wisp;
        self.report.dropped.edges.identity = identity;
        self.report.dropped.edges.self_edge = self_edge;
        self.report.dropped.edges.duplicate = duplicate;
        self.report.notes.extra_parent = extra_parent;
        let mut cycle_downgraded = cycle_downgraded;
        cycle_downgraded.sort();
        self.report.notes.cycle_downgraded = cycle_downgraded;
        self.report.notes.unknown_dep_type = unknown_dep_type;

        let GateOutcome {
            gates: planned_gates,
            created: gates_created,
            existing_skipped: gates_existing_skipped,
            orphans,
            by_await_type,
            dropped_labels,
            dropped_comments,
        } = plan_gates(
            &self.gate_records,
            &self.candidates,
            &converted_issues,
            self.state,
        );
        self.report.created.gates = gates_created;
        self.report.existing_skipped.gates = gates_existing_skipped;
        let mut orphans = orphans;
        orphans.sort();
        self.report.skipped.orphan_gates = orphans;
        self.report.gates.by_await_type = by_await_type;
        self.report.dropped.labels += dropped_labels;
        self.report.dropped.comments += dropped_comments;

        self.report
            .problems
            .sort_by(|a, b| a.code.cmp(b.code).then_with(|| a.id.cmp(&b.id)));
        self.report
            .conflicts
            .sort_by(|a, b| a.key.cmp(&b.key).then_with(|| a.detail.cmp(&b.detail)));
        self.report
            .notes
            .memory_key_changed
            .sort_by(|a, b| a.old.cmp(&b.old).then_with(|| a.new.cmp(&b.new)));

        Plan {
            notes: self.notes,
            gates: planned_gates,
            comments: self.comments,
            edges: planned_edges,
            memories: self.memories,
            report: self.report,
            blocked: false,
        }
    }
}

/// A non-empty string value; `None` for anything else.
fn field_text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The string items of an array value; empty for anything else.
fn string_items(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// The object items of an array value; empty for anything else.
fn object_items(value: Option<&Value>) -> impl Iterator<Item = &Map<String, Value>> {
    let items: &[Value] = match value {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    items.iter().filter_map(Value::as_object)
}

/// The JSON type of a value, for the "not an object" message.
fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}
// --- store and process layer ------------------------------------------------

/// Where the bd export comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvertInput {
    /// Run `bd export --all --include-memories` in this directory.
    Bd {
        /// The working directory the bd command runs in.
        dir: PathBuf,
    },
    /// Read a saved export from this file.
    File(PathBuf),
    /// Read a saved export from standard input.
    Stdin,
}

/// One `rbd convert-from-bd` request: the store, its prefix, the input, the
/// two switches and the actor validation records carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertRequest {
    /// The store's data directory (relate's markdown vault).
    pub data: PathBuf,
    /// The store's issue id prefix, which decides which bd ids are valid.
    pub prefix: String,
    /// Where the export is read from.
    pub input: ConvertInput,
    /// Plan under a shared lock and write nothing.
    pub dry_run: bool,
    /// Drop problem records and their dependents instead of blocking.
    pub skip_invalid: bool,
    /// The actor validation records carry.
    pub actor: String,
}

// The `cfg(test)` atomicity seam: when set, `write_plan` fails after the
// issue and wisp writes with this message, so a test can prove the whole
// transaction rolls back.
#[cfg(test)]
thread_local! {
    static FAIL_AFTER_ISSUES: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

/// Set the `cfg(test)` atomicity seam for the current thread (`None` clears
/// it). Compile-time only: never an environment variable.
#[cfg(test)]
pub(crate) fn fail_after_issues(message: Option<&'static str>) {
    FAIL_AFTER_ISSUES.with(|cell| cell.set(message));
}

/// The program name `bd` is run by: `bd.exe` on Windows, `bd` elsewhere.
pub fn bd_program() -> &'static str {
    if cfg!(windows) {
        "bd.exe"
    } else {
        "bd"
    }
}

/// Run `bd export --all --include-memories` in `dir` and return its stdout.
///
/// This is the only bd command rbd ever runs (bd is read-only). A missing
/// `dir` is exit 3; a missing bd program is exit 2 with the documented hint;
/// a non-zero exit is exit 1 with the stderr text in `error.details`.
pub fn run_bd_export(dir: &Path) -> Result<String> {
    run_bd_export_with(dir, bd_program())
}

/// The body of [`run_bd_export`] with the program name as a parameter, so a
/// test can point it at a fake script.
fn run_bd_export_with(dir: &Path, program: &str) -> Result<String> {
    if !dir.is_dir() {
        return Err(Error::NotFound(format!(
            "bd directory {} not found",
            dir.display()
        )));
    }
    let output = match Command::new(program)
        .args(["export", "--all", "--include-memories"])
        .current_dir(dir)
        .output()
    {
        Ok(output) => output,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::Usage(
                "bd not found on PATH; pass --from <export.jsonl>".to_string(),
            ));
        }
        Err(err) => {
            return Err(Error::Unexpected(format!("cannot run {program}: {err}")));
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(
            Error::Unexpected(format!("{program} export failed: {}", output.status))
                .with_details(serde_json::json!({ "stderr": stderr })),
        );
    }
    decode(&output.stdout)
}

/// Decode export bytes as UTF-8, stripping one leading BOM. Invalid UTF-8 is
/// exit 6.
fn decode(bytes: &[u8]) -> Result<String> {
    let text = String::from_utf8(bytes.to_vec())
        .map_err(|err| Error::Validation(format!("the bd export is not valid UTF-8: {err}")))?;
    Ok(match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => text,
    })
}

/// Read the export text and its source kind: `bd_export` when bd was run,
/// `file` for a saved export (stdin included).
///
/// A missing `--from` file is exit 3; any other read error is exit 1 with the
/// path and OS error in `error.details`.
pub fn read_input(input: &ConvertInput) -> Result<(String, &'static str)> {
    match input {
        ConvertInput::Bd { dir } => Ok((run_bd_export(dir)?, "bd_export")),
        ConvertInput::File(path) => {
            let bytes = std::fs::read(path).map_err(|err| match err.kind() {
                // Only a file that is really gone is exit 3. Windows reports a
                // directory read as NotFound too, so check that the path does
                // not exist: a directory, or any other existing path that
                // cannot be read, is exit 1 with path and OS error in details.
                std::io::ErrorKind::NotFound if !path.exists() => {
                    Error::NotFound(format!("{} not found", path.display()))
                }
                _ => Error::Unexpected(format!("cannot read {}: {err}", path.display()))
                    .with_details(serde_json::json!({
                        "path": path.display().to_string(),
                        "os_error": err.to_string(),
                    })),
            })?;
            Ok((decode(&bytes)?, "file"))
        }
        ConvertInput::Stdin => Ok((read_export_stream(std::io::stdin())?, "file")),
    }
}

/// Read an export's bytes from a stream (stdin) and decode them as UTF-8,
/// stripping one leading BOM.
fn read_export_stream<R: Read>(mut reader: R) -> Result<String> {
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|err| Error::Unexpected(format!("cannot read the export: {err}")))?;
    decode(&bytes)
}

/// Read the store state the plan needs: existing note names, the wisp
/// `bd-id:` labels, each gate's issue and reason, the memories, the
/// Issue-to-Issue edges, the existing `PARENT_OF` parents and the blocking
/// precedence pairs.
fn read_state(conn: &mut Connection) -> Result<StoreState> {
    let mut state = StoreState {
        issue_ids: crate::validate::node_names(conn, "Issue")?
            .into_iter()
            .collect(),
        comment_ids: crate::validate::node_names(conn, "Comment")?
            .into_iter()
            .collect(),
        ..StoreState::default()
    };

    let wisps = run(
        conn,
        "MATCH (w:Wisp) RETURN w.name, w.labels",
        BTreeMap::new(),
    )?;
    for row in &wisps.rows {
        let Some(name) = row.first().and_then(opt_str) else {
            continue;
        };
        for label in row.get(1).map(list_of_strings).unwrap_or_default() {
            if label.starts_with("bd-id:") {
                state.wisp_bd_ids.insert(label, name.clone());
            }
        }
        state.wisp_ids.insert(name);
    }

    let gates = run(
        conn,
        "MATCH (g:Gate) OPTIONAL MATCH (g)-[:GATES]->(i:Issue) \
         RETURN g.name, i.name, g.reason",
        BTreeMap::new(),
    )?;
    for row in &gates.rows {
        let Some(name) = row.first().and_then(opt_str) else {
            continue;
        };
        state.gate_ids.insert(
            name,
            ExistingGate {
                issue: row.get(1).and_then(opt_str).unwrap_or_default(),
                reason: row.get(2).and_then(opt_str),
            },
        );
    }

    let memories = run(
        conn,
        "MATCH (m:Memory) RETURN m.name, m.description",
        BTreeMap::new(),
    )?;
    for row in &memories.rows {
        let Some(key) = row.first().and_then(opt_str) else {
            continue;
        };
        state
            .memory_texts
            .insert(key, row.get(1).and_then(opt_str).unwrap_or_default());
    }

    let edges = run(
        conn,
        "MATCH (a:Issue)-[r]->(b:Issue) RETURN type(r), a.name, b.name",
        BTreeMap::new(),
    )?;
    for row in &edges.rows {
        let (Some(type_), Some(from), Some(to)) = (
            row.first().and_then(opt_str),
            row.get(1).and_then(opt_str),
            row.get(2).and_then(opt_str),
        ) else {
            continue;
        };
        state.edges.insert((type_, from, to));
    }

    let parents = run(
        conn,
        "MATCH (p:Issue)-[:PARENT_OF]->(c:Issue) RETURN c.name, p.name",
        BTreeMap::new(),
    )?;
    for row in &parents.rows {
        let (Some(child), Some(parent)) =
            (row.first().and_then(opt_str), row.get(1).and_then(opt_str))
        else {
            continue;
        };
        state.parent_of.entry(child).or_default().push(parent);
    }

    state.precedence = crate::deps::precedence_edges(conn)?;
    Ok(state)
}

/// Write one planned conversion inside the caller's transaction, in the
/// contract's order: issues and wisps, then gates and comments, then edges,
/// then memories. Returns every `(label, name)` node created, which
/// [`crate::validate::validate_store`] needs as its created set.
fn write_plan(conn: &mut Connection, plan: &Plan) -> Result<BTreeSet<(String, String)>> {
    let mut created = BTreeSet::new();
    for note in &plan.notes {
        write_note(conn, note)?;
        created.insert((note.label.to_string(), note.id.clone()));
    }
    #[cfg(test)]
    if let Some(message) = FAIL_AFTER_ISSUES.with(|cell| cell.get()) {
        return Err(Error::Unexpected(message.to_string()));
    }
    for gate in &plan.gates {
        write_gate(conn, gate)?;
        created.insert(("Gate".to_string(), gate.id.clone()));
    }
    for comment in &plan.comments {
        write_comment(conn, comment)?;
        created.insert(("Comment".to_string(), comment.id.clone()));
    }
    for edge in &plan.edges {
        write_edge(conn, edge)?;
    }
    for memory in &plan.memories {
        crate::memories::create_memory(conn, &memory.key, &memory.text, None)?;
        created.insert(("Memory".to_string(), memory.key.clone()));
    }
    Ok(created)
}

/// Push a property only when its optional value is set: a converted note
/// carries only the properties bd had (no "now" and no absent fields).
fn push_opt<'a>(props: &mut Vec<(&'a str, relate::Value)>, key: &'a str, value: &Option<String>) {
    if let Some(value) = value {
        props.push((key, text(value)));
    }
}

/// The `CREATE` clause's property assignment list (`key: $key`, comma-joined)
/// and the properties bound as query parameters, for one property slice.
fn props_clause(props: &[(&str, relate::Value)]) -> (String, BTreeMap<String, relate::Value>) {
    let assignments: Vec<String> = props
        .iter()
        .map(|(key, _)| format!("{key}: ${key}"))
        .collect();
    let bound: BTreeMap<String, relate::Value> = props
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect();
    (assignments.join(", "), bound)
}

/// Write one new node of `label` with the given properties.
fn create_node(conn: &mut Connection, label: &str, props: &[(&str, relate::Value)]) -> Result<()> {
    let (assignments, bound) = props_clause(props);
    run(
        conn,
        &format!("CREATE (n:{label} {{{assignments}}})"),
        bound,
    )?;
    Ok(())
}

/// Write one Issue or Wisp note with every property of its [`PlannedNote`].
fn write_note(conn: &mut Connection, note: &PlannedNote) -> Result<()> {
    let mut props: Vec<(&str, relate::Value)> = vec![
        ("name", text(&note.id)),
        ("title", text(&note.title)),
        ("status", text(&note.status)),
        ("priority", relate::Value::Int(note.priority)),
        ("type", text(&note.type_)),
        ("created_at", text(&note.created_at)),
        ("updated_at", text(&note.updated_at)),
    ];
    push_opt(&mut props, "assignee", &note.assignee);
    if !note.labels.is_empty() {
        props.push(("labels", relate::Value::List(Arc::new(texts(&note.labels)))));
    }
    push_opt(&mut props, "created_by", &note.created_by);
    push_opt(&mut props, "closed_at", &note.closed_at);
    push_opt(&mut props, "close_reason", &note.close_reason);
    push_opt(&mut props, "claimed_by", &note.claimed_by);
    push_opt(&mut props, "claimed_at", &note.claimed_at);
    push_opt(&mut props, "external_ref", &note.external_ref);
    push_opt(&mut props, "description", &note.description);
    push_opt(&mut props, "design", &note.design);
    push_opt(&mut props, "acceptance", &note.acceptance);
    push_opt(&mut props, "notes", &note.notes);
    create_node(conn, note.label, &props)
}

/// Write one Gate note and its `GATES` edge to the converted issue (no edge
/// properties).
fn write_gate(conn: &mut Connection, gate: &PlannedGate) -> Result<()> {
    let mut props: Vec<(&str, relate::Value)> = vec![
        ("name", text(&gate.id)),
        ("type", text("human")),
        ("state", text(gate.state)),
        ("reason", text(&gate.reason)),
        ("created_at", text(&gate.created_at)),
        ("updated_at", text(&gate.updated_at)),
    ];
    push_opt(&mut props, "checked_at", &gate.checked_at);
    push_opt(&mut props, "created_by", &gate.created_by);
    let (assignments, mut bound) = props_clause(&props);
    bound.insert("issue".to_string(), text(&gate.issue));
    run(
        conn,
        &format!(
            "MATCH (i:Issue {{name: $issue}}) \
             CREATE (g:Gate {{{assignments}}})-[:GATES]->(i)"
        ),
        bound,
    )?;
    Ok(())
}

/// Write one Comment note and its `ON` edge to the converted issue.
fn write_comment(conn: &mut Connection, comment: &PlannedComment) -> Result<()> {
    let props: Vec<(&str, relate::Value)> = vec![
        ("name", text(&comment.id)),
        ("author", text(&comment.author)),
        ("created_at", text(&comment.created_at)),
        ("description", text(&comment.text)),
    ];
    let (assignments, mut bound) = props_clause(&props);
    bound.insert("issue".to_string(), text(&comment.issue));
    run(
        conn,
        &format!(
            "MATCH (i:Issue {{name: $issue}}) CREATE (c:Comment {{{assignments}}})-[:ON]->(i)"
        ),
        bound,
    )?;
    Ok(())
}

/// Write one Issue-to-Issue edge with its `created_at`, optional `created_by`
/// and optional `metadata`.
fn write_edge(conn: &mut Connection, edge: &PlannedEdge) -> Result<()> {
    let mut props: Vec<(&str, relate::Value)> = vec![("created_at", text(&edge.created_at))];
    push_opt(&mut props, "created_by", &edge.created_by);
    push_opt(&mut props, "metadata", &edge.metadata);
    let (assignments, mut bound) = props_clause(&props);
    bound.insert("from".to_string(), text(&edge.from));
    bound.insert("to".to_string(), text(&edge.to));
    run(
        conn,
        &format!(
            "MATCH (a:Issue {{name: $from}}), (b:Issue {{name: $to}}) \
             CREATE (a)-[:{}{{{assignments}}}]->(b)",
            edge.type_,
        ),
        bound,
    )?;
    Ok(())
}

/// Run one conversion: read and parse the export, then either plan the dry
/// run under the shared lock or write the whole plan in one transaction under
/// the exclusive lock.
///
/// Preflight problems without `--skip-invalid` block the conversion: the
/// outcome carries `blocked: true` and nothing is written. In a conversion any
/// [`crate::validate::validate_store`] record is a bug: the transaction rolls
/// back and the error carries the records in `error.details`.
pub fn convert_from_bd(request: &ConvertRequest) -> Result<ConversionOutcome> {
    let (text, kind) = read_input(&request.input)?;
    let records = parse_export(&text)?;
    if records.is_empty() {
        return Err(Error::Usage("the bd export is empty".to_string()));
    }
    if request.dry_run {
        return crate::store::with_store_read(&request.data, |conn| {
            let state = read_state(conn)?;
            let plan = planned(&records, &state, request, kind, "dry_run");
            let blocked = plan.blocked;
            Ok(ConversionOutcome {
                report: plan.report,
                blocked,
            })
        });
    }
    convert_write(request, &records, kind)
}

/// Plan the records and stamp the report's mode and source kind.
fn planned(
    records: &[Record],
    state: &StoreState,
    request: &ConvertRequest,
    kind: &str,
    mode: &str,
) -> Plan {
    let mut plan = plan(records, state, &request.prefix, request.skip_invalid);
    plan.report.mode = mode.to_string();
    plan.report.source.kind = kind.to_string();
    plan
}

/// The write path: mirror [`crate::store::with_store_write`], retrying a
/// relate write-write conflict the whole command up to
/// [`WRITE_CONFLICT_RETRIES`] times.
fn convert_write(
    request: &ConvertRequest,
    records: &[Record],
    kind: &str,
) -> Result<ConversionOutcome> {
    refuse_unfinished_merge(&request.data)?;
    let deadline = LockDeadline::start()?;
    let mut retries = 0;
    loop {
        match convert_once(request, records, kind, &deadline) {
            Ok(outcome) => return Ok(outcome),
            Err(err) if is_write_conflict(&err) && retries < WRITE_CONFLICT_RETRIES => {
                retries += 1;
                sleep_short_random();
            }
            Err(err) => return Err(err),
        }
    }
}

/// One attempt of the write path: exclusive lock, writable open, one
/// transaction, explicit checkpoint, close, release.
fn convert_once(
    request: &ConvertRequest,
    records: &[Record],
    kind: &str,
    deadline: &LockDeadline,
) -> Result<ConversionOutcome> {
    let guard = exclusive(&request.data, deadline)?;
    let mut store = open_within(&request.data, OpenMode::Writable, deadline)?;
    let mut conn = store.connect()?;
    conn.begin().map_err(map_relate_error)?;

    let state = match read_state(&mut conn) {
        Ok(state) => state,
        Err(err) => {
            let _ = conn.rollback();
            return Err(err);
        }
    };
    let plan = planned(records, &state, request, kind, "convert");
    if plan.blocked {
        // Preflight blocks the conversion: nothing is written, and the report
        // carries none of the counts it would have created. A blocked dry run
        // keeps them.
        let _ = conn.rollback();
        let mut report = plan.report;
        report.zero_blocked_counts();
        return Ok(ConversionOutcome {
            report,
            blocked: true,
        });
    }
    if plan.is_empty() {
        // Nothing new to create: a re-run leaves every file byte-identical, so
        // there is no commit and no checkpoint to rewrite the notes.
        let _ = conn.rollback();
        drop(conn);
        store.close()?;
        drop(guard);
        return Ok(ConversionOutcome {
            report: plan.report,
            blocked: false,
        });
    }
    match write_and_validate(&request.data, &mut conn, &plan, request) {
        Ok(outcome) => {
            if let Err(err) = conn.commit() {
                let _ = conn.rollback();
                return Err(map_relate_error(err));
            }
            drop(conn);
            store.checkpoint_explicit()?;
            store.close()?;
            drop(guard);
            Ok(outcome)
        }
        Err(err) => {
            let _ = conn.rollback();
            Err(err)
        }
    }
}

/// Write the plan in the caller's transaction and run validation over it with
/// the created set. Any validation record rolls the transaction back through
/// the caller and is returned in `error.details.records`.
fn write_and_validate(
    data: &Path,
    conn: &mut Connection,
    plan: &Plan,
    request: &ConvertRequest,
) -> Result<ConversionOutcome> {
    let created = write_plan(conn, plan)?;
    let at = crate::time::now_rfc3339_millis();
    let records = crate::validate::validate_store(
        conn,
        data,
        &request.prefix,
        &request.actor,
        &at,
        &created,
    )?;
    if !records.is_empty() {
        let count = records.len();
        return Err(Error::Unexpected(format!(
            "conversion validation reported {count} record(s); nothing was written"
        ))
        .with_details(serde_json::json!({ "records": records })));
    }
    Ok(ConversionOutcome {
        report: plan.report.clone(),
        blocked: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::label_shape_reason;
    use serde_json::json;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/convert-from-bd/bd-export.jsonl");

    /// An issue built from a few typed fields, for the table tests.
    fn issue(fields: &[(&str, serde_json::Value)]) -> BdIssue {
        BdIssue {
            id: "bd-a".into(),
            map: fields
                .iter()
                .cloned()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        }
    }

    fn s(value: &str) -> serde_json::Value {
        serde_json::Value::String(value.into())
    }

    // --- reading the export ---------------------------------------------

    #[test]
    fn parse_export_reads_jsonl_with_crlf_and_blank_lines() {
        let text = "\u{feff}{\"_type\":\"issue\",\"id\":\"bd-a\"}\r\n\r\n{\"_type\":\"memory\",\"key\":\"k\",\"value\":\"v\"}\n{\"_type\":\"widget\"}\n{\"id\":\"bd-b\"}";
        let records = parse_export(text).expect("parse");
        assert_eq!(records.len(), 4);
        assert!(matches!(&records[0], Record::Issue(issue) if issue.id == "bd-a"));
        assert!(matches!(&records[1], Record::Memory { key, value } if key == "k" && value == "v"));
        assert!(matches!(&records[2], Record::Unknown(kind) if kind == "widget"));
        assert!(matches!(&records[3], Record::Issue(issue) if issue.id == "bd-b"));
    }

    #[test]
    fn invalid_json_names_the_line() {
        let err = parse_export("{\"id\":\"bd-a\"}\n{\"id\": \"bd-x\",").expect_err("bad json");
        assert_eq!(err.exit_code(), 6);
        assert!(err.message().contains("line 2"), "{}", err.message());
        let err = parse_export("[1,2,3]\n").expect_err("not an object");
        assert_eq!(err.exit_code(), 6);
        assert!(err.message().contains("line 1"), "{}", err.message());
    }

    #[test]
    fn parse_export_treats_a_non_string_type_as_unknown() {
        let text = "{\"_type\":42,\"id\":\"bd-a\"}\n{\"_type\":null,\"id\":\"bd-b\"}\n{\"_type\":\"memory\",\"key\":\"k\",\"value\":\"v\"}\n";
        let records = parse_export(text).expect("parse");
        assert_eq!(records.len(), 3);
        assert!(matches!(&records[0], Record::Unknown(_)));
        assert!(matches!(&records[1], Record::Unknown(_)));
        assert!(matches!(&records[2], Record::Memory { key, value } if key == "k" && value == "v"));
        let outcome = plan(&records, &StoreState::default(), "bd", false);
        assert_eq!(outcome.report.skipped.unknown_type, 2);
        assert!(outcome.notes.is_empty());
        assert!(outcome.report.problems.is_empty());
    }

    #[test]
    fn accessors_read_typed_fields() {
        let issue = issue(&[
            ("title", s("Fix")),
            ("empty", s("")),
            ("number", json!(3)),
            ("flag", serde_json::Value::Bool(true)),
            ("off", serde_json::Value::Bool(false)),
            (
                "dependencies",
                json!([
                    {
                        "issue_id": "bd-a",
                        "depends_on_id": "bd-b",
                        "type": "blocks",
                        "created_at": "2026-12-28T18:55:54Z",
                        "created_by": "dev",
                        "metadata": "{}"
                    },
                    5
                ]),
            ),
        ]);
        assert_eq!(issue.str("title").as_deref(), Some("Fix"));
        assert_eq!(issue.str("empty"), None);
        assert_eq!(issue.str("number"), None);
        assert_eq!(issue.str("missing"), None);
        assert_eq!(issue.raw("number"), Some(&json!(3)));
        assert_eq!(issue.raw("missing"), None);
        assert!(issue.bool("flag"));
        assert!(!issue.bool("off"));
        assert!(!issue.bool("missing"));
        assert!(!issue.bool("title"));
        let deps = issue.dependencies();
        assert_eq!(deps.len(), 1);
        assert_eq!(deps[0].issue_id.as_deref(), Some("bd-a"));
        assert_eq!(deps[0].depends_on_id.as_deref(), Some("bd-b"));
        assert_eq!(deps[0].dep_type.as_deref(), Some("blocks"));
        assert_eq!(deps[0].created_at.as_deref(), Some("2026-12-28T18:55:54Z"));
        assert_eq!(deps[0].created_by.as_deref(), Some("dev"));
        assert_eq!(deps[0].metadata, Some(s("{}")));
    }

    #[test]
    fn labels_and_comments_ignore_null_and_non_string_items() {
        assert!(issue(&[("labels", serde_json::Value::Null)])
            .labels()
            .is_empty());
        assert!(issue(&[("labels", s("a"))]).labels().is_empty());
        assert!(issue(&[("labels", json!([1, 2]))]).labels().is_empty());
        assert_eq!(
            issue(&[("labels", json!(["a", false, null, "b"]))]).labels(),
            vec!["a".to_string(), "b".to_string()]
        );
        assert!(issue(&[("comments", serde_json::Value::Null)])
            .comments()
            .is_empty());
        assert!(issue(&[("comments", s("nope"))]).comments().is_empty());
        assert!(issue(&[("dependencies", serde_json::Value::Null)])
            .dependencies()
            .is_empty());
    }

    #[test]
    fn comments_keep_empty_text_and_default_missing_fields() {
        let issue = issue(&[(
            "comments",
            json!([
                {
                    "id": "c1",
                    "author": "dev",
                    "created_at": "2026-12-28T18:55:54Z",
                    "text": "hi"
                },
                {"text": ""},
                "junk"
            ]),
        )]);
        let comments = issue.comments();
        assert_eq!(comments.len(), 2);
        assert_eq!(comments[0].id.as_deref(), Some("c1"));
        assert_eq!(comments[0].author.as_deref(), Some("dev"));
        assert_eq!(
            comments[0].created_at.as_deref(),
            Some("2026-12-28T18:55:54Z")
        );
        assert_eq!(comments[0].text, "hi");
        assert_eq!(comments[1].id, None);
        assert_eq!(comments[1].author, None);
        assert_eq!(comments[1].created_at, None);
        assert_eq!(comments[1].text, "");
    }

    // --- classification -------------------------------------------------

    #[test]
    fn classify_follows_the_contract_order() {
        assert!(matches!(
            classify(&issue(&[("issue_type", s("gate"))])),
            Class::Gate
        ));
        assert!(matches!(
            classify(&issue(&[("await_type", s("gh:pr"))])),
            Class::Gate
        ));
        assert!(matches!(
            classify(&issue(&[("issue_type", s("message"))])),
            Class::Infra(kind) if kind == "message"
        ));
        assert!(matches!(
            classify(&issue(&[("mol_type", s("swarm"))])),
            Class::Infra(kind) if kind == "molecule"
        ));
        assert!(matches!(
            classify(&issue(&[("event_kind", s("x"))])),
            Class::Infra(kind) if kind == "event"
        ));
        assert!(matches!(
            classify(&issue(&[("ephemeral", serde_json::Value::Bool(true))])),
            Class::Wisp
        ));
        assert!(matches!(
            classify(&issue(&[("issue_type", s("task"))])),
            Class::Issue
        ));
        // gate wins over ephemeral and infra
        assert!(matches!(
            classify(&issue(&[
                ("issue_type", s("gate")),
                ("ephemeral", serde_json::Value::Bool(true))
            ])),
            Class::Gate
        ));
    }

    #[test]
    fn classify_names_every_infra_type() {
        for kind in [
            "message", "molecule", "agent", "role", "rig", "convoy", "event",
        ] {
            assert!(
                matches!(classify(&issue(&[("issue_type", s(kind))])), Class::Infra(k) if k == kind),
                "issue_type {kind}"
            );
        }
    }

    // --- status table (one test per row) --------------------------------

    #[test]
    fn map_status_open() {
        let m = map_status(Some("open"), false);
        assert_eq!(m.status, "open");
        assert!(!m.claim);
        assert!(!m.pinned_label);
        assert!(!m.blocked_to_open);
        assert!(!m.in_progress_unclaimed);
        assert_eq!(m.unknown_status, None);
    }

    #[test]
    fn map_status_in_progress_with_assignee_claims() {
        let m = map_status(Some("in_progress"), true);
        assert_eq!(m.status, "in_progress");
        assert!(m.claim);
        assert!(!m.pinned_label);
        assert!(!m.blocked_to_open);
        assert!(!m.in_progress_unclaimed);
        assert_eq!(m.unknown_status, None);
    }

    #[test]
    fn map_status_in_progress_without_assignee_becomes_open() {
        let m = map_status(Some("in_progress"), false);
        assert_eq!(m.status, "open");
        assert!(!m.claim);
        assert!(m.in_progress_unclaimed);
        assert!(!m.blocked_to_open);
        assert!(!m.pinned_label);
        assert_eq!(m.unknown_status, None);
    }

    #[test]
    fn map_status_hooked_behaves_as_in_progress() {
        let claimed = map_status(Some("hooked"), true);
        assert_eq!(claimed.status, "in_progress");
        assert!(claimed.claim);
        assert!(!claimed.in_progress_unclaimed);
        let unclaimed = map_status(Some("hooked"), false);
        assert_eq!(unclaimed.status, "open");
        assert!(!unclaimed.claim);
        assert!(unclaimed.in_progress_unclaimed);
    }

    #[test]
    fn map_status_blocked_becomes_open() {
        let m = map_status(Some("blocked"), false);
        assert_eq!(m.status, "open");
        assert!(m.blocked_to_open);
        assert!(!m.claim);
        assert!(!m.pinned_label);
        assert!(!m.in_progress_unclaimed);
        assert_eq!(m.unknown_status, None);
    }

    #[test]
    fn map_status_deferred_is_kept() {
        let m = map_status(Some("deferred"), false);
        assert_eq!(m.status, "deferred");
        assert!(!m.claim);
        assert!(!m.blocked_to_open);
        assert_eq!(m.unknown_status, None);
    }

    #[test]
    fn map_status_closed_is_kept() {
        let m = map_status(Some("closed"), true);
        assert_eq!(m.status, "closed");
        assert!(!m.claim);
        assert!(!m.blocked_to_open);
        assert_eq!(m.unknown_status, None);
    }

    #[test]
    fn map_status_pinned_becomes_open_with_the_label() {
        let m = map_status(Some("pinned"), true);
        assert_eq!(m.status, "open");
        assert!(m.pinned_label);
        assert!(!m.claim);
        assert!(!m.blocked_to_open);
        assert_eq!(m.unknown_status, None);
    }

    #[test]
    fn map_status_missing_or_empty_is_open() {
        for status in [None, Some("")] {
            let m = map_status(status, false);
            assert_eq!(m.status, "open");
            assert!(!m.claim);
            assert!(!m.pinned_label);
            assert!(!m.blocked_to_open);
            assert!(!m.in_progress_unclaimed);
            assert_eq!(m.unknown_status, None);
        }
    }

    #[test]
    fn map_status_unknown_is_open_and_named() {
        let m = map_status(Some("mystery"), true);
        assert_eq!(m.status, "open");
        assert!(!m.claim);
        assert!(!m.pinned_label);
        assert!(!m.blocked_to_open);
        assert!(!m.in_progress_unclaimed);
        assert_eq!(m.unknown_status.as_deref(), Some("mystery"));
    }

    // --- type table -----------------------------------------------------

    #[test]
    fn map_type_missing_or_empty_is_task() {
        assert_eq!(map_type(None), ("task".to_string(), None));
        assert_eq!(map_type(Some("")), ("task".to_string(), None));
    }

    #[test]
    fn map_type_keeps_the_rbd_types() {
        for kept in ["task", "bug", "feature", "epic", "chore"] {
            assert_eq!(map_type(Some(kept)), (kept.to_string(), None), "{kept}");
        }
    }

    #[test]
    fn map_type_unmapped_is_task_with_a_bd_type_label() {
        assert_eq!(
            map_type(Some("decision")),
            ("task".to_string(), Some("bd-type:decision".to_string()))
        );
        assert_eq!(
            map_type(Some("spike")),
            ("task".to_string(), Some("bd-type:spike".to_string()))
        );
    }

    // --- priority table -------------------------------------------------

    #[test]
    fn parse_priority_absent_or_null_is_the_default() {
        assert_eq!(parse_priority(None), Ok(DEFAULT_PRIORITY));
        assert_eq!(parse_priority(Some(&serde_json::Value::Null)), Ok(2));
    }

    #[test]
    fn parse_priority_accepts_zero_to_four() {
        for priority in 0..=4 {
            assert_eq!(parse_priority(Some(&json!(priority))), Ok(priority));
        }
    }

    #[test]
    fn parse_priority_rejects_out_of_range_and_non_integers() {
        assert_eq!(parse_priority(Some(&json!(-1))), Err(()));
        assert_eq!(parse_priority(Some(&json!(5))), Err(()));
        assert_eq!(parse_priority(Some(&s("1"))), Err(()));
        assert_eq!(parse_priority(Some(&json!(1.5))), Err(()));
        assert_eq!(parse_priority(Some(&json!(true))), Err(()));
    }

    // --- timestamp table ------------------------------------------------

    #[test]
    fn normalise_ts_pads_seconds_to_milliseconds() {
        assert_eq!(
            normalise_ts("2026-12-28T18:55:54Z").as_deref(),
            Some("2026-12-28T18:55:54.000Z")
        );
    }

    #[test]
    fn normalise_ts_keeps_milliseconds() {
        assert_eq!(
            normalise_ts("2026-12-28T18:55:54.123Z").as_deref(),
            Some("2026-12-28T18:55:54.123Z")
        );
    }

    #[test]
    fn normalise_ts_rejects_unparsable_text() {
        assert_eq!(normalise_ts("nope"), None);
    }

    // --- labels ---------------------------------------------------------

    #[test]
    fn normalise_labels_sorts_dedups_and_counts_empty() {
        assert_eq!(
            normalise_labels(
                &["b".into(), "".into(), "a".into(), "a".into()],
                &["pinned".into()]
            ),
            (
                vec!["a".to_string(), "b".to_string(), "pinned".to_string()],
                1
            )
        );
    }

    // --- title ----------------------------------------------------------

    #[test]
    fn title_of_empty_or_missing_is_untitled() {
        assert_eq!(title_of(&issue(&[])), ("(untitled)".to_string(), true));
        assert_eq!(
            title_of(&issue(&[("title", s(""))])),
            ("(untitled)".to_string(), true)
        );
        assert_eq!(
            title_of(&issue(&[("title", s("   "))])),
            ("(untitled)".to_string(), true)
        );
    }

    #[test]
    fn title_of_keeps_a_title() {
        assert_eq!(
            title_of(&issue(&[("title", s("Fix"))])),
            ("Fix".to_string(), false)
        );
    }

    // --- dropped fields -------------------------------------------------

    #[test]
    fn dropped_fields_lists_the_present_dropped_names_sorted() {
        let issue = issue(&[
            ("owner", s("someone")),
            ("metadata", json!({})),
            ("spec_id", s("spec-1")),
            ("lease_expires_at", s("2026-12-28T19:00:59Z")),
            ("compaction_level", json!(2)),
            ("heartbeat_at", s("2026-12-28T18:55:59Z")),
            ("dependency_count", json!(0)),
            ("dependent_count", json!(0)),
            ("comment_count", json!(0)),
            ("title", s("Fix")),
        ]);
        assert_eq!(
            dropped_fields(&issue),
            vec![
                "compaction_level".to_string(),
                "heartbeat_at".to_string(),
                "lease_expires_at".to_string(),
                "metadata".to_string(),
                "owner".to_string(),
                "spec_id".to_string(),
            ]
        );
    }

    // --- fixture coverage -----------------------------------------------

    #[test]
    fn the_fixture_covers_every_mapping_row() {
        let records = parse_export(FIXTURE).expect("fixture parses");
        let issues: Vec<BdIssue> = records
            .iter()
            .filter_map(|r| match r {
                Record::Issue(i) => Some(i.clone()),
                _ => None,
            })
            .collect();
        let set = |f: &dyn Fn(&BdIssue) -> Option<String>| -> std::collections::BTreeSet<String> {
            issues.iter().filter_map(f).collect()
        };
        let statuses = set(&|i| i.str("status"));
        for s in [
            "open",
            "in_progress",
            "hooked",
            "blocked",
            "deferred",
            "closed",
            "pinned",
            "mystery",
        ] {
            assert!(statuses.contains(s), "status {s}");
        }
        let types = set(&|i| i.str("issue_type"));
        for t in [
            "task", "bug", "feature", "epic", "chore", "decision", "spike", "gate", "message",
            "molecule", "agent",
        ] {
            assert!(types.contains(t), "issue_type {t}");
        }
        let awaits = set(&|i| i.str("await_type"));
        for a in ["human", "gh:pr", "gh:run", "timer", "mail"] {
            assert!(awaits.contains(a), "await_type {a}");
        }
        let dep_types: std::collections::BTreeSet<String> = issues
            .iter()
            .flat_map(|i| i.dependencies().into_iter().filter_map(|d| d.dep_type))
            .collect();
        for d in [
            "blocks",
            "parent-child",
            "waits-for",
            "related",
            "relates-to",
            "discovered-from",
            "conditional-blocks",
            "tracks",
            "duplicates",
            "supersedes",
            "replies-to",
            "until",
            "caused-by",
            "validates",
            "delegated-from",
            "authored-by",
            "assigned-to",
            "approved-by",
            "attests",
            "teleports",
        ] {
            assert!(dep_types.contains(d), "dependency type {d}");
        }
        assert!(
            records
                .iter()
                .filter(|r| matches!(r, Record::Memory { .. }))
                .count()
                >= 2,
            "two memory lines"
        );
        assert!(
            records.iter().any(|r| matches!(r, Record::Unknown(_))),
            "an unknown _type"
        );
        assert!(
            issues.iter().any(|i| i.str("title").is_none()),
            "an empty title"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.raw("comments").is_some_and(|c| c.is_null())),
            "a null comments field"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.labels().iter().any(|l| l.is_empty())),
            "an empty label"
        );
        assert!(issues.iter().any(|i| i.bool("is_template")), "a template");
        assert!(
            issues.iter().any(|i| i.bool("ephemeral")),
            "an ephemeral issue"
        );
        assert!(
            issues.iter().any(|i| i.id.contains('.')),
            "a dotted child id"
        );
    }

    #[test]
    fn the_negative_fixtures_are_what_they_claim() {
        let foreign = include_str!("../../../tests/fixtures/convert-from-bd/foreign-prefix.jsonl");
        let records = parse_export(foreign).expect("foreign-prefix parses");
        assert_eq!(records.len(), 2);
        assert!(records
            .iter()
            .all(|r| matches!(r, Record::Issue(issue) if issue.id.starts_with("bd-"))));

        let too_long =
            include_str!("../../../tests/fixtures/convert-from-bd/memory-too-long.jsonl");
        let records = parse_export(too_long).expect("memory-too-long parses");
        assert_eq!(records.len(), 1);
        assert!(
            matches!(&records[0], Record::Memory { key, value } if key == "overflowing-memory" && value.len() == 2049),
            "one memory of 2,049 bytes"
        );

        let invalid = include_str!("../../../tests/fixtures/convert-from-bd/invalid-json.jsonl");
        let err = parse_export(invalid).expect_err("invalid-json fails on its second line");
        assert_eq!(err.exit_code(), 6);
        assert!(err.message().contains("line 2"), "{}", err.message());

        let real = include_str!("../../../tests/fixtures/convert-from-bd/bd-export-real.jsonl");
        let records = parse_export(real).expect("the captured bd export parses");
        assert!(records.iter().any(|r| matches!(r, Record::Issue(_))));
        assert!(records.iter().any(|r| matches!(r, Record::Memory { .. })));
    }
    // --- dependency table and the edge rules ------------------------------

    /// Three increasing timestamps for ordering the edge-rule tests.
    const T1: &str = "2026-12-28T18:00:00.000Z";
    const T2: &str = "2026-12-28T18:01:00.000Z";
    const T3: &str = "2026-12-28T18:02:00.000Z";

    /// One bd dependency candidate for the edge-rule tests.
    fn candidate(
        issue_id: &str,
        depends_on_id: &str,
        dep_type: &str,
        created_at: &str,
    ) -> DependencyCandidate {
        DependencyCandidate {
            issue_id: issue_id.to_string(),
            depends_on_id: depends_on_id.to_string(),
            dep_type: dep_type.to_string(),
            created_at: created_at.to_string(),
            created_by: Some("dev".to_string()),
            metadata: None,
        }
    }

    /// A set of ids for the converted, gate and wisp endpoint sets.
    fn id_set(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    /// Plan edges against an empty store, with no gates and no wisps.
    fn edge_outcome(candidates: &[DependencyCandidate], converted: &[&str]) -> EdgeOutcome {
        plan_edges(
            candidates,
            &StoreState::default(),
            &id_set(converted),
            &id_set(&[]),
            &id_set(&[]),
        )
    }

    #[test]
    fn dependency_table_maps_every_row() {
        let edge = |dep_type: &str, issue: &str, dep_on: &str| match map_dependency(
            dep_type, issue, dep_on,
        ) {
            DepMapping::Edge {
                type_,
                from,
                to,
                bd_type,
                unknown,
            } => (type_, from, to, bd_type, unknown),
            DepMapping::Identity => panic!("{dep_type} must map to an edge"),
        };
        assert_eq!(
            edge("blocks", "bd-b", "bd-a"),
            ("BLOCKS", "bd-a".into(), "bd-b".into(), None, false)
        );
        assert_eq!(
            edge("parent-child", "bd-c", "bd-p"),
            ("PARENT_OF", "bd-p".into(), "bd-c".into(), None, false)
        );
        assert_eq!(
            edge("waits-for", "bd-w", "bd-x"),
            ("WAITS_FOR", "bd-w".into(), "bd-x".into(), None, false)
        );
        assert_eq!(
            edge("related", "bd-a", "bd-b"),
            ("RELATED", "bd-a".into(), "bd-b".into(), None, false)
        );
        assert_eq!(
            edge("relates-to", "bd-a", "bd-b"),
            ("RELATED", "bd-a".into(), "bd-b".into(), None, false)
        );
        assert_eq!(
            edge("discovered-from", "bd-a", "bd-b"),
            ("DISCOVERED_FROM", "bd-a".into(), "bd-b".into(), None, false)
        );
        for dep_type in [
            "conditional-blocks",
            "tracks",
            "duplicates",
            "supersedes",
            "replies-to",
            "until",
            "caused-by",
            "validates",
            "delegated-from",
        ] {
            assert_eq!(
                edge(dep_type, "bd-a", "bd-b"),
                (
                    "RELATED",
                    "bd-a".into(),
                    "bd-b".into(),
                    Some(dep_type.to_string()),
                    false
                ),
                "{dep_type}"
            );
        }
        for dep_type in ["authored-by", "assigned-to", "approved-by", "attests"] {
            assert!(
                matches!(
                    map_dependency(dep_type, "bd-a", "bd-b"),
                    DepMapping::Identity
                ),
                "{dep_type}"
            );
        }
        assert_eq!(
            edge("teleports", "bd-a", "bd-b"),
            (
                "RELATED",
                "bd-a".into(),
                "bd-b".into(),
                Some("teleports".to_string()),
                true
            )
        );
    }

    #[test]
    fn bd_type_merges_into_bd_metadata() {
        let empty = Value::String("{}".into());
        assert_eq!(
            merge_metadata(Some(&empty), Some("conditional-blocks")).as_deref(),
            Some(r#"{"bd_type":"conditional-blocks"}"#)
        );
        let some = Value::String(r#"{"a":1}"#.into());
        assert_eq!(
            merge_metadata(Some(&some), Some("tracks")).as_deref(),
            Some(r#"{"a":1,"bd_type":"tracks"}"#)
        );
        assert_eq!(
            merge_metadata(None, Some("tracks")).as_deref(),
            Some(r#"{"bd_type":"tracks"}"#)
        );
        assert_eq!(merge_metadata(Some(&empty), None), None);
        assert_eq!(merge_metadata(None, None), None);
        let raw = Value::String("not json".into());
        assert_eq!(
            merge_metadata(Some(&raw), None).as_deref(),
            Some("not json")
        );
        // A metadata value that is not a JSON object is replaced by the
        // object holding `bd_type` alone.
        assert_eq!(
            merge_metadata(Some(&raw), Some("tracks")).as_deref(),
            Some(r#"{"bd_type":"tracks"}"#)
        );
    }

    #[test]
    fn identity_edges_are_counted_and_dropped() {
        // The other endpoint is not a converted issue: the identity rule runs
        // first, so the edge is an identity edge, not a dangling one.
        let out = edge_outcome(
            &[candidate("bd-a", "bd-gone", "authored-by", T1)],
            &["bd-a"],
        );
        assert_eq!(
            out,
            EdgeOutcome {
                identity: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_gate_attachment_is_not_an_edge() {
        // The gate is not a converted issue either, so the silent skip proves
        // the gate rule runs before the dangling rule.
        let out = plan_edges(
            &[
                candidate("bd-a", "bd-gate", "blocks", T1),
                candidate("bd-a", "bd-gate", "waits-for", T2),
            ],
            &StoreState::default(),
            &id_set(&["bd-a"]),
            &id_set(&["bd-gate"]),
            &id_set(&[]),
        );
        assert_eq!(out, EdgeOutcome::default());
    }

    #[test]
    fn an_edge_touching_a_wisp_is_counted_wisp() {
        let out = plan_edges(
            &[candidate("bd-a", "bd-wisp-1", "related", T1)],
            &StoreState::default(),
            &id_set(&["bd-a"]),
            &id_set(&[]),
            &id_set(&["bd-wisp-1"]),
        );
        assert_eq!(
            out,
            EdgeOutcome {
                wisp: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn an_edge_to_a_non_converted_issue_is_dangling() {
        let out = edge_outcome(&[candidate("bd-a", "bd-gone", "related", T1)], &["bd-a"]);
        assert_eq!(
            out,
            EdgeOutcome {
                dangling: 1,
                ..Default::default()
            }
        );

        // An endpoint that exists only in the store is part of the converted
        // set, so the edge converts.
        let mut state = StoreState::default();
        state.issue_ids.insert("bd-b".to_string());
        let mut converted = id_set(&["bd-a"]);
        converted.extend(state.issue_ids.iter().cloned());
        let out = plan_edges(
            &[candidate("bd-a", "bd-b", "related", T1)],
            &state,
            &converted,
            &id_set(&[]),
            &id_set(&[]),
        );
        assert_eq!(out.dangling, 0);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(
            (out.edges[0].from.as_str(), out.edges[0].to.as_str()),
            ("bd-a", "bd-b")
        );
    }

    #[test]
    fn a_self_edge_is_dropped() {
        let out = edge_outcome(&[candidate("bd-a", "bd-a", "related", T1)], &["bd-a"]);
        assert_eq!(
            out,
            EdgeOutcome {
                self_edge: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn duplicate_edges_collapse() {
        let out = edge_outcome(
            &[
                candidate("bd-a", "bd-b", "related", T1),
                candidate("bd-a", "bd-b", "related", T2),
            ],
            &["bd-a", "bd-b"],
        );
        assert_eq!(out.duplicate, 1);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.created.related, 1);
        assert_eq!(out.edges[0].created_at, T1);
    }

    #[test]
    fn an_existing_edge_is_skipped() {
        let mut state = StoreState::default();
        state.edges.insert((
            "RELATED".to_string(),
            "bd-a".to_string(),
            "bd-b".to_string(),
        ));
        let out = plan_edges(
            &[candidate("bd-a", "bd-b", "related", T1)],
            &state,
            &id_set(&["bd-a", "bd-b"]),
            &id_set(&[]),
            &id_set(&[]),
        );
        assert_eq!(
            out,
            EdgeOutcome {
                existing_skipped: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn the_second_parent_becomes_related() {
        let out = edge_outcome(
            &[
                candidate("bd-c", "bd-p1", "parent-child", T1),
                candidate("bd-c", "bd-p2", "parent-child", T2),
            ],
            &["bd-c", "bd-p1", "bd-p2"],
        );
        assert_eq!(out.extra_parent, 1);
        assert_eq!(out.created.parent_of, 1);
        assert_eq!(out.created.related, 1);
        let parent = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "PARENT_OF")
            .expect("one PARENT_OF edge");
        assert_eq!(
            (parent.from.as_str(), parent.to.as_str()),
            ("bd-p1", "bd-c")
        );
        let related = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "RELATED")
            .expect("one RELATED edge");
        assert_eq!(
            (related.from.as_str(), related.to.as_str()),
            ("bd-p2", "bd-c")
        );
        assert_eq!(
            related.metadata.as_deref(),
            Some(r#"{"bd_type":"parent-child"}"#)
        );
        // The result is sorted by (type, from, to).
        assert_eq!(out.edges[0].type_, "PARENT_OF");
        assert_eq!(out.edges[1].type_, "RELATED");
    }

    #[test]
    fn equal_timestamps_keep_the_smaller_parent_id() {
        // Given in descending parent-id order, so the tie-break is the parent
        // id and not the order the candidates arrive in.
        let out = edge_outcome(
            &[
                candidate("bd-c", "bd-p2", "parent-child", T1),
                candidate("bd-c", "bd-p1", "parent-child", T1),
            ],
            &["bd-c", "bd-p1", "bd-p2"],
        );
        let parent = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "PARENT_OF")
            .expect("one PARENT_OF edge");
        assert_eq!(
            (parent.from.as_str(), parent.to.as_str()),
            ("bd-p1", "bd-c")
        );
        assert_eq!(out.extra_parent, 1);
    }

    #[test]
    fn a_dotted_child_keeps_the_parent_its_id_names() {
        // bd-a's edge is the earlier one, but the child's id names bd-x.
        let out = edge_outcome(
            &[
                candidate("bd-x.1", "bd-a", "parent-child", T1),
                candidate("bd-x.1", "bd-x", "parent-child", T2),
            ],
            &["bd-x.1", "bd-a", "bd-x"],
        );
        assert_eq!(out.extra_parent, 1);
        let parent = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "PARENT_OF")
            .expect("one PARENT_OF edge");
        assert_eq!(
            (parent.from.as_str(), parent.to.as_str()),
            ("bd-x", "bd-x.1")
        );
        let related = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "RELATED")
            .expect("one RELATED edge");
        assert_eq!(
            (related.from.as_str(), related.to.as_str()),
            ("bd-a", "bd-x.1")
        );
        assert_eq!(
            related.metadata.as_deref(),
            Some(r#"{"bd_type":"parent-child"}"#)
        );
    }

    #[test]
    fn a_child_with_a_store_parent_downgrades_the_new_edge() {
        let mut state = StoreState::default();
        state
            .parent_of
            .insert("bd-c".to_string(), vec!["bd-old".to_string()]);
        let out = plan_edges(
            &[candidate("bd-c", "bd-p1", "parent-child", T1)],
            &state,
            &id_set(&["bd-c", "bd-p1", "bd-old"]),
            &id_set(&[]),
            &id_set(&[]),
        );
        assert_eq!(out.extra_parent, 1);
        assert_eq!(out.created.parent_of, 0);
        assert_eq!(out.created.related, 1);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].type_, "RELATED");
        assert_eq!(
            (out.edges[0].from.as_str(), out.edges[0].to.as_str()),
            ("bd-p1", "bd-c")
        );
        assert_eq!(
            out.edges[0].metadata.as_deref(),
            Some(r#"{"bd_type":"parent-child"}"#)
        );
    }

    #[test]
    fn a_downgraded_parent_edge_the_store_holds_is_skipped() {
        // The second parent's downgraded RELATED edge is already in the store:
        // the downgrade is still counted, and the store hit is counted too, so
        // the edge is not planned twice.
        let mut state = StoreState::default();
        state.edges.insert((
            "RELATED".to_string(),
            "bd-p2".to_string(),
            "bd-c".to_string(),
        ));
        let out = plan_edges(
            &[
                candidate("bd-c", "bd-p1", "parent-child", T1),
                candidate("bd-c", "bd-p2", "parent-child", T2),
            ],
            &state,
            &id_set(&["bd-c", "bd-p1", "bd-p2"]),
            &id_set(&[]),
            &id_set(&[]),
        );
        assert_eq!(out.extra_parent, 1);
        assert_eq!(out.existing_skipped, 1);
        assert_eq!(out.created.parent_of, 1);
        assert_eq!(out.created.related, 0);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].type_, "PARENT_OF");
        assert_eq!(
            (out.edges[0].from.as_str(), out.edges[0].to.as_str()),
            ("bd-p1", "bd-c")
        );
    }

    #[test]
    fn a_cycle_against_the_store_is_downgraded() {
        let mut state = StoreState::default();
        state
            .precedence
            .push(("bd-c".to_string(), "bd-a".to_string()));
        let out = plan_edges(
            // bd-c depends on bd-a with blocks: BLOCKS bd-a -> bd-c.
            &[candidate("bd-c", "bd-a", "blocks", T1)],
            &state,
            &id_set(&["bd-a", "bd-c"]),
            &id_set(&[]),
            &id_set(&[]),
        );
        assert_eq!(
            out.cycle_downgraded,
            vec!["BLOCKS bd-a -> bd-c".to_string()]
        );
        assert_eq!(out.created.blocks, 0);
        assert_eq!(out.created.related, 1);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].type_, "RELATED");
        assert_eq!(
            (out.edges[0].from.as_str(), out.edges[0].to.as_str()),
            ("bd-a", "bd-c")
        );
        assert_eq!(
            out.edges[0].metadata.as_deref(),
            Some(r#"{"bd_type":"blocks"}"#)
        );
    }

    #[test]
    fn a_cycle_in_the_plan_is_downgraded() {
        let out = edge_outcome(
            &[
                candidate("bd-b", "bd-a", "blocks", T1),
                candidate("bd-c", "bd-b", "blocks", T2),
                candidate("bd-a", "bd-c", "blocks", T3),
            ],
            &["bd-a", "bd-b", "bd-c"],
        );
        assert_eq!(
            out.cycle_downgraded,
            vec!["BLOCKS bd-c -> bd-a".to_string()]
        );
        assert_eq!(out.created.blocks, 2);
        assert_eq!(out.created.related, 1);
        assert_eq!(out.edges.len(), 3);
        let related = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "RELATED")
            .expect("one RELATED edge");
        assert_eq!(
            (related.from.as_str(), related.to.as_str()),
            ("bd-c", "bd-a")
        );
        assert_eq!(related.metadata.as_deref(), Some(r#"{"bd_type":"blocks"}"#));
    }

    #[test]
    fn a_waits_for_cycle_is_found_in_precedence_order() {
        // BLOCKS bd-a -> bd-b holds the precedence pair (bd-a, bd-b); the
        // WAITS_FOR bd-a -> bd-b edge means bd-b precedes bd-a, which closes
        // the cycle in the blocking relation.
        let out = edge_outcome(
            &[
                candidate("bd-b", "bd-a", "blocks", T1),
                candidate("bd-a", "bd-b", "waits-for", T2),
            ],
            &["bd-a", "bd-b"],
        );
        assert_eq!(out.created.blocks, 1);
        assert_eq!(out.created.waits_for, 0);
        assert_eq!(out.created.related, 1);
        let related = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "RELATED")
            .expect("one RELATED edge");
        assert_eq!(
            (related.from.as_str(), related.to.as_str()),
            ("bd-a", "bd-b")
        );
        assert_eq!(
            related.metadata.as_deref(),
            Some(r#"{"bd_type":"waits-for"}"#)
        );
        assert_eq!(
            out.cycle_downgraded,
            vec!["WAITS_FOR bd-a -> bd-b".to_string()]
        );
    }

    #[test]
    fn a_repeated_precedence_pair_is_not_a_cycle() {
        // Both edges say bd-a precedes bd-b: the same precedence pair twice,
        // which closes no cycle, so both edges are created.
        let out = edge_outcome(
            &[
                candidate("bd-b", "bd-a", "blocks", T1),
                candidate("bd-b", "bd-a", "waits-for", T2),
            ],
            &["bd-a", "bd-b"],
        );
        assert_eq!(out.created.blocks, 1);
        assert_eq!(out.created.waits_for, 1);
        assert_eq!(out.created.related, 0);
        assert!(out.cycle_downgraded.is_empty());
        assert_eq!(out.edges.len(), 2);
    }

    #[test]
    fn an_unknown_dependency_type_is_counted() {
        let out = edge_outcome(
            &[candidate("bd-a", "bd-b", "teleports", T1)],
            &["bd-a", "bd-b"],
        );
        assert_eq!(out.unknown_dep_type.get("teleports"), Some(&1));
        assert_eq!(out.created.related, 1);
        assert_eq!(out.edges[0].type_, "RELATED");
        assert_eq!(
            (out.edges[0].from.as_str(), out.edges[0].to.as_str()),
            ("bd-a", "bd-b")
        );
        assert_eq!(
            out.edges[0].metadata.as_deref(),
            Some(r#"{"bd_type":"teleports"}"#)
        );
    }

    #[test]
    fn bd_metadata_merges_into_a_planned_edge() {
        let mut with_metadata = candidate("bd-a", "bd-b", "conditional-blocks", T1);
        with_metadata.metadata = Some(Value::String(r#"{"a":1}"#.to_string()));
        let plain = candidate("bd-b", "bd-c", "related", T1);
        let out = edge_outcome(&[with_metadata, plain], &["bd-a", "bd-b", "bd-c"]);
        let downgraded = out
            .edges
            .iter()
            .find(|edge| edge.from == "bd-a")
            .expect("the conditional-blocks edge");
        assert_eq!(downgraded.type_, "RELATED");
        assert_eq!(downgraded.created_by.as_deref(), Some("dev"));
        assert_eq!(
            downgraded.metadata.as_deref(),
            Some(r#"{"a":1,"bd_type":"conditional-blocks"}"#)
        );
        let related = out
            .edges
            .iter()
            .find(|edge| edge.from == "bd-b")
            .expect("the related edge");
        assert_eq!(related.type_, "RELATED");
        assert_eq!(related.metadata, None);
    }

    #[test]
    fn created_counts_by_type() {
        let out = edge_outcome(
            &[
                candidate("bd-b", "bd-a", "blocks", T1),
                candidate("bd-w", "bd-x", "waits-for", T1),
                candidate("bd-c", "bd-p", "parent-child", T1),
                candidate("bd-r1", "bd-r2", "related", T1),
                candidate("bd-d1", "bd-d2", "discovered-from", T1),
            ],
            &[
                "bd-a", "bd-b", "bd-w", "bd-x", "bd-c", "bd-p", "bd-r1", "bd-r2", "bd-d1", "bd-d2",
            ],
        );
        assert_eq!(out.edges.len(), 5);
        assert_eq!(out.created.blocks, 1);
        assert_eq!(out.created.waits_for, 1);
        assert_eq!(out.created.parent_of, 1);
        assert_eq!(out.created.related, 1);
        assert_eq!(out.created.discovered_from, 1);
    }

    // --- gates (contract section 6) ---------------------------------------

    /// A bd record built from typed fields; the `id` field also sets
    /// [`BdIssue::id`], as the export reader does.
    fn gate_issue(fields: &[(&str, serde_json::Value)]) -> BdIssue {
        let map: Map<String, Value> = fields
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect();
        let id = field_text(map.get("id")).unwrap_or_default();
        BdIssue { id, map }
    }

    /// A gate record with its bd id and typed fields.
    fn gate_record(id: &str, fields: &[(&str, serde_json::Value)]) -> BdIssue {
        let mut all: Vec<(&str, serde_json::Value)> =
            vec![("id", serde_json::Value::String(id.to_string()))];
        all.extend(fields.iter().cloned());
        gate_issue(&all)
    }

    /// One bd dependency candidate for the gate tests.
    fn dep(issue: &str, depends_on: &str, dep_type: &str, at: &str) -> DependencyCandidate {
        DependencyCandidate {
            issue_id: issue.to_string(),
            depends_on_id: depends_on.to_string(),
            dep_type: dep_type.to_string(),
            created_at: at.to_string(),
            created_by: Some("dev".to_string()),
            metadata: None,
        }
    }

    /// A `blocks` candidate from a gated issue onto its gate.
    fn blocks(issue: &str, gate: &str) -> DependencyCandidate {
        dep(issue, gate, "blocks", T1)
    }

    #[test]
    fn gate_reason_keeps_the_bd_condition() {
        let issue = gate_issue(&[
            ("id", json!("bd-x1f3")),
            ("title", json!("Review the PR")),
            ("description", json!("Check the diff")),
            ("await_type", json!("gh:pr")),
            ("await_id", json!("42")),
            ("timeout", json!("24h0m0s")),
        ]);
        assert_eq!(
            gate_reason(&issue),
            "Review the PR\n\nCheck the diff\n\nbd gate bd-x1f3: await_type=gh:pr await_id=42 timeout=24h0m0s"
        );
        let no_description = gate_issue(&[
            ("id", json!("bd-g")),
            ("title", json!("T")),
            ("await_type", json!("human")),
        ]);
        assert_eq!(
            gate_reason(&no_description),
            "T\n\nbd gate bd-g: await_type=human"
        );
        let waiters = gate_issue(&[
            ("id", json!("bd-g")),
            ("title", json!("T")),
            ("waiters", json!(["ada", "bob"])),
        ]);
        assert_eq!(gate_reason(&waiters), "T\n\nbd gate bd-g: waiters=ada,bob");
        let untitled = gate_issue(&[("id", json!("bd-g"))]);
        assert_eq!(gate_reason(&untitled), "(untitled)\n\nbd gate bd-g:");
    }

    #[test]
    fn gate_id_is_deterministic_and_shaped() {
        let id = gate_id("bd-g", "bd-x", 0);
        assert_eq!(
            id,
            format!(
                "gate-{}",
                crate::ids::domain_digest_suffix(&["convert-from-bd", "bd-g", "bd-x"], 0, 8)
            )
        );
        assert_eq!(id.len(), 13);
        assert_ne!(id, gate_id("bd-g", "bd-x", 1));
        assert_eq!(label_shape_reason("Gate", &id, "rbd"), None);
    }

    #[test]
    fn a_gate_converts_once_per_gated_issue() {
        // The design spec settles `gates.by_await_type` as the count of rbd
        // gates created in this run, so the two gates below count two; a
        // second dependency on the same gate does not make a third.
        let gate = gate_record(
            "bd-g",
            &[("title", s("Review")), ("await_type", s("human"))],
        );
        let outcome = plan_gates(
            &[gate],
            &[
                blocks("bd-1", "bd-g"),
                blocks("bd-2", "bd-g"),
                dep("bd-2", "bd-g", "waits-for", T2),
            ],
            &id_set(&["bd-1", "bd-2"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.created, 2);
        assert_eq!(outcome.gates.len(), 2);
        let ids: Vec<&str> = outcome.gates.iter().map(|gate| gate.id.as_str()).collect();
        assert!(ids.contains(&gate_id("bd-g", "bd-1", 0).as_str()));
        assert!(ids.contains(&gate_id("bd-g", "bd-2", 0).as_str()));
        assert!(outcome
            .gates
            .iter()
            .all(|gate| gate.issue == "bd-1" || gate.issue == "bd-2"));
        assert_eq!(
            outcome.by_await_type,
            BTreeMap::from([("human".to_string(), 2)])
        );
        assert!(outcome.orphans.is_empty());
        assert_eq!(outcome.existing_skipped, 0);
    }

    #[test]
    fn a_repeated_gate_record_is_skipped_once() {
        let gate = gate_record(
            "bd-g",
            &[("title", s("Review")), ("await_type", s("human"))],
        );
        let outcome = plan_gates(
            &[gate.clone(), gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.created, 1);
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(outcome.gates[0].id, gate_id("bd-g", "bd-1", 0));
        assert_eq!(outcome.existing_skipped, 1);
        assert!(outcome.orphans.is_empty());
    }

    #[test]
    fn a_passed_gate_carries_its_check_time() {
        let closed = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("status", s("closed")),
                ("created_at", s("2026-12-28T18:00:00Z")),
                ("updated_at", s("2026-12-28T18:10:00Z")),
                ("closed_at", s("2026-12-28T18:05:00Z")),
            ],
        );
        let outcome = plan_gates(
            &[closed],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(outcome.gates[0].state, "passed");
        assert_eq!(
            outcome.gates[0].checked_at.as_deref(),
            Some("2026-12-28T18:05:00.000Z")
        );

        // Closed without `closed_at`: the check time falls back to `updated_at`.
        let closed_no_time = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("status", s("closed")),
                ("created_at", s("2026-12-28T18:00:00Z")),
                ("updated_at", s("2026-12-28T18:10:00Z")),
            ],
        );
        let outcome = plan_gates(
            &[closed_no_time],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates[0].state, "passed");
        assert_eq!(
            outcome.gates[0].checked_at.as_deref(),
            Some("2026-12-28T18:10:00.000Z")
        );
        // Closed without `closed_at` and without a usable `updated_at`: the
        // check time falls back to the resolved `updated_at`, which itself
        // falls back to `created_at`.
        let closed_only_created = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("status", s("closed")),
                ("created_at", s("2026-12-28T18:00:00Z")),
            ],
        );
        let outcome = plan_gates(
            &[closed_only_created],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates[0].state, "passed");
        assert_eq!(
            outcome.gates[0].checked_at.as_deref(),
            Some("2026-12-28T18:00:00.000Z")
        );

        let closed_bad_updated = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("status", s("closed")),
                ("created_at", s("2026-12-28T18:00:00Z")),
                ("updated_at", s("not a timestamp")),
            ],
        );
        let outcome = plan_gates(
            &[closed_bad_updated],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates[0].state, "passed");
        assert_eq!(
            outcome.gates[0].checked_at.as_deref(),
            Some("2026-12-28T18:00:00.000Z")
        );
        let open = gate_record("bd-g", &[("title", s("T")), ("status", s("open"))]);
        let outcome = plan_gates(
            &[open],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates[0].state, "pending");
        assert_eq!(outcome.gates[0].checked_at, None);
    }

    #[test]
    fn an_orphan_gate_is_skipped_and_reported() {
        let gate = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("await_type", s("human")),
                ("labels", json!(["a", "b"])),
                ("comments", json!([{"id": "c1", "text": "hi"}])),
            ],
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-other")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert!(outcome.gates.is_empty());
        assert_eq!(outcome.created, 0);
        assert_eq!(outcome.orphans, vec!["bd-g".to_string()]);
        assert!(outcome.by_await_type.is_empty());
        // A gate record's labels and comments are dropped and counted whether
        // or not the gate converts.
        assert_eq!(outcome.dropped_labels, 2);
        assert_eq!(outcome.dropped_comments, 1);
    }

    #[test]
    fn a_gate_on_a_skipped_or_wisp_issue_is_orphan() {
        let gate = gate_record("bd-g", &[("title", s("T")), ("await_type", s("human"))]);
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-skip", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert!(outcome.gates.is_empty());
        assert_eq!(outcome.orphans, vec!["bd-g".to_string()]);
    }

    #[test]
    fn an_existing_gate_from_an_earlier_run_is_skipped() {
        let gate = gate_record(
            "bd-g",
            &[("title", s("Review")), ("await_type", s("human"))],
        );
        let mut state = StoreState::default();
        state.gate_ids.insert(
            gate_id("bd-g", "bd-1", 0),
            ExistingGate {
                issue: "bd-1".to_string(),
                reason: Some("Review\n\nbd gate bd-g: await_type=human".to_string()),
            },
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &state,
        );
        assert_eq!(outcome.existing_skipped, 1);
        assert_eq!(outcome.created, 0);
        assert!(outcome.gates.is_empty());
        assert!(outcome.by_await_type.is_empty());
    }

    #[test]
    fn a_colliding_gate_id_retries() {
        let gate = gate_record(
            "bd-g",
            &[("title", s("Review")), ("await_type", s("human"))],
        );
        let mut state = StoreState::default();
        state.gate_ids.insert(
            gate_id("bd-g", "bd-1", 0),
            ExistingGate {
                issue: "bd-other".to_string(),
                reason: Some("someone else's gate".to_string()),
            },
        );
        let outcome = plan_gates(
            std::slice::from_ref(&gate),
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &state,
        );
        assert_eq!(outcome.created, 1);
        assert_eq!(outcome.existing_skipped, 0);
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(outcome.gates[0].id, gate_id("bd-g", "bd-1", 1));

        // A different gate on the same issue (another reason) is a collision
        // too: the derived id belongs to that gate, not to this pair.
        let mut state = StoreState::default();
        state.gate_ids.insert(
            gate_id("bd-g", "bd-1", 0),
            ExistingGate {
                issue: "bd-1".to_string(),
                reason: Some("a hand-made gate".to_string()),
            },
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &state,
        );
        assert_eq!(outcome.created, 1);
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(outcome.gates[0].id, gate_id("bd-g", "bd-1", 1));
    }

    #[test]
    fn gate_labels_and_comments_are_dropped_and_counted() {
        let gate = gate_record(
            "bd-g",
            &[
                ("title", s("Review")),
                ("await_type", s("human")),
                ("labels", json!(["a", "b"])),
                ("comments", json!([{"id": "c1", "text": "hi"}])),
            ],
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.dropped_labels, 2);
        assert_eq!(outcome.dropped_comments, 1);
        assert_eq!(outcome.created, 1);
    }

    #[test]
    fn gates_by_await_type_uses_none_for_a_bare_gate() {
        let gate = gate_record("bd-g", &[("issue_type", s("gate")), ("title", s("T"))]);
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(
            outcome.by_await_type,
            BTreeMap::from([("none".to_string(), 1)])
        );
    }

    #[test]
    fn gate_timestamps_come_from_the_gate() {
        let gate = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("created_at", s("2026-12-28T18:00:00Z")),
                ("created_by", s("ada")),
            ],
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        let planned = &outcome.gates[0];
        assert_eq!(planned.created_at, "2026-12-28T18:00:00.000Z");
        assert_eq!(planned.updated_at, "2026-12-28T18:00:00.000Z");
        assert_eq!(planned.created_by.as_deref(), Some("ada"));

        let gate = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("created_at", s("2026-12-28T18:00:00Z")),
                ("updated_at", s("2026-12-28T18:30:00Z")),
            ],
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        let planned = &outcome.gates[0];
        assert_eq!(planned.created_at, "2026-12-28T18:00:00.000Z");
        assert_eq!(planned.updated_at, "2026-12-28T18:30:00.000Z");
        assert_eq!(planned.created_by, None);
    }

    #[test]
    fn the_reason_text_is_always_set() {
        let untitled = gate_record("bd-g1", &[]);
        let titled = gate_record("bd-g2", &[("title", s("Review"))]);
        let outcome = plan_gates(
            &[untitled, titled],
            &[blocks("bd-1", "bd-g1"), blocks("bd-2", "bd-g2")],
            &id_set(&["bd-1", "bd-2"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates.len(), 2);
        let reasons: BTreeMap<&str, &str> = outcome
            .gates
            .iter()
            .map(|gate| (gate.issue.as_str(), gate.reason.as_str()))
            .collect();
        assert_eq!(reasons["bd-1"], "(untitled)\n\nbd gate bd-g1:");
        assert_eq!(reasons["bd-2"], "Review\n\nbd gate bd-g2:");
    }

    // --- comments, wisps, memories and the plan -------------------------

    const RAW_T1: &str = "2026-12-28T18:00:00Z";

    /// An issue record with a fixed id; `created_at` defaults to [`RAW_T1`]
    /// when the fields do not set it.
    fn record(id: &str, fields: &[(&str, serde_json::Value)]) -> Record {
        let mut fields: Vec<(&str, serde_json::Value)> = fields.to_vec();
        if !fields.iter().any(|(key, _)| *key == "created_at") {
            fields.push(("created_at", s(RAW_T1)));
        }
        Record::Issue(with_id(id, &fields))
    }

    fn with_id(id: &str, fields: &[(&str, serde_json::Value)]) -> BdIssue {
        let mut issue = issue(fields);
        issue.id = id.to_string();
        issue
    }

    fn plan_of(records: &[Record], state: &StoreState, skip_invalid: bool) -> Plan {
        plan(records, state, "bd", skip_invalid)
    }

    fn memory(key: &str, value: &str) -> Record {
        Record::Memory {
            key: key.to_string(),
            value: value.to_string(),
        }
    }

    #[test]
    fn comment_id_is_deterministic_and_shaped() {
        let id = comment_id("bd-a", "c-1", 0);
        assert_eq!(
            id,
            format!(
                "cmt-{}",
                domain_digest_suffix(&["convert-from-bd", "bd-a", "c-1"], 0, 8)
            )
        );
        assert_eq!(id.len(), 12);
        assert_ne!(id, comment_id("bd-a", "c-1", 1));
        assert_eq!(label_shape_reason("Comment", &id, "rbd"), None);
    }

    #[test]
    fn a_comment_is_planned_with_its_derived_id() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                (
                    "comments",
                    json!([{
                        "id": "c-1",
                        "author": "ada",
                        "text": "hi",
                        "created_at": "2026-12-28T18:56:06Z"
                    }]),
                ),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.report.problems.is_empty());
        assert_eq!(
            outcome.comments,
            vec![PlannedComment {
                id: comment_id("bd-aaa", "c-1", 0),
                issue: "bd-aaa".to_string(),
                author: "ada".to_string(),
                created_at: "2026-12-28T18:56:06.000Z".to_string(),
                text: "hi".to_string(),
            }]
        );
        assert_eq!(outcome.report.created.comments, 1);
    }

    #[test]
    fn id_less_comments_get_distinct_ids() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                (
                    "comments",
                    json!([
                        {"author": "ada", "text": "first"},
                        {"author": "ada", "text": "second"}
                    ]),
                ),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.comments.len(), 2);
        assert_eq!(outcome.comments[0].id, comment_id("bd-aaa", "#idx-0", 0));
        assert_eq!(outcome.comments[1].id, comment_id("bd-aaa", "#idx-1", 0));
        assert_ne!(outcome.comments[0].id, outcome.comments[1].id);
        assert_eq!(outcome.report.created.comments, 2);
        assert_eq!(outcome.report.existing_skipped.comments, 0);
    }

    #[test]
    fn an_empty_comment_text_is_dropped() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                (
                    "comments",
                    json!([{
                        "id": "c-1",
                        "author": "ada",
                        "text": "  ",
                        "created_at": RAW_T1
                    }]),
                ),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.dropped.comments, 1);
        assert_eq!(outcome.report.created.comments, 0);
    }

    #[test]
    fn comments_on_a_wisp_gate_or_skipped_issue_are_dropped() {
        let comments = json!([{
            "id": "c-1",
            "author": "ada",
            "text": "hi",
            "created_at": RAW_T1
        }]);
        let records = [
            record(
                "bd-wisp-ddt",
                &[
                    ("title", s("W")),
                    ("ephemeral", json!(true)),
                    ("comments", comments.clone()),
                ],
            ),
            record(
                "bd-gate1",
                &[
                    ("title", s("G")),
                    ("issue_type", s("gate")),
                    ("await_type", s("human")),
                    ("comments", comments.clone()),
                ],
            ),
            record(
                "bd-msg01",
                &[
                    ("title", s("M")),
                    ("issue_type", s("message")),
                    ("comments", comments),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.created.comments, 0);
        assert_eq!(outcome.report.dropped.comments, 3);
    }

    #[test]
    fn an_existing_comment_id_is_skipped() {
        let mut state = StoreState::default();
        state.comment_ids.insert(comment_id("bd-aaa", "c-1", 0));
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                (
                    "comments",
                    json!([{
                        "id": "c-1",
                        "author": "ada",
                        "text": "hi",
                        "created_at": RAW_T1
                    }]),
                ),
            ],
        )];
        let outcome = plan_of(&records, &state, false);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.existing_skipped.comments, 1);
        assert_eq!(outcome.report.created.comments, 0);
    }

    #[test]
    fn a_comment_without_author_or_timestamp_borrows_defaults() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                ("created_at", s("2026-12-28T18:56:00Z")),
                ("comments", json!([{"id": "c-1", "text": "hi"}])),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.comments.len(), 1);
        assert_eq!(outcome.comments[0].author, "unknown");
        assert_eq!(outcome.comments[0].created_at, "2026-12-28T18:56:00.000Z");
    }

    #[test]
    fn comments_with_bad_entries_are_ignored() {
        let null_comments = [record(
            "bd-aaa",
            &[("title", s("T")), ("comments", serde_json::Value::Null)],
        )];
        let outcome = plan_of(&null_comments, &StoreState::default(), false);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.dropped.comments, 0);
        assert!(outcome.report.problems.is_empty());

        let bad_text = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                (
                    "comments",
                    json!([{
                        "id": "c-1",
                        "author": "ada",
                        "text": 5,
                        "created_at": RAW_T1
                    }]),
                ),
            ],
        )];
        let outcome = plan_of(&bad_text, &StoreState::default(), false);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.dropped.comments, 1);
    }

    #[test]
    fn comments_on_an_existing_issue_are_skipped_or_planned() {
        let mut state = StoreState::default();
        state.issue_ids.insert("bd-old".to_string());
        state.comment_ids.insert(comment_id("bd-old", "c-1", 0));
        let records = [record(
            "bd-old",
            &[
                ("title", s("Old")),
                (
                    "comments",
                    json!([
                        {"id": "c-1", "author": "ada", "text": "already there", "created_at": RAW_T1},
                        {"id": "c-2", "author": "ada", "text": "new", "created_at": RAW_T1}
                    ]),
                ),
            ],
        )];
        let outcome = plan_of(&records, &state, false);
        assert_eq!(outcome.report.existing_skipped.issues, 1);
        assert_eq!(outcome.report.existing_skipped.comments, 1);
        assert_eq!(outcome.report.created.comments, 1);
        assert_eq!(outcome.comments.len(), 1);
        assert_eq!(outcome.comments[0].id, comment_id("bd-old", "c-2", 0));
    }

    #[test]
    fn a_wisp_gets_a_minted_id_and_a_bd_id_label() {
        let records = [record(
            "bd-wisp-ddt",
            &[("title", s("eph")), ("ephemeral", json!(true))],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.notes.len(), 1);
        let note = &outcome.notes[0];
        let expected = wisp_id("bd", "bd-wisp-ddt", hash_length(0));
        assert_eq!(note.label, "Wisp");
        assert_eq!(note.id, expected);
        assert!(note.id.starts_with("bd-w-"));
        assert_eq!(label_shape_reason("Wisp", &note.id, "bd"), None);
        assert!(note.labels.contains(&"bd-id:bd-wisp-ddt".to_string()));
        assert_eq!(outcome.report.created.wisps, 1);
    }

    #[test]
    fn a_repeated_wisp_record_is_skipped_once() {
        let wisp = record(
            "bd-wisp-ddt",
            &[("title", s("eph")), ("ephemeral", json!(true))],
        );
        let outcome = plan_of(&[wisp.clone(), wisp], &StoreState::default(), false);
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.report.created.wisps, 1);
        assert_eq!(outcome.report.existing_skipped.wisps, 1);
        assert!(outcome.notes[0]
            .labels
            .contains(&"bd-id:bd-wisp-ddt".to_string()));
    }

    #[test]
    fn a_wisp_dependency_on_a_gate_counts_as_wisp_and_leaves_the_gate_orphan() {
        let records = [
            record("bd-g", &[("title", s("Gate")), ("await_type", s("human"))]),
            record(
                "bd-wisp-ddt",
                &[
                    ("title", s("Wisp")),
                    ("ephemeral", json!(true)),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-wisp-ddt",
                            "depends_on_id": "bd-g",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.dropped.edges.wisp, 1);
        assert_eq!(
            outcome.report.skipped.orphan_gates,
            vec!["bd-g".to_string()]
        );
        assert_eq!(outcome.report.created.gates, 0);
        assert_eq!(outcome.report.created.edges.blocks, 0);
        assert!(outcome.edges.is_empty());
        assert!(outcome.gates.is_empty());
    }

    #[test]
    fn a_rerun_finds_the_wisp_by_its_bd_id_label() {
        let mut state = StoreState::default();
        state
            .wisp_bd_ids
            .insert("bd-id:bd-wisp-ddt".to_string(), "bd-w-abcd".to_string());
        let records = [record(
            "bd-wisp-ddt",
            &[("title", s("eph")), ("ephemeral", json!(true))],
        )];
        let outcome = plan_of(&records, &state, false);
        assert!(outcome.notes.is_empty());
        assert_eq!(outcome.report.existing_skipped.wisps, 1);
        assert_eq!(outcome.report.created.wisps, 0);
    }

    #[test]
    fn a_wisp_collision_grows_the_hash() {
        let mut state = StoreState::default();
        let base = wisp_id("bd", "bd-wisp-ddt", hash_length(0));
        state.wisp_ids.insert(base.clone());
        let records = [record(
            "bd-wisp-ddt",
            &[("title", s("eph")), ("ephemeral", json!(true))],
        )];
        let outcome = plan_of(&records, &state, false);
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(
            outcome.notes[0].id,
            wisp_id("bd", "bd-wisp-ddt", hash_length(0) + 1)
        );
        assert_eq!(outcome.notes[0].id.len(), base.len() + 1);
        assert_eq!(label_shape_reason("Wisp", &outcome.notes[0].id, "bd"), None);
    }

    #[test]
    fn a_wisp_whose_hash_length_is_exhausted_is_a_problem_not_a_hang() {
        // Every candidate hash length the id shape allows is taken: the search
        // stops at the limit and the record becomes a `bad_id` problem instead
        // of looping on the same digest forever.
        let mut state = StoreState::default();
        for length in hash_length(0)..=max_wisp_hash_len("bd") {
            state.wisp_ids.insert(wisp_id("bd", "bd-wisp-ddt", length));
        }
        let records = [record(
            "bd-wisp-ddt",
            &[("title", s("eph")), ("ephemeral", json!(true))],
        )];
        let outcome = plan_of(&records, &state, false);
        assert!(outcome.notes.is_empty());
        assert_eq!(outcome.report.created.wisps, 0);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_id");
        assert_eq!(outcome.report.problems[0].id, "bd-wisp-ddt");
    }

    #[test]
    fn wisps_carry_no_edges_comments_or_gates() {
        let records = [
            record("bd-aaa", &[("title", s("Issue"))]),
            record(
                "bd-wisp-ddt",
                &[
                    ("title", s("Wisp")),
                    ("ephemeral", json!(true)),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-wisp-ddt",
                            "depends_on_id": "bd-aaa",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                    (
                        "comments",
                        json!([{
                            "id": "c-1",
                            "author": "ada",
                            "text": "hi",
                            "created_at": RAW_T1
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.edges.is_empty());
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.dropped.edges.wisp, 1);
        assert_eq!(outcome.report.dropped.comments, 1);
    }

    #[test]
    fn a_valid_memory_key_is_kept() {
        let records = [memory("release-plan", "Ship it")];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(
            outcome.memories,
            vec![PlannedMemory {
                key: "release-plan".to_string(),
                text: "Ship it".to_string(),
            }]
        );
        assert_eq!(outcome.report.created.memories, 1);
        assert!(outcome.report.notes.memory_key_changed.is_empty());
    }

    #[test]
    fn an_invalid_key_is_derived_and_reported() {
        let records = [memory("Release Plan", "Release plan")];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.memories.len(), 1);
        assert_eq!(outcome.memories[0].key, "release-plan");
        assert_eq!(
            outcome.report.notes.memory_key_changed,
            vec![MemoryKeyChange {
                old: "Release Plan".to_string(),
                new: "release-plan".to_string(),
            }]
        );
    }

    #[test]
    fn a_derived_key_collision_takes_the_next_suffix() {
        let mut state = StoreState::default();
        state
            .memory_texts
            .insert("release-plan".to_string(), "other text".to_string());
        let records = [memory("Release Plan", "Release plan")];
        let outcome = plan_of(&records, &state, false);
        assert_eq!(outcome.memories.len(), 1);
        assert_eq!(outcome.memories[0].key, "release-plan-2");
        assert_eq!(
            outcome.report.notes.memory_key_changed,
            vec![MemoryKeyChange {
                old: "Release Plan".to_string(),
                new: "release-plan-2".to_string(),
            }]
        );
    }

    #[test]
    fn an_existing_memory_with_the_same_text_is_skipped() {
        let mut state = StoreState::default();
        state
            .memory_texts
            .insert("release-plan".to_string(), "Ship it".to_string());
        let records = [memory("release-plan", "Ship it")];
        let outcome = plan_of(&records, &state, false);
        assert!(outcome.memories.is_empty());
        assert_eq!(outcome.report.existing_skipped.memories, 1);
        assert_eq!(outcome.report.created.memories, 0);
    }

    #[test]
    fn an_existing_memory_with_different_text_is_a_conflict() {
        let mut state = StoreState::default();
        state
            .memory_texts
            .insert("release-plan".to_string(), "old text".to_string());
        state
            .memory_texts
            .insert("alpha-plan".to_string(), "old text".to_string());
        let records = [
            memory("release-plan", "Ship it"),
            memory("alpha-plan", "Ship it"),
            memory("unrelated", "Fresh"),
        ];
        let outcome = plan_of(&records, &state, false);
        let conflicts = &outcome.report.conflicts;
        assert_eq!(conflicts.len(), 2);
        assert_eq!(conflicts[0].key, "alpha-plan");
        assert_eq!(conflicts[1].key, "release-plan");
        assert!(conflicts.iter().all(|conflict| !conflict.detail.is_empty()));
        assert_eq!(
            outcome.memories,
            vec![PlannedMemory {
                key: "unrelated".to_string(),
                text: "Fresh".to_string(),
            }]
        );
        assert_eq!(outcome.report.created.memories, 1);
    }

    #[test]
    fn a_memory_over_2048_bytes_is_a_bad_text_problem() {
        let value = "a".repeat(2049);
        let records = [memory("overflowing-memory", &value)];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.memories.is_empty());
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_text");
        assert_eq!(outcome.report.problems[0].id, "overflowing-memory");

        let exact = "a".repeat(2048);
        let records = [memory("exact-memory", &exact)];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.report.problems.is_empty());
        assert_eq!(outcome.report.created.memories, 1);
    }

    #[test]
    fn a_memory_that_derives_no_key_is_a_bad_id_problem() {
        let records = [memory("Release Plan", "!!!")];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.memories.is_empty());
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_id");
        assert_eq!(outcome.report.problems[0].id, "Release Plan");
    }

    #[test]
    fn bad_id_names_both_prefixes() {
        let records = [record("bd-aaaa", &[("title", s("Foreign"))])];
        let outcome = plan(&records, &StoreState::default(), "rbd", false);
        assert_eq!(outcome.report.problems.len(), 1);
        let problem = &outcome.report.problems[0];
        assert_eq!(problem.code, "bad_id");
        assert_eq!(problem.id, "bd-aaaa");
        assert!(problem.detail.contains("bd"), "{}", problem.detail);
        assert!(problem.detail.contains("rbd"), "{}", problem.detail);
        assert!(
            problem.detail.contains("rbd init --prefix"),
            "{}",
            problem.detail
        );
        assert!(outcome.notes.is_empty());

        // A 2-character hash is a bad_id problem; a 3-character one passes.
        let short = [record("bd-ab", &[("title", s("Short"))])];
        let outcome = plan_of(&short, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_id");
        let ok = [record("bd-abc", &[("title", s("Bd lci"))])];
        let outcome = plan_of(&ok, &StoreState::default(), false);
        assert!(outcome.report.problems.is_empty());
        assert_eq!(outcome.notes.len(), 1);
    }

    #[test]
    fn a_duplicate_id_keeps_the_first_occurrence() {
        let records = [
            record("bd-aaa", &[("title", s("First"))]),
            record("bd-aaa", &[("title", s("Second"))]),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "duplicate_id");
        assert_eq!(outcome.report.problems[0].id, "bd-aaa");
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.notes[0].title, "First");
        assert_eq!(outcome.report.created.issues, 1);
    }

    #[test]
    fn bad_priority_outside_zero_to_four() {
        let records = [
            record("bd-aaa", &[("title", s("High")), ("priority", json!(5))]),
            record("bd-bbb", &[("title", s("Low")), ("priority", json!(-1))]),
            record("bd-ccc", &[("title", s("Text")), ("priority", s("high"))]),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.notes.is_empty());
        let listed: Vec<(&str, &str)> = outcome
            .report
            .problems
            .iter()
            .map(|problem| (problem.code, problem.id.as_str()))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("bad_priority", "bd-aaa"),
                ("bad_priority", "bd-bbb"),
                ("bad_priority", "bd-ccc"),
            ]
        );
    }

    #[test]
    fn a_gate_priority_is_not_checked() {
        // A gate's priority is never written to the Gate note, so an invalid
        // one is not a preflight problem.
        let records = [
            record(
                "bd-gate1",
                &[
                    ("title", s("Gate")),
                    ("issue_type", s("gate")),
                    ("priority", json!(9)),
                ],
            ),
            record(
                "bd-gat1",
                &[
                    ("title", s("Gated")),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-gat1",
                            "depends_on_id": "bd-gate1",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(
            outcome.report.problems.is_empty(),
            "{:?}",
            outcome.report.problems
        );
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(outcome.notes.len(), 1);
    }

    #[test]
    fn bad_timestamp_on_a_missing_or_unparsable_created_at() {
        let missing = [Record::Issue(with_id("bd-aaa", &[("title", s("T"))]))];
        let outcome = plan_of(&missing, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");
        assert_eq!(outcome.report.problems[0].id, "bd-aaa");
        assert!(outcome.notes.is_empty());

        let garbage = [record(
            "bd-bbb",
            &[("title", s("T")), ("created_at", s("yesterday"))],
        )];
        let outcome = plan_of(&garbage, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");

        let zero_time = [record(
            "bd-ccc",
            &[("title", s("T")), ("created_at", s("0001-01-01T00:00:00Z"))],
        )];
        let outcome = plan_of(&zero_time, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");

        let wisp = [record(
            "bd-wisp-ddt",
            &[
                ("title", s("W")),
                ("ephemeral", json!(true)),
                ("created_at", s("nope")),
            ],
        )];
        let outcome = plan_of(&wisp, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");

        let gate = [record(
            "bd-gate1",
            &[
                ("title", s("G")),
                ("issue_type", s("gate")),
                ("created_at", s("nope")),
            ],
        )];
        let outcome = plan_of(&gate, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");
    }

    #[test]
    fn without_skip_invalid_problems_block() {
        let records = [
            record("bd-aaa", &[("title", s("Good"))]),
            record("bd-bbb", &[("title", s("Bad")), ("priority", json!(9))]),
        ];
        let state = StoreState::default();

        let blocked_plan = plan_of(&records, &state, false);
        assert_eq!(blocked_plan.report.problems.len(), 1);
        assert!(blocked_plan.blocked);
        assert_eq!(blocked_plan.notes.len(), 1);
        assert_eq!(blocked_plan.notes[0].id, "bd-aaa");
        assert!(blocked_plan.notes.iter().all(|note| note.id != "bd-bbb"));

        let skipped_plan = plan_of(&records, &state, true);
        assert_eq!(skipped_plan.report.problems.len(), 1);
        assert!(!skipped_plan.blocked);
        assert_eq!(skipped_plan.notes.len(), 1);
        assert_eq!(skipped_plan.notes[0].id, "bd-aaa");

        // No problems: neither mode is blocked.
        let clean = [record("bd-aaa", &[("title", s("Good"))])];
        assert!(!plan_of(&clean, &state, false).blocked);
        assert!(!plan_of(&clean, &state, true).blocked);
    }

    #[test]
    fn skip_invalid_drops_the_problem_records_and_their_dependents() {
        let records = [
            record(
                "bd-bad",
                &[
                    ("title", s("Bad")),
                    ("priority", json!(9)),
                    (
                        "comments",
                        json!([{
                            "id": "c-1",
                            "author": "ada",
                            "text": "hi",
                            "created_at": RAW_T1
                        }]),
                    ),
                ],
            ),
            record(
                "bd-okay",
                &[
                    ("title", s("Good")),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-okay",
                            "depends_on_id": "bd-bad",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), true);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_priority");
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.notes[0].id, "bd-okay");
        assert!(outcome.edges.is_empty());
        assert_eq!(outcome.report.dropped.edges.dangling, 1);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.dropped.comments, 1);
    }

    #[test]
    fn problems_are_sorted_by_code_then_id() {
        let records = [
            record("bd-ccc", &[("title", s("C")), ("priority", json!(9))]),
            record("bd-aaa", &[("title", s("A")), ("priority", json!(9))]),
            record("bd-bbb", &[("title", s("B")), ("created_at", s("nope"))]),
            record("bd-x", &[("title", s("X"))]),
            record("bd-eee", &[("title", s("E"))]),
            record("bd-eee", &[("title", s("E again"))]),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        let listed: Vec<(&str, &str)> = outcome
            .report
            .problems
            .iter()
            .map(|problem| (problem.code, problem.id.as_str()))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("bad_id", "bd-x"),
                ("bad_priority", "bd-aaa"),
                ("bad_priority", "bd-ccc"),
                ("bad_timestamp", "bd-bbb"),
                ("duplicate_id", "bd-eee"),
            ]
        );
    }

    #[test]
    fn empty_title_is_counted() {
        let records = [
            record("bd-aaa", &[("title", s(""))]),
            record("bd-bbb", &[("title", s("   "))]),
            record(
                "bd-wisp-ddt",
                &[("title", s("  ")), ("ephemeral", json!(true))],
            ),
            record("bd-gate1", &[("title", s(" ")), ("issue_type", s("gate"))]),
            record(
                "bd-gat1",
                &[
                    ("title", s("Gated")),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-gat1",
                            "depends_on_id": "bd-gate1",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
            record("bd-ccc", &[("title", s("Titled"))]),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.notes.empty_title, 4);
        let note = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-aaa")
            .expect("bd-aaa planned");
        assert_eq!(note.title, "(untitled)");
        let gate = outcome.gates.first().expect("a gate is planned");
        assert_eq!(gate.reason, "(untitled)\n\nbd gate bd-gate1:");
    }

    #[test]
    fn dropped_fields_are_counted_by_name() {
        let records = [
            record(
                "bd-aaa",
                &[
                    ("title", s("T")),
                    ("owner", s("ada")),
                    ("started_at", s(RAW_T1)),
                    ("spec_id", s("spec-1")),
                    ("metadata", json!({"key": 1})),
                    ("compaction_level", json!(2)),
                ],
            ),
            record(
                "bd-wisp-ddt",
                &[
                    ("title", s("W")),
                    ("ephemeral", json!(true)),
                    ("owner", s("ada")),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(
            outcome.report.dropped.fields,
            BTreeMap::from([
                ("compaction_level".to_string(), 1),
                ("metadata".to_string(), 1),
                ("owner".to_string(), 2),
                ("spec_id".to_string(), 1),
                ("started_at".to_string(), 1),
            ])
        );
    }

    #[test]
    fn source_prefixes_come_from_issue_records_only() {
        let records = [
            record("bd-aaa", &[("title", s("Issue"))]),
            record(
                "zz-wisp-1",
                &[("title", s("Wisp")), ("ephemeral", json!(true))],
            ),
            record(
                "qq-gate-1",
                &[("title", s("Gate")), ("issue_type", s("gate"))],
            ),
            record(
                "mm-msg-01",
                &[("title", s("Message")), ("issue_type", s("message"))],
            ),
            memory("note-key", "Some text"),
            Record::Unknown("widget".to_string()),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.source.prefixes, vec!["bd".to_string()]);
        assert_eq!(outcome.report.source.records, 6);
        assert_eq!(outcome.report.source.kind, "");
    }

    #[test]
    fn an_existing_issue_is_skipped_but_stays_an_edge_endpoint() {
        let mut state = StoreState::default();
        state.issue_ids.insert("bd-old".to_string());
        let records = [
            record("bd-old", &[("title", s("Old"))]),
            record(
                "bd-new",
                &[
                    ("title", s("New")),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-new",
                            "depends_on_id": "bd-old",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &state, false);
        assert_eq!(outcome.report.existing_skipped.issues, 1);
        assert_eq!(outcome.report.created.issues, 1);
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.notes[0].id, "bd-new");
        assert_eq!(outcome.edges.len(), 1);
        assert_eq!(outcome.edges[0].type_, "BLOCKS");
        assert_eq!(outcome.edges[0].from, "bd-old");
        assert_eq!(outcome.edges[0].to, "bd-new");
        assert_eq!(outcome.report.created.edges.blocks, 1);
    }

    #[test]
    fn the_report_serialises_with_the_contract_field_order() {
        let json = serde_json::to_string(&ConversionReport::default()).expect("serialise");
        assert_eq!(
            json,
            concat!(
                r#"{"mode":"","source":{"kind":"","records":0,"prefixes":[]},"#,
                r#""created":{"issues":0,"wisps":0,"gates":0,"comments":0,"memories":0,"#,
                r#""edges":{"BLOCKS":0,"WAITS_FOR":0,"PARENT_OF":0,"RELATED":0,"DISCOVERED_FROM":0}},"#,
                r#""existing_skipped":{"issues":0,"wisps":0,"gates":0,"comments":0,"memories":0,"edges":0},"#,
                r#""skipped":{"infra":{"total":0,"by_type":{}},"orphan_gates":[],"unknown_type":0},"#,
                r#""gates":{"by_await_type":{}},"#,
                r#""dropped":{"edges":{"dangling":0,"wisp":0,"identity":0,"self":0,"duplicate":0},"#,
                r#""fields":{},"labels":0,"comments":0},"#,
                r#""notes":{"blocked_to_open":0,"in_progress_unclaimed":0,"extra_parent":0,"#,
                r#""cycle_downgraded":[],"unknown_status":{},"unknown_dep_type":{},"#,
                r#""memory_key_changed":[],"empty_title":0},"#,
                r#""templates":0,"problems":[],"conflicts":[]}"#
            )
        );

        let report = ConversionReport {
            problems: vec![Problem {
                code: "bad_id",
                id: "bd-x".to_string(),
                detail: "why".to_string(),
            }],
            conflicts: vec![MemoryConflict {
                key: "k".to_string(),
                detail: "d".to_string(),
            }],
            notes: NotesReport {
                memory_key_changed: vec![MemoryKeyChange {
                    old: "o".to_string(),
                    new: "n".to_string(),
                }],
                ..NotesReport::default()
            },
            ..ConversionReport::default()
        };
        let json = serde_json::to_string(&report).expect("serialise");
        assert!(json.contains(r#""problems":[{"code":"bad_id","id":"bd-x","detail":"why"}]"#));
        assert!(json.contains(r#""conflicts":[{"key":"k","detail":"d"}]"#));
        assert!(json.contains(r#""memory_key_changed":[{"old":"o","new":"n"}]"#));
    }

    #[test]
    fn planning_the_fixture_produces_the_expected_counts() {
        let records = parse_export(FIXTURE).expect("fixture parses");
        let outcome = plan(&records, &StoreState::default(), "bd", false);

        assert_eq!(outcome.report.source.records, 46);
        assert_eq!(outcome.report.source.prefixes, vec!["bd".to_string()]);
        assert!(outcome.report.problems.is_empty());
        assert!(outcome.report.conflicts.is_empty());
        assert_eq!(outcome.notes.len(), 32);
        assert_eq!(outcome.comments.len(), 1);
        assert_eq!(outcome.memories.len(), 2);
        assert_eq!(outcome.gates.len(), 7);
        assert_eq!(outcome.edges.len(), 22);

        assert_eq!(outcome.report.created.issues, 31);
        assert_eq!(outcome.report.created.wisps, 1);
        assert_eq!(outcome.report.created.gates, 7);
        assert_eq!(outcome.report.created.comments, 1);
        assert_eq!(outcome.report.created.memories, 2);
        assert_eq!(
            outcome.report.created.edges,
            EdgeCounts {
                blocks: 2,
                waits_for: 0,
                parent_of: 4,
                related: 15,
                discovered_from: 1,
            }
        );
        assert_eq!(
            outcome.report.existing_skipped,
            ExistingSkippedReport::default()
        );

        assert_eq!(outcome.report.skipped.infra.total, 4);
        assert_eq!(
            outcome.report.skipped.infra.by_type,
            BTreeMap::from([
                ("agent".to_string(), 1),
                ("event".to_string(), 1),
                ("message".to_string(), 1),
                ("molecule".to_string(), 1),
            ])
        );
        assert_eq!(
            outcome.report.skipped.orphan_gates,
            vec!["bd-gateur".to_string()]
        );
        assert_eq!(outcome.report.skipped.unknown_type, 1);

        assert_eq!(
            outcome.report.gates.by_await_type,
            BTreeMap::from([
                ("gh:pr".to_string(), 2),
                ("gh:run".to_string(), 1),
                ("human".to_string(), 2),
                ("mail".to_string(), 1),
                ("timer".to_string(), 1),
            ])
        );

        assert_eq!(outcome.report.dropped.edges.dangling, 1);
        assert_eq!(outcome.report.dropped.edges.wisp, 0);
        assert_eq!(outcome.report.dropped.edges.identity, 4);
        assert_eq!(outcome.report.dropped.edges.self_edge, 0);
        assert_eq!(outcome.report.dropped.edges.duplicate, 0);
        assert_eq!(
            outcome.report.dropped.fields,
            BTreeMap::from([("started_at".to_string(), 1)])
        );
        assert_eq!(outcome.report.dropped.labels, 1);
        assert_eq!(outcome.report.dropped.comments, 1);

        assert_eq!(outcome.report.notes.blocked_to_open, 1);
        assert_eq!(outcome.report.notes.in_progress_unclaimed, 1);
        assert_eq!(outcome.report.notes.extra_parent, 2);
        assert_eq!(
            outcome.report.notes.cycle_downgraded,
            vec!["BLOCKS bd-cyc1 -> bd-cyc3".to_string()]
        );
        assert_eq!(
            outcome.report.notes.unknown_status,
            BTreeMap::from([("mystery".to_string(), 1)])
        );
        assert_eq!(
            outcome.report.notes.unknown_dep_type,
            BTreeMap::from([("teleports".to_string(), 1)])
        );
        assert_eq!(
            outcome.report.notes.memory_key_changed,
            vec![MemoryKeyChange {
                old: "a-very-long-memory-key-about-the-conversion-from-bd-that-needs-a-shorter-derivation".to_string(),
                new: "a-fact-with-a-key-longer-than-sixty".to_string(),
            }]
        );
        assert_eq!(outcome.report.notes.empty_title, 1);
        assert_eq!(outcome.report.templates, 1);

        let template = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-tmpl")
            .expect("template note");
        assert_eq!(template.status, "deferred");
        assert!(template.labels.contains(&"template".to_string()));
        let cycle_edge = outcome
            .edges
            .iter()
            .find(|edge| edge.type_ == "RELATED" && edge.from == "bd-cyc1" && edge.to == "bd-cyc3")
            .expect("downgraded cycle edge");
        assert!(
            cycle_edge
                .metadata
                .as_deref()
                .is_some_and(|metadata| metadata.contains(r#""bd_type":"blocks""#)),
            "{:?}",
            cycle_edge.metadata
        );
    }

    #[test]
    fn a_planned_issue_maps_status_claim_labels_and_timestamps() {
        let records = [record(
            "bd-bbbb",
            &[
                ("title", s("In progress")),
                ("status", s("in_progress")),
                ("issue_type", s("decision")),
                ("priority", json!(1)),
                ("assignee", s("dev")),
                ("started_at", s("2026-12-28T18:56:05Z")),
                ("created_at", s("2026-12-28T18:56:00Z")),
                ("updated_at", s("2026-12-28T18:56:05Z")),
                ("created_by", s("ada")),
                ("labels", json!(["beta", "alpha", ""])),
                ("pinned", json!(true)),
                ("external_ref", s("https://example.com/x")),
                ("description", s("body description")),
                ("design", s("design body")),
                ("acceptance_criteria", s("acceptance body")),
                ("notes", s("notes body")),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.notes.len(), 1);
        let note = &outcome.notes[0];
        assert_eq!(note.label, "Issue");
        assert_eq!(note.status, "in_progress");
        assert_eq!(note.type_, "task");
        assert_eq!(note.priority, 1);
        assert_eq!(note.assignee.as_deref(), Some("dev"));
        assert_eq!(note.claimed_by.as_deref(), Some("dev"));
        assert_eq!(note.claimed_at.as_deref(), Some("2026-12-28T18:56:05.000Z"));
        assert_eq!(note.created_at, "2026-12-28T18:56:00.000Z");
        assert_eq!(note.updated_at, "2026-12-28T18:56:05.000Z");
        assert_eq!(note.created_by.as_deref(), Some("ada"));
        assert_eq!(note.closed_at, None);
        assert_eq!(note.close_reason, None);
        assert_eq!(note.external_ref.as_deref(), Some("https://example.com/x"));
        assert_eq!(note.description.as_deref(), Some("body description"));
        assert_eq!(note.design.as_deref(), Some("design body"));
        assert_eq!(note.acceptance.as_deref(), Some("acceptance body"));
        assert_eq!(note.notes.as_deref(), Some("notes body"));
        assert_eq!(
            note.labels,
            vec![
                "alpha".to_string(),
                "bd-type:decision".to_string(),
                "beta".to_string(),
                "pinned".to_string(),
            ]
        );
        assert_eq!(outcome.report.dropped.labels, 1);
    }

    #[test]
    fn a_closed_issue_without_closed_at_uses_updated_at() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("Closed")),
                ("status", s("closed")),
                ("created_at", s("2026-12-28T18:56:10Z")),
                ("updated_at", s("2026-12-28T18:56:21Z")),
                ("close_reason", s("done")),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        let note = &outcome.notes[0];
        assert_eq!(note.status, "closed");
        assert_eq!(note.closed_at.as_deref(), Some("2026-12-28T18:56:21.000Z"));
        assert_eq!(note.close_reason.as_deref(), Some("done"));
        assert_eq!(note.claimed_by, None);
    }

    #[test]
    fn non_closed_issues_drop_stale_closed_fields() {
        let records = [
            record(
                "bd-aaa",
                &[
                    ("title", s("Open")),
                    ("status", s("open")),
                    ("created_at", s("2026-12-28T18:56:10Z")),
                    ("updated_at", s("2026-12-28T18:56:21Z")),
                    ("closed_at", s("2026-12-28T18:00:00Z")),
                    ("close_reason", s("done")),
                ],
            ),
            record(
                "bd-bbb",
                &[
                    ("title", s("Template")),
                    ("status", s("open")),
                    ("is_template", json!(true)),
                    ("created_at", s("2026-12-28T18:56:10Z")),
                    ("updated_at", s("2026-12-28T18:56:21Z")),
                    ("closed_at", s("2026-12-28T18:00:00Z")),
                    ("close_reason", s("done")),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        let open = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-aaa")
            .expect("the open note is planned");
        assert_eq!(open.status, "open");
        assert_eq!(open.closed_at, None);
        assert_eq!(open.close_reason, None);
        let template = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-bbb")
            .expect("the template note is planned");
        assert_eq!(template.status, "deferred");
        assert_eq!(template.closed_at, None);
        assert_eq!(template.close_reason, None);
    }

    #[test]
    fn a_hooked_issue_without_started_at_claims_at_updated_at() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("Hooked")),
                ("status", s("hooked")),
                ("assignee", s("dev")),
                ("created_at", s("2026-12-28T18:56:03Z")),
                ("updated_at", s("2026-12-28T18:56:04Z")),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        let note = &outcome.notes[0];
        assert_eq!(note.status, "in_progress");
        assert_eq!(note.claimed_by.as_deref(), Some("dev"));
        assert_eq!(note.claimed_at.as_deref(), Some("2026-12-28T18:56:04.000Z"));
    }

    #[test]
    fn a_template_becomes_deferred_with_the_template_label() {
        let records = [
            record(
                "bd-aaa",
                &[("title", s("Tmpl")), ("is_template", json!(true))],
            ),
            record(
                "bd-bbb",
                &[
                    ("title", s("Closed tmpl")),
                    ("is_template", json!(true)),
                    ("status", s("closed")),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.templates, 2);
        let open = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-aaa")
            .expect("open template");
        assert_eq!(open.status, "deferred");
        assert!(open.labels.contains(&"template".to_string()));
        let closed = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-bbb")
            .expect("closed template");
        assert_eq!(closed.status, "closed");
        assert!(closed.labels.contains(&"template".to_string()));
    }

    #[test]
    fn status_notes_and_pinned_labels_are_recorded() {
        let records = [
            record(
                "bd-aaa",
                &[("title", s("Blocked")), ("status", s("blocked"))],
            ),
            record(
                "bd-bbb",
                &[("title", s("Unclaimed")), ("status", s("in_progress"))],
            ),
            record(
                "bd-ccc",
                &[("title", s("Mystery")), ("status", s("mystery"))],
            ),
            record(
                "bd-ddd",
                &[
                    ("title", s("Pinned")),
                    ("status", s("open")),
                    ("pinned", json!(true)),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.notes.blocked_to_open, 1);
        assert_eq!(outcome.report.notes.in_progress_unclaimed, 1);
        assert_eq!(
            outcome.report.notes.unknown_status,
            BTreeMap::from([("mystery".to_string(), 1)])
        );
        let status = |id: &str| {
            outcome
                .notes
                .iter()
                .find(|note| note.id == id)
                .unwrap()
                .status
                .clone()
        };
        assert_eq!(status("bd-aaa"), "open");
        assert_eq!(status("bd-bbb"), "open");
        assert_eq!(status("bd-ccc"), "open");
        let pinned = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-ddd")
            .unwrap();
        assert!(pinned.labels.contains(&"pinned".to_string()));
    }

    #[test]
    fn the_atomicity_seam_rolls_the_whole_conversion_back() {
        let root = std::env::temp_dir().join(format!("rbd-convert-seam-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("create the temp store");
        std::fs::write(
            data.join(crate::init::ONTOLOGY_FILE),
            crate::init::DATA_ONTOLOGY,
        )
        .expect("write the ontology");
        let request = ConvertRequest {
            data: data.clone(),
            prefix: "bd".to_string(),
            input: ConvertInput::File(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tests/fixtures/convert-from-bd/bd-export.jsonl"),
            ),
            dry_run: false,
            skip_invalid: false,
            actor: "tester".to_string(),
        };

        fail_after_issues(Some("boom"));
        let err = convert_from_bd(&request).expect_err("the seam fails the conversion");
        fail_after_issues(None);
        assert_eq!(err.exit_code(), 1, "{err:?}");
        assert_eq!(err.message(), "boom");

        // No converted note was written...
        for label in ["Issue", "Wisp", "Gate", "Comment", "Memory"] {
            assert!(
                !data.join(label).exists(),
                "no {label} note after the rollback"
            );
        }
        // ...and no converted node exists.
        let counts = crate::store::with_store_read(&data, |conn| {
            let mut counts = Vec::new();
            for label in ["Issue", "Wisp", "Gate", "Comment", "Memory"] {
                let rows = conn
                    .query(&format!("MATCH (n:{label}) RETURN count(n)"))
                    .map_err(|err| Error::Unexpected(err.to_string()))?;
                counts.push(match rows.rows.first().and_then(|row| row.first()) {
                    Some(relate::Value::Int(count)) => *count,
                    _ => 0,
                });
            }
            Ok(counts)
        })
        .expect("query the rolled-back store");
        assert_eq!(counts, vec![0, 0, 0, 0, 0]);
        let _ = std::fs::remove_dir_all(&root);
    }

    // --- input sources and the bd subprocess ------------------------------

    #[test]
    fn bd_program_is_the_platform_name() {
        #[cfg(windows)]
        assert_eq!(bd_program(), "bd.exe");
        #[cfg(not(windows))]
        assert_eq!(bd_program(), "bd");
    }

    #[cfg(unix)]
    #[test]
    fn run_bd_export_with_a_fake_script() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("rbd-convert-fake-bd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create the temp dir");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/convert-from-bd/bd-export.jsonl");
        let fixture_text = std::fs::read_to_string(&fixture).expect("read the fixture");

        let ok = root.join("bd-ok.sh");
        // Single-quote the path for `sh`, escaping any `'` the temp path holds
        // (the shell's `'\''` idiom).
        let quoted_fixture = fixture.display().to_string().replace('\'', r"'\''");
        std::fs::write(&ok, format!("#!/bin/sh\ncat '{quoted_fixture}'\nexit 0\n"))
            .expect("write the ok script");
        std::fs::set_permissions(&ok, std::fs::Permissions::from_mode(0o755))
            .expect("make the ok script executable");
        let text =
            run_bd_export_with(&root, ok.to_str().expect("script path")).expect("run the fake bd");
        assert_eq!(text, fixture_text);
        assert!(!parse_export(&text).expect("parse the fixture").is_empty());

        let fail = root.join("bd-fail.sh");
        std::fs::write(&fail, "#!/bin/sh\necho boom >&2\nexit 3\n").expect("write the fail script");
        std::fs::set_permissions(&fail, std::fs::Permissions::from_mode(0o755))
            .expect("make the fail script executable");
        let err = run_bd_export_with(&root, fail.to_str().expect("script path"))
            .expect_err("the failing script is an error");
        assert_eq!(err.exit_code(), 1, "{err:?}");
        let stderr = err
            .details()
            .and_then(|details| details.get("stderr"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        assert!(stderr.contains("boom"), "{err:?}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_program_is_a_usage_error() {
        let dir = std::env::temp_dir();
        let program = if cfg!(windows) {
            "rbd-no-such-bd-program"
        } else {
            "/nonexistent/bd"
        };
        let err = run_bd_export_with(&dir, program).expect_err("a missing program");
        assert_eq!(err.exit_code(), 2, "{err:?}");
        assert_eq!(
            err.message(),
            "bd not found on PATH; pass --from <export.jsonl>"
        );
    }

    #[test]
    fn a_missing_bd_dir_is_exit_3() {
        let dir =
            std::env::temp_dir().join(format!("rbd-convert-missing-bd-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let err = read_input(&ConvertInput::Bd { dir: dir.clone() }).expect_err("missing bd dir");
        assert_eq!(err.exit_code(), 3, "{err:?}");
        assert!(
            err.message().contains(&dir.display().to_string()),
            "{}",
            err.message()
        );
    }

    #[test]
    fn the_export_is_read_as_utf8_with_a_bom_and_crlf() {
        let records = parse_export("\u{feff}{\"id\":\"bd-a\"}\r\n").expect("parse the BOM export");
        assert_eq!(records.len(), 1);
        assert!(matches!(&records[0], Record::Issue(issue) if issue.id == "bd-a"));
    }

    #[test]
    fn stdin_bytes_are_read_with_a_bom_and_crlf() {
        let bytes: &[u8] = b"\xef\xbb\xbf{\"id\":\"bd-a\"}\r\n";
        let text = read_export_stream(bytes).expect("decode stdin");
        assert_eq!(text, "{\"id\":\"bd-a\"}\r\n");
        let records = parse_export(&text).expect("parse the decoded stdin");
        assert_eq!(records.len(), 1);
        assert!(matches!(&records[0], Record::Issue(issue) if issue.id == "bd-a"));
    }

    #[test]
    fn a_missing_file_is_exit_3_and_an_unreadable_one_is_exit_1() {
        let missing =
            std::env::temp_dir().join(format!("rbd-convert-missing-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        let err = read_input(&ConvertInput::File(missing.clone())).expect_err("missing file");
        assert_eq!(err.exit_code(), 3, "{err:?}");

        let dir = std::env::temp_dir();
        let err = read_input(&ConvertInput::File(dir.clone())).expect_err("a directory is no file");
        assert_eq!(err.exit_code(), 1, "{err:?}");
        let details = err.details().expect("details");
        assert_eq!(details["path"], json!(dir.display().to_string()));
        assert!(
            details["os_error"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "{err:?}"
        );
    }

    #[test]
    fn an_empty_export_is_a_usage_error() {
        let root = std::env::temp_dir().join(format!("rbd-convert-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create the temp dir");
        let empty = root.join("empty.jsonl");
        std::fs::write(&empty, "").expect("write the empty export");
        let request = ConvertRequest {
            data: root.join("data"),
            prefix: "bd".to_string(),
            input: ConvertInput::File(empty),
            dry_run: false,
            skip_invalid: false,
            actor: "tester".to_string(),
        };
        let err = convert_from_bd(&request).expect_err("an empty export");
        assert_eq!(err.exit_code(), 2, "{err:?}");
        assert!(err.message().contains("empty"), "{}", err.message());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_json_is_exit_6_with_the_line() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/convert-from-bd/invalid-json.jsonl");
        let request = ConvertRequest {
            data: std::env::temp_dir().join(format!("rbd-convert-invalid-{}", std::process::id())),
            prefix: "bd".to_string(),
            input: ConvertInput::File(fixture),
            dry_run: false,
            skip_invalid: false,
            actor: "tester".to_string(),
        };
        let err = convert_from_bd(&request).expect_err("invalid json");
        assert_eq!(err.exit_code(), 6, "{err:?}");
        assert!(err.message().contains("line 2"), "{}", err.message());
    }
}
