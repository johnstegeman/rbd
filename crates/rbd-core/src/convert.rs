//! Conversion of a bd store into rbd (`rbd convert-from-bd`; contract
//! `docs/design/convert-from-bd.md` sections 2 to 8).
//!
//! This is the pure mapping layer: no store and no process. It reads a bd
//! export (JSONL), classifies each issue line and maps bd's status, type,
//! priority, timestamp, label, title, dropped-field, dependency and gate
//! tables onto rbd's, applies the six edge rules to the dependency candidates
//! and derives the gates the converted issues hold.
//! The plan, the store writer and the `bd export` subprocess live in the
//! conversion layer built on top of these functions.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::deps::{find_cycle, precedence_edge};
use crate::error::{Error, Result};
use crate::ids::{domain_digest_suffix, SHORT_ID_LEN};
use crate::issues::{DEFAULT_PRIORITY, DEFAULT_TYPE, TYPES};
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
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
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
        let record = match map.get("_type").and_then(Value::as_str) {
            None | Some("issue") => {
                let id = map
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                Record::Issue(BdIssue { id, map })
            }
            Some("memory") => Record::Memory {
                key: field_text(map.get("key")).unwrap_or_default(),
                value: map
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
            Some(kind) => Record::Unknown(kind.to_string()),
        };
        records.push(record);
    }
    Ok(records)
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
    let mut dropped = 0;
    let mut kept = BTreeSet::new();
    for label in bd_labels.iter().chain(extra) {
        if label.trim().is_empty() {
            dropped += 1;
        } else {
            kept.insert(label.clone());
        }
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
    /// Count one created edge by its label; anything that is not an edge
    /// label is ignored.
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
/// The rules run in contract order: identity types are counted and dropped; a
/// `blocks`/`waits-for` edge onto a converted gate is the gate attachment and
/// is skipped silently; an edge touching a wisp is counted under `wisp`; an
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
        if matches!(candidate.dep_type.as_str(), "blocks" | "waits-for")
            && converted_gates.contains(&candidate.depends_on_id)
        {
            continue;
        }
        if wisp_endpoints.contains(&candidate.issue_id)
            || wisp_endpoints.contains(&candidate.depends_on_id)
        {
            outcome.wisp += 1;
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
        let store_parent = state
            .parent_of
            .get(&child)
            .is_some_and(|parents| !parents.is_empty());
        // The edges arrive in walk order, so the first is the earliest
        // `created_at`, with the smaller parent id on a tie. The parent the
        // child's dotted id names wins while it is one of them.
        let keep = if store_parent {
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
    /// Bd gate ids with no converted gated issue (`skipped.orphan_gates`).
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
/// the gate's `await_type` or `none`.
pub fn plan_gates(
    gate_records: &[BdIssue],
    candidates: &[DependencyCandidate],
    converted_issues: &BTreeSet<String>,
    state: &StoreState,
) -> GateOutcome {
    let mut outcome = GateOutcome::default();
    for gate in gate_records {
        outcome.dropped_labels += gate.labels().len();
        outcome.dropped_comments += gate.comments().len();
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
                .or(gate_updated_at)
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
}
