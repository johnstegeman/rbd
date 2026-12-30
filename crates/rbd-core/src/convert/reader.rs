use serde_json::{Map, Value};

use crate::error::{Error, Result};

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

    /// The raw `metadata` field, only when it is a JSON object: `None` when
    /// the field is absent, `null` or any other JSON type.
    pub fn metadata(&self) -> Option<&Value> {
        self.map.get("metadata").filter(|value| value.is_object())
    }

    /// The bd `source_formula`, when it is a non-empty string.
    pub fn source_formula(&self) -> Option<String> {
        self.str("source_formula")
    }

    /// The raw `timeout` field, a string or a number; `None` when the field
    /// is absent, `null` or any other JSON type.
    pub fn timeout_raw(&self) -> Option<&Value> {
        self.map
            .get("timeout")
            .filter(|value| value.is_string() || value.is_number())
    }

    /// The bd `await_id`, when it is a non-empty string.
    pub fn await_id(&self) -> Option<String> {
        self.str("await_id")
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

/// A non-empty string value; `None` for anything else.
pub(super) fn field_text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The string items of an array value; empty for anything else.
pub(super) fn string_items(value: Option<&Value>) -> Vec<String> {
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

    use crate::convert::edges::StoreState;
    use crate::convert::plan::plan;
    use crate::convert::test_support::*;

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
}
