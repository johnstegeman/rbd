//! Conversion of a bd store into rbd (`rbd convert-from-bd`; contract
//! `docs/design/convert-from-bd.md` sections 2 to 8).
//!
//! This is the pure mapping layer: no store and no process. It reads a bd
//! export (JSONL), classifies each issue line and maps bd's status, type,
//! priority, timestamp, label, title and dropped-field tables onto rbd's.
//! The plan, the store writer and the `bd export` subprocess live in the
//! conversion layer built on top of these functions.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::error::{Error, Result};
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
}
