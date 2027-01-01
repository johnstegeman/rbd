//! Issues (implementation spec sections 4 and 5): the `Issue` label's
//! properties, the digest and full-issue shapes, and the create, show, list,
//! update, close and reopen operations. Every function here runs inside a
//! connection handed over by [`crate::store::with_store_write`] or
//! [`crate::store::with_store_read`]; none of them opens a store.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use relate::{Connection, QueryResult, Value};
use serde::Serialize;

use crate::body::escape_body_text;
use crate::comments::Comment;
use crate::error::{Error, Result};
use crate::ids::{
    child_id, generate_id, hash_part, id_shape_reason, random_nonce, structural_shape_reason,
};
use crate::store::{map_relate_error, BODY_PROPERTY_NAMES};

/// Every issue status the data model knows (section 4). `blocked` is kept for
/// notes that carry it; `update --status` accepts only the settable ones.
pub const STATUSES: &[&str] = &["open", "in_progress", "blocked", "closed", "deferred"];

/// The statuses `update` may set: `closed` goes through `rbd close`, and
/// `blocked` is computed from edges rather than set.
pub const UPDATABLE_STATUSES: &[&str] = &["open", "in_progress", "deferred"];

/// Every issue type, in the documented order (ADR 0016, then `molecule` from
/// ADR 0018). The CLI's `--type` filter, `update`, `wisp create` and the MCP
/// schemas all read this one list, and `convert-from-bd` maps a bd type
/// through it too (`convert::mapping::map_type`); `bd-type:<value>` carries
/// only the types rbd lacks.
pub const TYPES: &[&str] = &[
    "task", "bug", "feature", "epic", "chore", "decision", "spike", "story", "molecule",
];

/// The type of a molecule's root (ADR 0018): a container, never in `ready`,
/// never in `blocked` and never claimable. A step is an ordinary issue whose
/// parent is an issue of this type.
pub const MOLECULE_TYPE: &str = "molecule";

/// [`TYPES`] as an English list for `--type` help text: `task, bug, … or
/// molecule`. The CLI's help strings are built from this, so a type added to
/// `TYPES` needs no other front-end change.
pub fn types_help() -> String {
    match TYPES.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => TYPES.join(", "),
    }
}

/// The default type for `create`.
pub const DEFAULT_TYPE: &str = "task";

/// The default priority for `create`.
pub const DEFAULT_PRIORITY: i64 = 2;

/// Every relationship type the edges shape carries (section 4).
pub const EDGE_TYPES: &[&str] = &[
    "BLOCKS",
    "WAITS_FOR",
    "PARENT_OF",
    "RELATED",
    "DISCOVERED_FROM",
    "GATES",
    "ON",
];

/// The digest (section 5): what `list` returns, what `create` returns as
/// JSON data, and the cheap identity fields `show` carries too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Digest {
    pub id: String,
    pub title: String,
    pub status: String,
    pub priority: i64,
    #[serde(rename = "type")]
    pub type_: String,
    pub assignee: Option<String>,
    pub parent: Option<String>,
    pub blocked_by: Vec<String>,
    pub labels: Vec<String>,
    pub updated_at: String,
    /// True only on a wisp row of a merged listing; issue rows omit it.
    #[serde(skip_serializing_if = "is_false")]
    pub wisp: bool,
}

/// The `skip_serializing_if` predicate for [`Digest::wisp`].
fn is_false(value: &bool) -> bool {
    !*value
}

/// One side of an edge type: outgoing and incoming entries, with the target's
/// id and the edge's properties.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct EdgeSides {
    #[serde(rename = "out")]
    pub outbound: Vec<EdgeRef>,
    #[serde(rename = "in")]
    pub inbound: Vec<EdgeRef>,
}

/// One edge end in `show`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EdgeRef {
    pub id: String,
    pub created_at: Option<String>,
    pub created_by: Option<String>,
    pub metadata: Option<String>,
}

/// Every edge type, each with both directions, empty when the issue has no
/// edges of that type. Forward compatible: a type that arrives later already
/// has a key here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Edges {
    #[serde(rename = "BLOCKS")]
    pub blocks: EdgeSides,
    #[serde(rename = "WAITS_FOR")]
    pub waits_for: EdgeSides,
    #[serde(rename = "PARENT_OF")]
    pub parent_of: EdgeSides,
    #[serde(rename = "RELATED")]
    pub related: EdgeSides,
    #[serde(rename = "DISCOVERED_FROM")]
    pub discovered_from: EdgeSides,
    #[serde(rename = "GATES")]
    pub gates: EdgeSides,
    #[serde(rename = "ON")]
    pub on: EdgeSides,
}

impl Edges {
    /// The sides of one edge type, or `None` for an unknown type.
    pub fn sides(&self, edge_type: &str) -> Option<&EdgeSides> {
        Some(match edge_type {
            "BLOCKS" => &self.blocks,
            "WAITS_FOR" => &self.waits_for,
            "PARENT_OF" => &self.parent_of,
            "RELATED" => &self.related,
            "DISCOVERED_FROM" => &self.discovered_from,
            "GATES" => &self.gates,
            "ON" => &self.on,
            _ => return None,
        })
    }

    fn sides_mut(&mut self, edge_type: &str) -> Option<&mut EdgeSides> {
        Some(match edge_type {
            "BLOCKS" => &mut self.blocks,
            "WAITS_FOR" => &mut self.waits_for,
            "PARENT_OF" => &mut self.parent_of,
            "RELATED" => &mut self.related,
            "DISCOVERED_FROM" => &mut self.discovered_from,
            "GATES" => &mut self.gates,
            "ON" => &mut self.on,
            _ => return None,
        })
    }
}

/// The full issue `show` returns: every property, the digest fields, every
/// edge type in both directions, the comment count and, when asked for, the
/// comments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FullIssue {
    pub id: String,
    pub title: String,
    pub status: String,
    pub priority: i64,
    #[serde(rename = "type")]
    pub type_: String,
    pub assignee: Option<String>,
    pub labels: Vec<String>,
    pub metadata: BTreeMap<String, String>,
    pub created_at: String,
    pub updated_at: String,
    pub created_by: String,
    pub closed_at: Option<String>,
    pub close_reason: Option<String>,
    pub description: Option<String>,
    pub design: Option<String>,
    pub acceptance: Option<String>,
    pub notes: Option<String>,
    pub external_ref: Option<String>,
    pub claimed_by: Option<String>,
    pub claimed_at: Option<String>,
    pub parent: Option<String>,
    pub blocked_by: Vec<String>,
    pub edges: Edges,
    pub comment_count: i64,
    /// The comments themselves (`show --comments` only): absent from the
    /// JSON otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comments: Option<Vec<Comment>>,
}

/// The fields `create` accepts (section 5 plus the step-3 additions).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewIssue {
    pub title: String,
    pub type_: Option<String>,
    pub priority: Option<i64>,
    pub description: Option<String>,
    pub design: Option<String>,
    pub acceptance: Option<String>,
    pub notes: Option<String>,
    pub parent: Option<String>,
    pub labels: Vec<String>,
    pub external_ref: Option<String>,
    pub set_metadata: Vec<(String, String)>,
}

/// The fields `update` accepts; `None` leaves a field untouched. An empty
/// `assignee` clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueUpdate {
    pub id: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub design: Option<String>,
    pub acceptance: Option<String>,
    pub notes: Option<String>,
    pub status: Option<String>,
    pub priority: Option<i64>,
    pub type_: Option<String>,
    pub assignee: Option<String>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    pub external_ref: Option<String>,
    pub set_metadata: Vec<(String, String)>,
    pub remove_metadata: Vec<String>,
}

/// The `list` filters; unset fields do not filter. Closed issues are excluded
/// unless `status` names a status or `all` is set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListFilter {
    pub status: Option<String>,
    pub type_: Option<String>,
    pub assignee: Option<String>,
    /// Every value must be present (AND); a comma inside any value splits it.
    pub labels: Vec<String>,
    /// At least one value must be present (OR); a comma inside any value
    /// splits it.
    pub label_any: Vec<String>,
    pub priority: Option<i64>,
    pub all: bool,
    /// Merge wisp rows into the listing. A wisp row carries `wisp: true`, no
    /// parent and no blockers, and the whole filter applies to it.
    pub include_wisps: bool,
    /// Drop molecule steps (ADR 0022): an issue with any `PARENT_OF` parent of
    /// type `molecule`. Display filter only, so an excluded step still blocks,
    /// and applied before `limit` so `--limit` counts the rows left.
    pub exclude_molecule_steps: bool,
    pub limit: Option<usize>,
}

/// Resolve the actor (section 5): `--actor`, then `RBD_ACTOR`, then the git
/// user name, else `unknown`. `git_name` is only called when neither the flag
/// nor the environment variable is set, so a configured actor never runs
/// `git config`.
pub fn resolve_actor(
    flag: Option<&str>,
    env_value: Option<&str>,
    git_name: impl FnOnce() -> Option<String>,
) -> String {
    for value in [flag, env_value].into_iter().flatten() {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Some(name) = git_name() {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "unknown".to_string()
}

// --- Value helpers ---------------------------------------------------------

pub(crate) fn text(value: &str) -> Value {
    Value::String(Arc::from(value))
}

pub(crate) fn opt_str(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.to_string()),
        _ => None,
    }
}

pub(crate) fn opt_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Int(i) => Some(*i),
        _ => None,
    }
}

pub(crate) fn list_of_strings(value: &Value) -> Vec<String> {
    match value {
        Value::List(items) => items.iter().filter_map(opt_str).collect(),
        _ => Vec::new(),
    }
}

/// The sorted labels of a row column: the stored list is copied, sorted and
/// never deduplicated (labels are stored sorted and unique; a legacy note may
/// not be).
pub(crate) fn sorted_labels(row: &[Value], index: usize) -> Vec<String> {
    let mut labels = row.get(index).map(list_of_strings).unwrap_or_default();
    labels.sort();
    labels
}

pub(crate) fn run(
    conn: &mut Connection,
    cypher: &str,
    params: BTreeMap<String, Value>,
) -> Result<QueryResult> {
    conn.query_with_params(cypher, params)
        .map_err(map_relate_error)
}

pub(crate) fn validate_title(title: &str) -> Result<()> {
    if title.trim().is_empty() {
        return Err(Error::Validation("title must not be empty".to_string()));
    }
    Ok(())
}

pub(crate) fn check_type(value: &str) -> Result<()> {
    if TYPES.contains(&value) {
        Ok(())
    } else {
        Err(Error::Usage(format!(
            "unknown type {value:?}; expected one of {}",
            TYPES.join(", ")
        )))
    }
}

/// Labels sorted and deduplicated, with the number of blank labels (empty or
/// whitespace-only) left out. `convert-from-bd` counts those under
/// `dropped.labels` instead of refusing them.
pub(crate) fn normalise_labels_collecting<'a>(
    labels: impl IntoIterator<Item = &'a String>,
) -> (Vec<String>, usize) {
    let mut set: BTreeSet<String> = BTreeSet::new();
    let mut blank = 0;
    for label in labels {
        if label.trim().is_empty() {
            blank += 1;
        } else {
            set.insert(label.clone());
        }
    }
    (set.into_iter().collect(), blank)
}

/// Labels are stored sorted and deduplicated, and an empty label is refused,
/// so `create` and `update` produce the same list for the same labels.
pub(crate) fn normalise_labels<'a>(
    labels: impl IntoIterator<Item = &'a String>,
) -> Result<Vec<String>> {
    let (labels, blank) = normalise_labels_collecting(labels);
    if blank > 0 {
        return Err(Error::Validation("label must not be empty".to_string()));
    }
    Ok(labels)
}
pub(crate) fn check_priority(priority: i64) -> Result<()> {
    if (0..=4).contains(&priority) {
        Ok(())
    } else {
        Err(Error::Usage(format!(
            "priority must be 0 to 4, got {priority}"
        )))
    }
}

// --- id resolution ---------------------------------------------------------

/// How strictly an issue-id argument resolves (spec section 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdMode {
    /// Read commands (`show`; later `dep list`, `comment list`): the full id,
    /// a bare hash without the prefix, or a unique leading prefix of the hash
    /// (an abbreviation).
    Read,
    /// Write commands (`update`, `close`, `reopen`, `create --parent`; later
    /// `claim`, `dep add`/`dep rm`): the full id, or a bare hash that matches
    /// exactly one issue. An abbreviation is never accepted, so a mistyped
    /// argument cannot modify an unrelated issue.
    Write,
}

/// Resolve an issue-id argument through the one helper every command uses.
///
/// The input is lowercased before matching. A well-formed full-id-shaped
/// argument (`<prefix>-<hash>` or a child id) matches exactly or not at all.
/// Without a `-` the argument is a bare hash: an exact hash match wins, and
/// otherwise (reads only) a leading prefix of a hash must be unique. No match
/// is exit 3; several matches are exit 6 with the candidate ids in the
/// message; an abbreviation given to a write is exit 3 telling the caller to
/// use the full id; an argument that is not a valid id shape is exit 6.
pub fn resolve_issue_id(conn: &mut Connection, input: &str, mode: IdMode) -> Result<String> {
    let needle = input.to_ascii_lowercase();
    if let Some(why) = id_shape_reason(&needle) {
        return Err(Error::Validation(format!("invalid id {input:?}: {why}")));
    }
    let rows = run(conn, "MATCH (i:Issue) RETURN i.name", BTreeMap::new())?;
    let mut ids: Vec<String> = rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(opt_str))
        .collect();
    ids.sort();
    resolve_id_in(&ids, input, &needle, mode)
}

/// Resolve a command's issue argument, refusing a Wisp id with `refusal`
/// before any lookup: a Wisp is never an Issue, so it would otherwise read
/// as a missing issue. The check is shape-only, so a foreign-prefix
/// `<x>-w-<hash>` id is deliberately reported as a wisp too.
pub(crate) fn resolve_issue_id_refusing_wisp(
    conn: &mut Connection,
    input: &str,
    mode: IdMode,
    refusal: &str,
) -> Result<String> {
    let needle = input.to_ascii_lowercase();
    if structural_shape_reason("Wisp", &needle).is_none() {
        return Err(Error::Validation(refusal.to_string()));
    }
    resolve_issue_id(conn, input, mode)
}

pub(crate) fn resolve_id_in(
    ids: &[String],
    input: &str,
    needle: &str,
    mode: IdMode,
) -> Result<String> {
    if ids.iter().any(|id| id == needle) {
        return Ok(needle.to_string());
    }
    if needle.contains('-') {
        // A full-id-shaped argument matches exactly or not at all.
        return Err(Error::NotFound(format!("issue {input} not found")));
    }
    // A bare hash: an exact hash match wins over any abbreviation.
    let bare: Vec<&String> = ids.iter().filter(|id| hash_part(id) == needle).collect();
    match bare.len() {
        1 => return Ok(bare[0].clone()),
        0 => {}
        _ => return Err(ambiguous_id(input, &bare)),
    }
    let abbreviations: Vec<&String> = ids
        .iter()
        .filter(|id| hash_part(id).starts_with(needle))
        .collect();
    if abbreviations.is_empty() {
        return Err(Error::NotFound(format!("issue {input} not found")));
    }
    match mode {
        IdMode::Read => match abbreviations.len() {
            1 => Ok(abbreviations[0].clone()),
            _ => Err(ambiguous_id(input, &abbreviations)),
        },
        IdMode::Write => Err(Error::NotFound(format!(
            "no issue has id {input}; write commands need the full id ({})",
            join_ids(&abbreviations)
        ))),
    }
}

fn ambiguous_id(input: &str, candidates: &[&String]) -> Error {
    Error::Validation(format!(
        "id {input:?} is ambiguous; it matches {}",
        join_ids(candidates)
    ))
}

fn join_ids(ids: &[&String]) -> String {
    ids.iter()
        .map(|id| id.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

// --- create ----------------------------------------------------------------

/// The fixed part of one new note node (`Issue` or `Wisp`): the node label,
/// the minted id, the validated fields and the actor and clock the note
/// records. [`create_note`] writes the shared property mapping from it.
pub(crate) struct NewNote<'a> {
    /// The node label: `Issue`, or `Wisp` for the gitignored `Wisp/` folder.
    pub label: &'static str,
    pub id: &'a str,
    pub new: &'a NewIssue,
    /// The type the note carries (already checked by the caller).
    pub type_: &'a str,
    pub priority: i64,
    /// The normalised labels (already checked by the caller).
    pub labels: &'a [String],
    pub actor: &'a str,
    pub now: &'a str,
    /// Whether the `external_ref` property is written: an issue's is, a wisp
    /// never carries one.
    pub write_external_ref: bool,
}

/// The keys [`create_note`] writes as sections, in written order: the four
/// body properties and — for an issue only — `external_ref`, which is
/// frontmatter, not body. The unit test
/// `create_note_section_keys_are_body_properties_or_external_ref` pins this
/// list to [`BODY_PROPERTY_NAMES`] plus `external_ref`, so a body property
/// added to one list and not the other fails there.
const CREATE_NOTE_SECTION_KEYS: [&str; 5] = [
    "description",
    "design",
    "acceptance",
    "notes",
    "external_ref",
];

/// Write one new note node (`Issue` or `Wisp`) with the shared property
/// mapping: `name`, `title`, `status: 'open'`, `priority`, `type`,
/// `created_at`, `updated_at`, `created_by`, every body section that is set
/// (`description`, `design`, `acceptance`, `notes`), `labels` when non-empty
/// and — for an issue — `external_ref`. `create_issue` and `create_wisp` both
/// call this, so their note properties cannot drift apart.
pub(crate) fn create_note(conn: &mut Connection, note: &NewNote<'_>) -> Result<()> {
    let mut props: Vec<&str> = vec![
        "name: $name",
        "title: $title",
        "status: 'open'",
        "priority: $priority",
        "type: $type",
        "created_at: $created_at",
        "updated_at: $updated_at",
        "created_by: $created_by",
    ];
    let mut bound: BTreeMap<String, Value> = BTreeMap::new();
    bound.insert("name".to_string(), text(note.id));
    bound.insert("title".to_string(), text(&note.new.title));
    bound.insert("priority".to_string(), Value::Int(note.priority));
    bound.insert("type".to_string(), text(note.type_));
    bound.insert("created_at".to_string(), text(note.now));
    bound.insert("updated_at".to_string(), text(note.now));
    bound.insert("created_by".to_string(), text(note.actor));

    let mut sections: Vec<(&str, Option<&String>, String)> = Vec::new();
    for key in CREATE_NOTE_SECTION_KEYS {
        if key == "external_ref" && !note.write_external_ref {
            continue;
        }
        let value = match key {
            "description" => note.new.description.as_ref(),
            "design" => note.new.design.as_ref(),
            "acceptance" => note.new.acceptance.as_ref(),
            "notes" => note.new.notes.as_ref(),
            // CREATE_NOTE_SECTION_KEYS holds only the five keys above and
            // `external_ref`.
            _ => note.new.external_ref.as_ref(),
        };
        sections.push((key, value, format!("{key}: ${key}")));
    }
    for (key, value, assignment) in &sections {
        if let Some(value) = value {
            props.push(assignment.as_str());
            // ADR 0023: every write of a body property escapes its marker
            // lines. `external_ref` is frontmatter, not body, and stays as
            // given.
            let stored = if BODY_PROPERTY_NAMES.contains(key) {
                escape_body_text(value)
            } else {
                value.to_string()
            };
            bound.insert(key.to_string(), text(&stored));
        }
    }
    if !note.labels.is_empty() {
        props.push("labels: $labels");
        bound.insert(
            "labels".to_string(),
            Value::List(Arc::new(texts(note.labels))),
        );
    }

    let cypher = format!("CREATE (n:{} {{{}}})", note.label, props.join(", "));
    run(conn, &cypher, bound)?;
    Ok(())
}

/// Insert one stored edge `from -[label]-> to` with the `created_at` and
/// `created_by` properties every stored edge carries (`dep_add`, `mol pour`).
pub(crate) fn create_edge(
    conn: &mut Connection,
    label: &str,
    from: &str,
    to: &str,
    actor: &str,
    now: &str,
) -> Result<()> {
    run(
        conn,
        &format!(
            "MATCH (a:Issue {{name: $from}}), (b:Issue {{name: $to}}) \
             CREATE (a)-[:{label} {{created_at: $now, created_by: $actor}}]->(b)"
        ),
        params(&[
            ("from", text(from)),
            ("to", text(to)),
            ("now", text(now)),
            ("actor", text(actor)),
        ]),
    )?;
    Ok(())
}

/// Create a new issue and return its digest. All reads (existence of the
/// parent, the issue count, collisions) and the write happen in the caller's
/// one transaction, so the uniqueness check cannot race the create.
///
/// A title may contain newlines: relate writes such a value as a YAML
/// double-quoted escape and reads it back unchanged (verified on 1.7.0).
pub fn create_issue(
    conn: &mut Connection,
    new: &NewIssue,
    prefix: &str,
    actor: &str,
    now: &str,
) -> Result<Digest> {
    validate_title(&new.title)?;
    let type_ = new
        .type_
        .clone()
        .unwrap_or_else(|| DEFAULT_TYPE.to_string());
    check_type(&type_)?;
    let priority = new.priority.unwrap_or(DEFAULT_PRIORITY);
    check_priority(priority)?;
    let labels = normalise_labels(new.labels.iter())?;
    // Validate the metadata request before resolving an id, like every other
    // create field; the write itself happens after the note exists.
    let metadata = if new.set_metadata.is_empty() {
        None
    } else {
        Some(crate::metadata::apply(
            &BTreeMap::new(),
            &new.set_metadata,
            &[],
        )?)
    };

    let mut resolved_parent: Option<String> = None;
    let id = match &new.parent {
        Some(parent) => {
            // The parent resolves like any write-command id (exact full id or a
            // bare hash that matches one issue), and must exist (exit 3).
            let parent_id = resolve_issue_id(conn, parent, IdMode::Write)?;
            let children = run(
                conn,
                "MATCH (p:Issue {name: $parent})-[:PARENT_OF]->(c:Issue) RETURN c.name",
                params(&[("parent", text(&parent_id))]),
            )?;
            let existing: Vec<String> = children
                .rows
                .iter()
                .filter_map(|row| row.first().and_then(opt_str))
                .collect();
            let child = child_id(&parent_id, &existing)?;
            resolved_parent = Some(parent_id);
            child
        }
        None => {
            let rows = run(conn, "MATCH (i:Issue) RETURN i.name", BTreeMap::new())?;
            let existing: BTreeSet<String> = rows
                .rows
                .iter()
                .filter_map(|row| row.first().and_then(opt_str))
                .collect();
            let nonce = random_nonce();
            let count = existing.len() as u64;
            generate_id(prefix, &new.title, now, &nonce, count, &|candidate| {
                Ok(existing.contains(candidate))
            })?
        }
    };

    create_note(
        conn,
        &NewNote {
            label: "Issue",
            id: &id,
            new,
            type_: &type_,
            priority,
            labels: &labels,
            actor,
            now,
            write_external_ref: true,
        },
    )?;

    if let Some(desired) = &metadata {
        let props = crate::metadata::diff_props(&BTreeMap::new(), desired);
        run(
            conn,
            "MATCH (n:Issue {name: $id}) SET n += $props",
            params(&[("id", text(&id)), ("props", Value::Map(Arc::new(props)))]),
        )?;
    }

    if let Some(parent) = &resolved_parent {
        run(
            conn,
            "MATCH (p:Issue {name: $parent}), (c:Issue {name: $child}) \
             CREATE (p)-[:PARENT_OF {created_at: $at, created_by: $actor}]->(c)",
            params(&[
                ("parent", text(parent)),
                ("child", text(&id)),
                ("at", text(now)),
                ("actor", text(actor)),
            ]),
        )?;
    }

    Ok(Digest {
        id,
        title: new.title.clone(),
        status: "open".to_string(),
        priority,
        type_,
        assignee: None,
        parent: resolved_parent,
        blocked_by: Vec::new(),
        labels,
        updated_at: now.to_string(),
        wisp: false,
    })
}

// --- show ------------------------------------------------------------------

/// Read one issue in full: every property, the digest fields, all edges in
/// both directions, the comment count and, when `comments` is set, the
/// comments themselves (the field is absent from the JSON otherwise).
pub fn show_issue(conn: &mut Connection, id: &str, comments: bool) -> Result<FullIssue> {
    let id = resolve_issue_id(conn, id, IdMode::Read)?;
    let rows = run(
        conn,
        "MATCH (i:Issue {name: $id}) RETURN i.title, i.status, i.priority, i.type, \
         i.assignee, i.labels, i.created_at, i.updated_at, i.created_by, i.closed_at, \
         i.close_reason, i.description, i.design, i.acceptance, i.notes, i.external_ref, \
         i.claimed_by, i.claimed_at, properties(i)",
        params(&[("id", text(&id))]),
    )?;
    let row = rows
        .rows
        .first()
        .ok_or_else(|| Error::NotFound(format!("issue {id} not found")))?;
    let cell = |index: usize| -> &Value { row.get(index).unwrap_or(&Value::Null) };

    let edges = read_edges(conn, &id)?;
    // The lowest parent id, the same rule as `parent_map`; a merge can leave
    // more than one inbound PARENT_OF edge.
    let parent = edges
        .parent_of
        .inbound
        .iter()
        .map(|edge| &edge.id)
        .min()
        .cloned();
    let blocked_by = crate::readiness::blocked_by_map(conn)?
        .get(&id)
        .cloned()
        .unwrap_or_default();

    Ok(FullIssue {
        id: id.to_string(),
        title: opt_str(cell(0)).unwrap_or_default(),
        status: opt_str(cell(1)).unwrap_or_default(),
        priority: opt_i64(cell(2)).unwrap_or(DEFAULT_PRIORITY),
        type_: opt_str(cell(3)).unwrap_or_else(|| DEFAULT_TYPE.to_string()),
        assignee: opt_str(cell(4)),
        labels: list_of_strings(cell(5)),
        metadata: crate::metadata::from_properties(cell(18)),
        created_at: opt_str(cell(6)).unwrap_or_default(),
        updated_at: opt_str(cell(7)).unwrap_or_default(),
        created_by: opt_str(cell(8)).unwrap_or_default(),
        closed_at: opt_str(cell(9)),
        close_reason: opt_str(cell(10)),
        description: opt_str(cell(11)),
        design: opt_str(cell(12)),
        acceptance: opt_str(cell(13)),
        notes: opt_str(cell(14)),
        external_ref: opt_str(cell(15)),
        claimed_by: opt_str(cell(16)),
        claimed_at: opt_str(cell(17)),
        parent,
        blocked_by,
        edges,
        comment_count: crate::comments::count_comments(conn, &id)?,
        comments: if comments {
            Some(crate::comments::read_comments(conn, &id)?)
        } else {
            None
        },
    })
}

pub(crate) fn read_edges(conn: &mut Connection, id: &str) -> Result<Edges> {
    let mut edges = Edges::default();
    let outgoing = run(
        conn,
        "MATCH (i:Issue {name: $id})-[r]->(t) RETURN type(r), t.name, r.created_at, \
         r.created_by, r.metadata",
        params(&[("id", text(id))]),
    )?;
    for row in &outgoing.rows {
        let Some(edge_type) = row.first().and_then(opt_str) else {
            continue;
        };
        let Some(sides) = edges.sides_mut(&edge_type) else {
            continue;
        };
        sides.outbound.push(edge_ref(row));
    }
    let incoming = run(
        conn,
        "MATCH (s)-[r]->(i:Issue {name: $id}) RETURN type(r), s.name, r.created_at, \
         r.created_by, r.metadata",
        params(&[("id", text(id))]),
    )?;
    for row in &incoming.rows {
        let Some(edge_type) = row.first().and_then(opt_str) else {
            continue;
        };
        let Some(sides) = edges.sides_mut(&edge_type) else {
            continue;
        };
        sides.inbound.push(edge_ref(row));
    }
    // Deterministic order: entries sorted by the other end's id.
    for sides in [
        &mut edges.blocks,
        &mut edges.waits_for,
        &mut edges.parent_of,
        &mut edges.related,
        &mut edges.discovered_from,
        &mut edges.gates,
        &mut edges.on,
    ] {
        sides.outbound.sort_by(|a, b| a.id.cmp(&b.id));
        sides.inbound.sort_by(|a, b| a.id.cmp(&b.id));
    }
    Ok(edges)
}

fn edge_ref(row: &[Value]) -> EdgeRef {
    EdgeRef {
        id: row.get(1).and_then(opt_str).unwrap_or_default(),
        created_at: row.get(2).and_then(opt_str),
        created_by: row.get(3).and_then(opt_str),
        metadata: row.get(4).and_then(opt_str),
    }
}

// --- list ------------------------------------------------------------------

/// Split every label filter value on `,`, keeping each piece verbatim; a
/// piece that is empty or whitespace-only is a usage error. `--label` is AND
/// and `--label-any` is OR, and a comma inside a value means the same in both.
pub(crate) fn label_values(values: &[String]) -> Result<Vec<String>> {
    let mut pieces = Vec::new();
    for value in values {
        for piece in value.split(',') {
            if piece.trim().is_empty() {
                return Err(Error::Usage("label must not be empty".to_string()));
            }
            pieces.push(piece.to_string());
        }
    }
    Ok(pieces)
}

/// Every one of the AND labels is present and, when the OR list is
/// non-empty, so is at least one of those. Exact, case-sensitive, and never
/// trimmed.
pub(crate) fn labels_match(labels: &[String], all_of: &[String], any_of: &[String]) -> bool {
    let present = |wanted: &String| labels.iter().any(|value| value == wanted);
    all_of.iter().all(present) && (any_of.is_empty() || any_of.iter().any(present))
}

/// The per-row filter of a listing: status, type, assignee, priority and
/// labels. One predicate runs every row of the merged listing, issue rows and
/// wisp rows alike, so the whole filter applies to both. `all_of` and `any_of`
/// are the already-split label sets, handed over explicitly so a caller cannot
/// pass raw values that still carry commas.
fn digest_matches(
    digest: &Digest,
    filter: &ListFilter,
    all_of: &[String],
    any_of: &[String],
) -> bool {
    match &filter.status {
        Some(wanted) if &digest.status != wanted => return false,
        None if !filter.all && digest.status == "closed" => return false,
        _ => {}
    }
    if let Some(wanted) = &filter.type_ {
        if &digest.type_ != wanted {
            return false;
        }
    }
    if let Some(wanted) = &filter.assignee {
        if digest.assignee.as_deref() != Some(wanted.as_str()) {
            return false;
        }
    }
    if let Some(wanted) = filter.priority {
        if digest.priority != wanted {
            return false;
        }
    }
    labels_match(&digest.labels, all_of, any_of)
}

/// The listing query shared by `list_issues` and `stale_issues`: the columns
/// [`digest_from_list_row`] reads, in order — id, title, status, priority,
/// type, assignee, created_at, labels, updated_at.
pub(crate) const LIST_QUERY: &str = "MATCH (i:Issue) RETURN i.name, i.title, i.status, \
     i.priority, i.type, i.assignee, i.created_at, i.labels, i.updated_at";

/// Build one digest from a row of [`LIST_QUERY`], leaving `parent` and
/// `blocked_by` empty for the caller to fill.
pub(crate) fn digest_from_list_row(row: &[Value]) -> Digest {
    Digest {
        id: row.first().and_then(opt_str).unwrap_or_default(),
        title: row.get(1).and_then(opt_str).unwrap_or_default(),
        status: row.get(2).and_then(opt_str).unwrap_or_default(),
        priority: row.get(3).and_then(opt_i64).unwrap_or(DEFAULT_PRIORITY),
        type_: row.get(4).and_then(opt_str).unwrap_or_default(),
        assignee: row.get(5).and_then(opt_str),
        parent: None,
        blocked_by: Vec::new(),
        labels: sorted_labels(row, 7),
        updated_at: row.get(8).and_then(opt_str).unwrap_or_default(),
        wisp: false,
    }
}

/// List issue digests with the filters, in a deterministic order: priority,
/// then `created_at`, then id. Closed issues are excluded unless the filter
/// names a status or sets `all`. With `include_wisps`, wisp rows merge into the
/// same listing and sort order, run through the same per-row filter, and are
/// the only rows that carry `wisp: true`; a wisp has no parent or blockers.
pub fn list_issues(conn: &mut Connection, filter: &ListFilter) -> Result<Vec<Digest>> {
    if let Some(status) = &filter.status {
        if !STATUSES.contains(&status.as_str()) {
            return Err(Error::Usage(format!(
                "unknown status {status:?}; expected one of {}",
                STATUSES.join(", ")
            )));
        }
    }
    if let Some(type_) = &filter.type_ {
        check_type(type_)?;
    }
    if let Some(priority) = filter.priority {
        check_priority(priority)?;
    }
    // Split the label filters once, before the rows: a value may carry commas
    // in either field, and a piece that is empty or whitespace-only is a usage
    // error even when no row matches.
    let all_of = label_values(&filter.labels)?;
    let any_of = label_values(&filter.label_any)?;
    // The molecule-step exclusion is structural (ADR 0022): the ids of every
    // issue with any PARENT_OF parent of type `molecule`, in one query for the
    // whole call rather than per row. It is display-only: readiness, `blocked`
    // and `stats` read the graph, not this listing.
    let molecule_steps: BTreeSet<String> = if filter.exclude_molecule_steps {
        molecule_step_ids(conn)?
    } else {
        BTreeSet::new()
    };

    let rows = run(conn, LIST_QUERY, BTreeMap::new())?;

    let mut picked: Vec<(i64, String, Digest)> = Vec::new();
    for row in &rows.rows {
        // The listing query's column order: 6 is `created_at`, inside the
        // digest at index 7.
        let created_at = row.get(6).and_then(opt_str).unwrap_or_default();
        let digest = digest_from_list_row(row);
        if filter.exclude_molecule_steps && molecule_steps.contains(&digest.id) {
            continue;
        }
        if digest_matches(&digest, filter, &all_of, &any_of) {
            picked.push((digest.priority, created_at, digest));
        }
    }
    if filter.include_wisps {
        for (priority, created_at, digest) in crate::wisps::wisp_listing_rows(conn, true)? {
            if digest_matches(&digest, filter, &all_of, &any_of) {
                picked.push((priority, created_at, digest));
            }
        }
    }
    crate::wisps::sort_rows(&mut picked);
    let mut digests: Vec<Digest> = picked.into_iter().map(|(_, _, digest)| digest).collect();
    if let Some(limit) = filter.limit {
        digests.truncate(limit);
    }

    let parents = parent_map(conn)?;
    let blocked_by = crate::readiness::blocked_by_map(conn)?;
    for digest in &mut digests {
        // A wisp has neither a parent nor blockers, so its row keeps the
        // `None` and `vec![]` it was built with.
        if digest.wisp {
            continue;
        }
        digest.parent = parents.get(&digest.id).cloned();
        digest.blocked_by = blocked_by.get(&digest.id).cloned().unwrap_or_default();
    }
    Ok(digests)
}

/// The ids of every molecule step: a child with any `PARENT_OF` parent of type
/// `molecule` (ADR 0022). One hop only, so a child of a step is not a step, and
/// every parent edge counts, so a child a merge left with two parents is a step
/// when either parent is a molecule.
fn molecule_step_ids(conn: &mut Connection) -> Result<BTreeSet<String>> {
    let rows = run(
        conn,
        "MATCH (p:Issue)-[:PARENT_OF]->(c:Issue) WHERE p.type = 'molecule' \
         RETURN DISTINCT c.name",
        BTreeMap::new(),
    )?;
    let mut steps = BTreeSet::new();
    for row in &rows.rows {
        if let Some(id) = row.first().and_then(opt_str) {
            steps.insert(id);
        }
    }
    Ok(steps)
}

/// Every `PARENT_OF` edge as child id → parent id.
pub(crate) fn parent_map(conn: &mut Connection) -> Result<BTreeMap<String, String>> {
    let rows = run(
        conn,
        "MATCH (p:Issue)-[:PARENT_OF]->(c:Issue) RETURN c.name, p.name",
        BTreeMap::new(),
    )?;
    let mut map = BTreeMap::new();
    for row in &rows.rows {
        if let (Some(child), Some(parent)) =
            (row.first().and_then(opt_str), row.get(1).and_then(opt_str))
        {
            // An issue has at most one parent; when a merge leaves two edges,
            // the digest reports the lowest parent id.
            map.entry(child)
                .and_modify(|current| {
                    if parent < *current {
                        *current = parent.clone();
                    }
                })
                .or_insert(parent);
        }
    }
    Ok(map)
}

// --- update ----------------------------------------------------------------

/// Change fields of an issue and return its digest. `update` never closes or
/// reopens: `--status closed` is a usage error (exit 2, pointing at
/// `rbd close`), and any update of a closed issue is a conflict (exit 4).
pub fn update_issue(conn: &mut Connection, update: &IssueUpdate, now: &str) -> Result<Digest> {
    if let Some(title) = &update.title {
        validate_title(title)?;
    }
    if let Some(status) = &update.status {
        if status == "closed" {
            return Err(Error::Usage(format!(
                "status `closed` is not set with update; run `rbd close {}`",
                update.id
            )));
        }
        if !UPDATABLE_STATUSES.contains(&status.as_str()) {
            return Err(Error::Usage(format!(
                "unknown status {status:?} for update; expected one of {}",
                UPDATABLE_STATUSES.join(", ")
            )));
        }
    }
    if let Some(priority) = update.priority {
        check_priority(priority)?;
    }
    if let Some(type_) = &update.type_ {
        check_type(type_)?;
    }
    // Validated here for error ordering; `metadata::apply` validates again.
    crate::metadata::validate_request(&update.set_metadata, &update.remove_metadata)?;
    // An exhaustive destructuring: a field added to `IssueUpdate` later must
    // be considered here, or this stops compiling.
    let IssueUpdate {
        id: _,
        title,
        description,
        design,
        acceptance,
        notes,
        status,
        priority,
        type_,
        assignee,
        add_labels,
        remove_labels,
        external_ref,
        set_metadata,
        remove_metadata,
    } = update;
    let any_change = title.is_some()
        || description.is_some()
        || design.is_some()
        || acceptance.is_some()
        || notes.is_some()
        || status.is_some()
        || priority.is_some()
        || type_.is_some()
        || assignee.is_some()
        || external_ref.is_some()
        || !add_labels.is_empty()
        || !remove_labels.is_empty()
        || !set_metadata.is_empty()
        || !remove_metadata.is_empty();
    if !any_change {
        return Err(Error::Usage("no changes given to update".to_string()));
    }
    let id = resolve_issue_id(conn, &update.id, IdMode::Write)?;

    let current = run(
        conn,
        "MATCH (i:Issue {name: $id}) RETURN i.status, i.labels, properties(i)",
        params(&[("id", text(&id))]),
    )?;
    let row = current
        .rows
        .first()
        .ok_or_else(|| Error::NotFound(format!("issue {id} not found")))?;
    let current_status = row.first().and_then(opt_str).unwrap_or_default();
    // A closed issue accepts metadata flags only: pi-rex's cost tracking writes
    // `cost.*` after the bead is closed (ADR 0016). Any other field, alone or
    // alongside metadata, is a conflict.
    if current_status == "closed" && !metadata_only(update) {
        return Err(Error::Conflict(format!(
            "issue {} is closed; run `rbd reopen {}` first",
            id, id
        )));
    }
    let current_labels = row.get(1).map(list_of_strings).unwrap_or_default();
    let current_metadata = row
        .get(2)
        .map(crate::metadata::from_properties)
        .unwrap_or_default();
    let desired_metadata = crate::metadata::apply(
        &current_metadata,
        &update.set_metadata,
        &update.remove_metadata,
    )?;
    let metadata_changed = desired_metadata != current_metadata;

    let mut clauses: Vec<&str> = Vec::new();
    let mut bound: BTreeMap<String, Value> = BTreeMap::new();
    bound.insert("id".to_string(), text(&id));
    bound.insert("updated_at".to_string(), text(now));

    if let Some(title) = &update.title {
        clauses.push("i.title = $title");
        bound.insert("title".to_string(), text(title));
    }
    // ADR 0023: each of the four body properties escapes its marker lines at
    // bind time, the same call `create_note` makes, so an update cannot store
    // a value the next open would re-split. The escape is idempotent: a value
    // that already carries an escaped line is stored unchanged.
    if let Some(description) = &update.description {
        clauses.push("i.description = $description");
        bound.insert(
            "description".to_string(),
            text(&escape_body_text(description)),
        );
    }
    if let Some(design) = &update.design {
        clauses.push("i.design = $design");
        bound.insert("design".to_string(), text(&escape_body_text(design)));
    }
    if let Some(acceptance) = &update.acceptance {
        clauses.push("i.acceptance = $acceptance");
        bound.insert(
            "acceptance".to_string(),
            text(&escape_body_text(acceptance)),
        );
    }
    if let Some(notes) = &update.notes {
        clauses.push("i.notes = $notes");
        bound.insert("notes".to_string(), text(&escape_body_text(notes)));
    }
    if let Some(status) = &update.status {
        clauses.push("i.status = $status");
        bound.insert("status".to_string(), text(status));
    }
    if let Some(priority) = update.priority {
        clauses.push("i.priority = $priority");
        bound.insert("priority".to_string(), Value::Int(priority));
    }
    if let Some(type_) = &update.type_ {
        clauses.push("i.type = $type");
        bound.insert("type".to_string(), text(type_));
    }
    if let Some(assignee) = &update.assignee {
        if assignee.is_empty() {
            clauses.push("i.assignee = null");
        } else {
            clauses.push("i.assignee = $assignee");
            bound.insert("assignee".to_string(), text(assignee));
        }
    }
    if let Some(external_ref) = &update.external_ref {
        clauses.push("i.external_ref = $external_ref");
        bound.insert("external_ref".to_string(), text(external_ref));
    }
    if !update.add_labels.is_empty() || !update.remove_labels.is_empty() {
        let mut labels: BTreeSet<String> = current_labels.into_iter().collect();
        for label in normalise_labels(update.add_labels.iter())? {
            labels.insert(label);
        }
        for label in &update.remove_labels {
            labels.remove(label);
        }
        if labels.is_empty() {
            clauses.push("i.labels = null");
        } else {
            let values: Vec<String> = labels.into_iter().collect();
            clauses.push("i.labels = $labels");
            bound.insert("labels".to_string(), Value::List(Arc::new(texts(&values))));
        }
    }
    if metadata_changed {
        clauses.push("i += $props");
        bound.insert(
            "props".to_string(),
            Value::Map(Arc::new(crate::metadata::diff_props(
                &current_metadata,
                &desired_metadata,
            ))),
        );
    }
    if clauses.is_empty() {
        // Every requested change was a metadata no-op: write nothing and do
        // not move `updated_at` (spec Builder call 18).
        return read_digest(conn, &id);
    }

    let cypher = format!(
        "MATCH (i:Issue {{name: $id}}) SET {}, i.updated_at = $updated_at",
        clauses.join(", ")
    );
    run(conn, &cypher, bound)?;
    read_digest(conn, &id)
}

/// What [`update_routed`] changed: an issue digest, or a gate row when the
/// id is a gate id and only metadata flags were given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    Issue(Digest),
    Gate(crate::gates::Gate),
}

/// True when an update carries metadata flags and no other field: the only
/// change a gate id accepts (ADR 0016).
fn metadata_only(update: &IssueUpdate) -> bool {
    // An exhaustive destructuring: a field added to `IssueUpdate` later must
    // be considered here, or this stops compiling.
    let IssueUpdate {
        id: _,
        title,
        description,
        design,
        acceptance,
        notes,
        status,
        priority,
        type_,
        assignee,
        add_labels,
        remove_labels,
        external_ref,
        set_metadata: _,
        remove_metadata: _,
    } = update;
    title.is_none()
        && description.is_none()
        && design.is_none()
        && acceptance.is_none()
        && notes.is_none()
        && status.is_none()
        && priority.is_none()
        && type_.is_none()
        && assignee.is_none()
        && external_ref.is_none()
        && add_labels.is_empty()
        && remove_labels.is_empty()
}

/// Route an update by id shape before resolving an issue: a gate id accepts
/// metadata flags only and returns the gate row; a wisp id refuses metadata
/// flags; any other id is an issue and returns its digest. `prefix` is the
/// store's configured id prefix.
pub fn update_routed(
    conn: &mut Connection,
    update: &IssueUpdate,
    prefix: &str,
    now: &str,
) -> Result<UpdateOutcome> {
    // Ids are lowercase everywhere else (`resolve_issue_id` and
    // `resolve_wisp_id` lower their input), so the shape checks do too.
    let id = update.id.to_ascii_lowercase();
    if structural_shape_reason("Gate", &id).is_none() {
        if !metadata_only(update) {
            return Err(Error::Usage(format!(
                "gate {} takes metadata only",
                update.id
            )));
        }
        if update.set_metadata.is_empty() && update.remove_metadata.is_empty() {
            return Err(Error::Usage("no changes given to update".to_string()));
        }
        let gate = crate::gates::update_gate_metadata(
            conn,
            &id,
            &update.set_metadata,
            &update.remove_metadata,
            now,
        )?;
        return Ok(UpdateOutcome::Gate(gate));
    }
    let metadata_given = !update.set_metadata.is_empty() || !update.remove_metadata.is_empty();
    if metadata_given && crate::wisps::is_wisp_reference(&id) {
        match crate::wisps::resolve_wisp_id(conn, &id, prefix) {
            Ok(_) => return Err(Error::Usage("wisps have no metadata".to_string())),
            // An id that names no wisp is an issue id: the issue path reports
            // it. Any other failure (an ambiguous id, a store error) is the
            // caller's answer, not "not a wisp".
            Err(Error::NotFound(_)) => {}
            Err(other) => return Err(other),
        }
    }
    Ok(UpdateOutcome::Issue(update_issue(conn, update, now)?))
}

// --- close / reopen --------------------------------------------------------

/// The result of a close: the digests that closed, the refusals and a
/// warning for each closed issue that still has open children (ADR 0016).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CloseBatch {
    pub closed: Vec<Digest>,
    pub refused: Vec<Refusal>,
    pub warnings: Vec<CloseWarning>,
}

impl CloseBatch {
    /// The batch as a command result: `Ok` with the batch when nothing was
    /// refused, else the exit-4 `blocked` error whose message is the per-id
    /// messages joined with `"; "` and whose `details` are
    /// `{"closed": [ids sorted], "refused": [...]}` (ADR 0016).
    pub fn into_result(self) -> Result<CloseBatch> {
        if self.refused.is_empty() {
            return Ok(self);
        }
        let message = refusal_message(&self.refused);
        let details = serde_json::json!({
            "closed": sorted_ids(&self.closed),
            "refused": self.refused,
        });
        Err(Error::Blocked(message).with_details(details))
    }
}

/// One id the close guard refused: the open `BLOCKS` blockers and the
/// pending gates that held it. `blockers` and `gates` are always present; a
/// refusal from a batch call that is not the close guard (`reopen` of an
/// issue that is not closed) adds `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub id: String,
    pub blockers: Vec<String>,
    pub gates: Vec<GateRefusal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RefusalError>,
}

/// The machine-readable error of a per-id refusal that is not the close guard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RefusalError {
    pub code: String,
    pub message: String,
}

impl Refusal {
    /// The human message for this refusal: the close guard's message for a
    /// guard refusal, the per-id `error`'s message otherwise.
    pub fn message(&self) -> String {
        match &self.error {
            Some(error) => error.message.clone(),
            None => blocked_message(&self.id, &self.blockers, &self.gates),
        }
    }
}

/// One pending gate in a refusal: its id, its type (`type` in JSON,
/// `unknown` when the note has no type property) and its reason, `null` when
/// unset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateRefusal {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub reason: Option<String>,
}

/// One warning: a closed issue that still has open children, which close with
/// it instead of refusing it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CloseWarning {
    pub id: String,
    pub children: Vec<String>,
}

/// Close an issue without the guard: set `status`, `closed_at` and
/// `updated_at`, and `close_reason` when given. The claim fields stay.
/// Closing an already closed issue is an idempotent no-op: success,
/// `updated_at` untouched. This is the unguarded core close (ADR 0016):
/// internal callers use this and the CLI and MCP call [`close_issues`].
pub fn close_issue_unchecked(
    conn: &mut Connection,
    id: &str,
    reason: Option<&str>,
    now: &str,
) -> Result<Digest> {
    let id = resolve_issue_id(conn, id, IdMode::Write)?;
    if read_status(conn, &id)? == "closed" {
        return read_digest(conn, &id);
    }
    close_resolved_unchecked(conn, &id, reason, now)
}

/// The write of [`close_issue_unchecked`] for an id already resolved and
/// known not to be closed: set `status`, `closed_at` and `updated_at`, and
/// `close_reason` when given. The claim fields stay.
fn close_resolved_unchecked(
    conn: &mut Connection,
    id: &str,
    reason: Option<&str>,
    now: &str,
) -> Result<Digest> {
    let mut bound = params(&[
        ("id", text(id)),
        ("closed_at", text(now)),
        ("updated_at", text(now)),
    ]);
    let mut set = vec![
        "i.status = 'closed'",
        "i.closed_at = $closed_at",
        "i.updated_at = $updated_at",
    ];
    if let Some(reason) = reason {
        set.push("i.close_reason = $close_reason");
        bound.insert("close_reason".to_string(), text(reason));
    }
    let cypher = format!("MATCH (i:Issue {{name: $id}}) SET {}", set.join(", "));
    run(conn, &cypher, bound)?;
    read_digest(conn, id)
}

/// The open direct `BLOCKS` blockers of `id`, sorted by id.
fn close_blockers(conn: &mut Connection, id: &str) -> Result<Vec<String>> {
    let rows = run(
        conn,
        "MATCH (b:Issue)-[:BLOCKS]->(i:Issue {name: $id}) WHERE b.status <> 'closed' \
         RETURN b.name ORDER BY b.name",
        params(&[("id", text(id))]),
    )?;
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(opt_str))
        .collect())
}

/// The pending gates of `id` (`state <> 'passed'`), sorted by id.
fn close_gates(conn: &mut Connection, id: &str) -> Result<Vec<GateRefusal>> {
    let rows = run(
        conn,
        "MATCH (g:Gate)-[:GATES]->(i:Issue {name: $id}) WHERE g.state <> 'passed' \
         RETURN g.name, g.type, g.reason ORDER BY g.name",
        params(&[("id", text(id))]),
    )?;
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| {
            let id = row.first().and_then(opt_str)?;
            Some(GateRefusal {
                id,
                type_: row
                    .get(1)
                    .and_then(opt_str)
                    .unwrap_or_else(|| "unknown".to_string()),
                reason: row.get(2).and_then(opt_str),
            })
        })
        .collect())
}

/// The open direct children of `id`, sorted by id.
fn open_children(conn: &mut Connection, id: &str) -> Result<Vec<String>> {
    let rows = run(
        conn,
        "MATCH (i:Issue {name: $id})-[:PARENT_OF]->(c:Issue) WHERE c.status <> 'closed' \
         RETURN c.name ORDER BY c.name",
        params(&[("id", text(id))]),
    )?;
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(opt_str))
        .collect())
}

/// The close guard's refusal message (ADR 0016): each clause is omitted when
/// its list is empty.
fn blocked_message(id: &str, blockers: &[String], gates: &[GateRefusal]) -> String {
    let mut clauses: Vec<String> = Vec::new();
    if !blockers.is_empty() {
        clauses.push(format!("blocked by [{}]", blockers.join(" ")));
    }
    if !gates.is_empty() {
        let gate_ids: Vec<&str> = gates.iter().map(|gate| gate.id.as_str()).collect();
        clauses.push(format!("held by gate [{}]", gate_ids.join(" ")));
    }
    format!(
        "cannot close blocked issue {id}: {} (use --force to override)",
        clauses.join(", ")
    )
}

/// Resolve every id of a batch (`IdMode::Write`), keeping the argument order
/// and dropping repeats. A malformed id is exit 6 and a missing one exit 3.
fn resolve_batch(conn: &mut Connection, ids: &[String]) -> Result<Vec<String>> {
    let mut resolved: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        let resolved_id = resolve_issue_id(conn, id, IdMode::Write)?;
        if !resolved.contains(&resolved_id) {
            resolved.push(resolved_id);
        }
    }
    Ok(resolved)
}

/// The message of a batch refusal: every refusal's message joined with `"; "`.
fn refusal_message(refused: &[Refusal]) -> String {
    refused
        .iter()
        .map(Refusal::message)
        .collect::<Vec<_>>()
        .join("; ")
}

/// The ids of the digests, sorted, as the `closed` / `reopened` list of a
/// failure's `details`.
fn sorted_ids(digests: &[Digest]) -> Vec<String> {
    let mut ids: Vec<String> = digests.iter().map(|digest| digest.id.clone()).collect();
    ids.sort();
    ids
}
/// The `BLOCKS` edges among the batch's ids, sorted: `(blocker, blocked)`
/// pairs used only to order the walk.
fn batch_block_edges(conn: &mut Connection, ids: &[String]) -> Result<Vec<(String, String)>> {
    let rows = run(
        conn,
        "MATCH (b:Issue)-[:BLOCKS]->(i:Issue) WHERE b.name IN $ids AND i.name IN $ids \
         RETURN b.name, i.name ORDER BY b.name, i.name",
        params(&[("ids", Value::List(Arc::new(texts(ids))))]),
    )?;
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| {
            let blocker = row.first().and_then(opt_str)?;
            let blocked = row.get(1).and_then(opt_str)?;
            Some((blocker, blocked))
        })
        .collect())
}

/// The close walk order: topological over the batch's `BLOCKS` edges
/// (blockers before what they block), ties broken by id so the answer does not
/// depend on argument order. `dep add` refuses a cycle, so the graph is
/// acyclic normally; any ids left over by a hand-edited cycle follow in id
/// order and are evaluated like the rest.
fn close_order(ids: &[String], edges: &[(String, String)]) -> Vec<String> {
    let nodes: BTreeSet<String> = ids.iter().cloned().collect();
    let mut indegree: BTreeMap<String, usize> = nodes.iter().map(|id| (id.clone(), 0)).collect();
    let mut successors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (blocker, blocked) in edges {
        if blocker == blocked || !nodes.contains(blocker) || !nodes.contains(blocked) {
            continue;
        }
        successors
            .entry(blocker.clone())
            .or_default()
            .push(blocked.clone());
        if let Some(degree) = indegree.get_mut(blocked) {
            *degree += 1;
        }
    }
    let mut ready: BTreeSet<String> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut order: Vec<String> = Vec::with_capacity(nodes.len());
    while let Some(next) = ready.pop_first() {
        order.push(next.clone());
        if let Some(blocked) = successors.get(&next) {
            for child in blocked {
                if let Some(degree) = indegree.get_mut(child) {
                    *degree -= 1;
                    if *degree == 0 {
                        ready.insert(child.clone());
                    }
                }
            }
        }
    }
    if order.len() < nodes.len() {
        let seen: BTreeSet<String> = order.iter().cloned().collect();
        order.extend(nodes.into_iter().filter(|id| !seen.contains(id)));
    }
    order
}

/// Close several issues as one batch, evaluated against the batch's end state
/// (ADR 0016), inside the caller's write transaction.
///
/// 1. Every id is resolved first (`IdMode::Write`): a malformed id (exit 6) or
///    a missing one (exit 3) fails the whole call with nothing written. A
///    repeated id counts once, in its first position.
/// 2. The `BLOCKS` edges among the batch's ids order the walk topologically
///    (a blocker before what it blocks), ties broken by id so the result does
///    not depend on argument order.
/// 3. Walking that order: an id already `closed` joins `closed` with its
///    unchanged digest (no write, no warning) and counts as closed for the
///    rest; an id that is `force`d, or whose open blockers and pending gates
///    are both empty, closes with [`close_resolved_unchecked`] and records a
///    [`CloseWarning`] when it still has open children; anything else joins
///    `refused` and stays open for its dependents. A child that closes in the
///    same batch is dropped from its parent's warning.
/// 4. `closed` and `warnings` follow the walk, `refused` follows argument
///    order. Nothing is written when every id is refused.
pub fn close_issues(
    conn: &mut Connection,
    ids: &[String],
    reason: Option<&str>,
    force: bool,
    now: &str,
) -> Result<CloseBatch> {
    let resolved = resolve_batch(conn, ids)?;
    let edges = batch_block_edges(conn, &resolved)?;
    let order = close_order(&resolved, &edges);
    let positions: BTreeMap<&str, usize> = resolved
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect();
    let mut closed: Vec<Digest> = Vec::new();
    let mut refused: Vec<Refusal> = Vec::new();
    let mut warnings: Vec<CloseWarning> = Vec::new();
    for id in order {
        if read_status(conn, &id)? == "closed" {
            closed.push(read_digest(conn, &id)?);
            continue;
        }
        if !force {
            let blockers = close_blockers(conn, &id)?;
            let gates = close_gates(conn, &id)?;
            if !blockers.is_empty() || !gates.is_empty() {
                refused.push(Refusal {
                    id,
                    blockers,
                    gates,
                    error: None,
                });
                continue;
            }
        }
        let digest = close_resolved_unchecked(conn, &id, reason, now)?;
        let children = open_children(conn, &id)?;
        if !children.is_empty() {
            warnings.push(CloseWarning {
                id: id.clone(),
                children,
            });
        }
        closed.push(digest);
    }
    // Only children still open at the end of the batch warn: a child that
    // closed in this same call leaves no warning behind.
    let closed_ids: BTreeSet<&str> = closed.iter().map(|digest| digest.id.as_str()).collect();
    for warning in &mut warnings {
        warning
            .children
            .retain(|child| !closed_ids.contains(child.as_str()));
    }
    warnings.retain(|warning| !warning.children.is_empty());
    refused.sort_by_key(|refusal| {
        positions
            .get(refusal.id.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });
    Ok(CloseBatch {
        closed,
        refused,
        warnings,
    })
}

/// Close one issue through the batch: the guarded entry point the CLI and the
/// MCP call (ADR 0016). A refusal is [`Error::Blocked`] carrying the exit-4
/// `details`; an already closed issue is an idempotent no-op success with its
/// `updated_at` untouched.
pub fn close_issue(
    conn: &mut Connection,
    id: &str,
    reason: Option<&str>,
    force: bool,
    now: &str,
) -> Result<Digest> {
    let ids = [id.to_string()];
    let batch = close_issues(conn, &ids, reason, force, now)?.into_result()?;
    batch
        .closed
        .into_iter()
        .next()
        .ok_or_else(|| Error::Unexpected(format!("close of {id} produced no digest")))
}

/// The result of a reopen: the digests that reopened, and the per-id refusals
/// (an id that was not closed carries `error.code` `conflict`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReopenBatch {
    pub reopened: Vec<Digest>,
    pub refused: Vec<Refusal>,
}

impl ReopenBatch {
    /// The batch as a command result: `Ok` with the batch when nothing was
    /// refused, else the exit-4 `conflict` error whose message is the per-id
    /// messages joined with `"; "` and whose `details` are
    /// `{"reopened": [ids sorted], "refused": [...]}` (ADR 0016).
    pub fn into_result(self) -> Result<ReopenBatch> {
        if self.refused.is_empty() {
            return Ok(self);
        }
        let message = refusal_message(&self.refused);
        let details = serde_json::json!({
            "reopened": sorted_ids(&self.reopened),
            "refused": self.refused,
        });
        Err(Error::Conflict(message).with_details(details))
    }
}

/// Reopen a closed issue: status back to `open`, and clear `closed_at`,
/// `close_reason` and the claim fields. Reopening a non-closed issue is a
/// conflict (exit 4).
pub fn reopen_issue(conn: &mut Connection, id: &str, now: &str) -> Result<Digest> {
    let id = resolve_issue_id(conn, id, IdMode::Write)?;
    let status = read_status(conn, &id)?;
    if status != "closed" {
        return Err(Error::Conflict(format!("issue {id} is not closed")));
    }
    reopen_resolved(conn, &id, now)
}

/// The write of a reopen for an id already resolved and known to be closed.
fn reopen_resolved(conn: &mut Connection, id: &str, now: &str) -> Result<Digest> {
    run(
        conn,
        "MATCH (i:Issue {name: $id}) SET i.status = 'open', i.closed_at = null, \
         i.close_reason = null, i.claimed_by = null, i.claimed_at = null, \
         i.updated_at = $updated_at",
        params(&[("id", text(id)), ("updated_at", text(now))]),
    )?;
    read_digest(conn, id)
}

/// Reopen several issues, best effort, in one transaction: every id is
/// resolved first (a malformed id is exit 6 and a missing one exit 3, failing
/// the whole call with nothing written); an id that is not closed becomes a
/// `refused` entry with `error.code` `conflict`, and the rest reopen with no
/// guard (ADR 0016).
pub fn reopen_issues(conn: &mut Connection, ids: &[String], now: &str) -> Result<ReopenBatch> {
    let resolved = resolve_batch(conn, ids)?;
    let mut reopened: Vec<Digest> = Vec::new();
    let mut refused: Vec<Refusal> = Vec::new();
    for id in resolved {
        if read_status(conn, &id)? != "closed" {
            refused.push(Refusal {
                error: Some(RefusalError {
                    code: "conflict".to_string(),
                    message: format!("issue {id} is not closed"),
                }),
                id,
                blockers: Vec::new(),
                gates: Vec::new(),
            });
            continue;
        }
        reopened.push(reopen_resolved(conn, &id, now)?);
    }
    Ok(ReopenBatch { reopened, refused })
}

// --- shared reads ----------------------------------------------------------

fn read_status(conn: &mut Connection, id: &str) -> Result<String> {
    let rows = run(
        conn,
        "MATCH (i:Issue {name: $id}) RETURN i.status",
        params(&[("id", text(id))]),
    )?;
    let row = rows
        .rows
        .first()
        .ok_or_else(|| Error::NotFound(format!("issue {id} not found")))?;
    Ok(row.first().and_then(opt_str).unwrap_or_default())
}

pub(crate) fn read_digest(conn: &mut Connection, id: &str) -> Result<Digest> {
    let rows = run(
        conn,
        "MATCH (i:Issue {name: $id}) RETURN i.title, i.status, i.priority, i.type, \
         i.assignee, i.labels, i.updated_at",
        params(&[("id", text(id))]),
    )?;
    let row = rows
        .rows
        .first()
        .ok_or_else(|| Error::NotFound(format!("issue {id} not found")))?;
    let parents = parent_map(conn)?;
    let blocked_by = crate::readiness::blocked_by_map(conn)?;
    Ok(Digest {
        id: id.to_string(),
        title: row.first().and_then(opt_str).unwrap_or_default(),
        status: row.get(1).and_then(opt_str).unwrap_or_default(),
        priority: row.get(2).and_then(opt_i64).unwrap_or(DEFAULT_PRIORITY),
        type_: row
            .get(3)
            .and_then(opt_str)
            .unwrap_or_else(|| DEFAULT_TYPE.to_string()),
        assignee: row.get(4).and_then(opt_str),
        parent: parents.get(id).cloned(),
        blocked_by: blocked_by.get(id).cloned().unwrap_or_default(),
        labels: sorted_labels(row, 5),
        updated_at: row.get(6).and_then(opt_str).unwrap_or_default(),
        wisp: false,
    })
}

/// Digests for a batch of issue ids: one row query for the whole set plus one
/// `parent_map` and one `blocked_by_map` for the graph, instead of the two
/// whole-store scans per id that calling [`read_digest`] in a loop costs. A
/// missing id is `Error::NotFound` (exit 3), as `read_digest` gives.
pub(crate) fn read_digests(
    conn: &mut Connection,
    ids: &[String],
) -> Result<BTreeMap<String, Digest>> {
    let mut digests: BTreeMap<String, Digest> = BTreeMap::new();
    if ids.is_empty() {
        return Ok(digests);
    }
    let rows = run(
        conn,
        "MATCH (i:Issue) WHERE i.name IN $ids RETURN i.name, i.title, i.status, \
         i.priority, i.type, i.assignee, i.labels, i.updated_at",
        params(&[("ids", Value::List(Arc::new(texts(ids))))]),
    )?;
    let parents = parent_map(conn)?;
    let blocked_by = crate::readiness::blocked_by_map(conn)?;
    for row in &rows.rows {
        let id = row.first().and_then(opt_str).unwrap_or_default();
        digests.insert(
            id.clone(),
            Digest {
                parent: parents.get(&id).cloned(),
                blocked_by: blocked_by.get(&id).cloned().unwrap_or_default(),
                id,
                title: row.get(1).and_then(opt_str).unwrap_or_default(),
                status: row.get(2).and_then(opt_str).unwrap_or_default(),
                priority: row.get(3).and_then(opt_i64).unwrap_or(DEFAULT_PRIORITY),
                type_: row
                    .get(4)
                    .and_then(opt_str)
                    .unwrap_or_else(|| DEFAULT_TYPE.to_string()),
                assignee: row.get(5).and_then(opt_str),
                labels: sorted_labels(row, 6),
                updated_at: row.get(7).and_then(opt_str).unwrap_or_default(),
                wisp: false,
            },
        );
    }
    for id in ids {
        if !digests.contains_key(id) {
            return Err(Error::NotFound(format!("issue {id} not found")));
        }
    }
    Ok(digests)
}

/// What kind of node an edge target is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Issue,
    Gate,
}

/// One edge target as `show`'s text mode prints it: its kind, its stored
/// state (`status` for an Issue, `state` for a Gate) and, for an Issue, its
/// title (empty for a Gate, which has none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSummary {
    pub kind: TargetKind,
    pub state: String,
    pub title: String,
}

/// The summaries of a batch of edge-target ids — Issues and Gates together —
/// in one query for the whole set (`docs/superpowers/specs/2026-12-31-text-output-design.md`
/// §2.1, builder call).
///
/// An id no Issue and no Gate carries is absent from the map, so a caller sees
/// a dangling reference as a missing entry rather than an error; empty `ids`
/// returns an empty map without querying. `show_issue`'s JSON shape is
/// unchanged: only `show`'s text mode calls this.
pub fn target_summaries(
    conn: &mut Connection,
    ids: &[String],
) -> Result<BTreeMap<String, TargetSummary>> {
    let mut summaries = BTreeMap::new();
    if ids.is_empty() {
        return Ok(summaries);
    }
    let rows = run(
        conn,
        "MATCH (i:Issue) WHERE i.name IN $ids \
         RETURN i.name AS id, 'issue' AS kind, i.status AS state, i.title AS title \
         UNION ALL \
         MATCH (g:Gate) WHERE g.name IN $ids \
         RETURN g.name AS id, 'gate' AS kind, g.state AS state, '' AS title",
        params(&[("ids", Value::List(Arc::new(texts(ids))))]),
    )?;
    for row in &rows.rows {
        let kind = match row.get(1).and_then(opt_str).as_deref() {
            Some("issue") => TargetKind::Issue,
            Some("gate") => TargetKind::Gate,
            _ => continue,
        };
        summaries.insert(
            row.first().and_then(opt_str).unwrap_or_default(),
            TargetSummary {
                kind,
                state: row.get(2).and_then(opt_str).unwrap_or_default(),
                title: row.get(3).and_then(opt_str).unwrap_or_default(),
            },
        );
    }
    Ok(summaries)
}

pub(crate) fn texts(values: &[String]) -> Vec<Value> {
    values.iter().map(|value| text(value)).collect()
}

pub(crate) fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_prefers_flag_then_env_then_git_then_unknown() {
        assert_eq!(
            resolve_actor(Some("ada"), Some("env"), || Some("git".into())),
            "ada"
        );
        assert_eq!(
            resolve_actor(None, Some("env"), || Some("git".into())),
            "env"
        );
        assert_eq!(resolve_actor(None, None, || Some("git".into())), "git");
        assert_eq!(resolve_actor(None, None, || None), "unknown");
        assert_eq!(
            resolve_actor(Some("  "), Some(""), || Some("  ".into())),
            "unknown"
        );
        // The git lookup is never run when the flag or the environment has a value.
        let mut looked_up = false;
        let _ = resolve_actor(Some("ada"), None, || {
            looked_up = true;
            Some("git".into())
        });
        let _ = resolve_actor(None, Some("env"), || {
            looked_up = true;
            Some("git".into())
        });
        assert!(!looked_up, "the git user name must be looked up lazily");
    }

    #[test]
    fn edges_cover_every_documented_type() {
        let mut edges = Edges::default();
        for edge_type in EDGE_TYPES {
            assert!(
                edges.sides_mut(edge_type).is_some(),
                "{edge_type} must have a slot in the edges object"
            );
        }
        assert!(edges.sides_mut("NOPE").is_none());
    }

    /// The `create_note` section keys are exactly the four body properties
    /// plus `external_ref`: a fifth body property added to one list and not
    /// the other fails here, because `create_note` decides whether a section
    /// is escaped from `BODY_PROPERTY_NAMES`.
    #[test]
    fn create_note_section_keys_are_body_properties_or_external_ref() {
        assert_eq!(
            CREATE_NOTE_SECTION_KEYS,
            [
                "description",
                "design",
                "acceptance",
                "notes",
                "external_ref"
            ]
        );
        for key in CREATE_NOTE_SECTION_KEYS {
            assert!(
                BODY_PROPERTY_NAMES.contains(&key) || key == "external_ref",
                "{key} is neither a body property nor external_ref"
            );
        }
        for name in BODY_PROPERTY_NAMES {
            assert!(
                CREATE_NOTE_SECTION_KEYS.contains(name),
                "{name} is a body property with no create_note section"
            );
        }
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn reads_accept_full_ids_bare_hashes_and_unique_abbreviations() {
        let list = ids(&["rbd-aa11", "rbd-aa11.1", "rbd-bb22"]);
        let read = |input: &str| resolve_id_in(&list, input, input, IdMode::Read);
        assert_eq!(read("rbd-aa11").unwrap(), "rbd-aa11");
        assert_eq!(read("rbd-aa11.1").unwrap(), "rbd-aa11.1");
        // A bare hash matches the hash exactly, so the parent wins over its child.
        assert_eq!(read("aa11").unwrap(), "rbd-aa11");
        assert_eq!(read("aa11.1").unwrap(), "rbd-aa11.1");
        // A unique leading prefix of a hash is an abbreviation.
        assert_eq!(read("bb").unwrap(), "rbd-bb22");
        assert_eq!(read("b").unwrap(), "rbd-bb22");
        // A full-id-shaped argument never abbreviates.
        assert_eq!(read("rbd-aa").unwrap_err().exit_code(), 3);
        assert_eq!(read("rbd-zzzz").unwrap_err().exit_code(), 3);
        assert_eq!(read("zz").unwrap_err().exit_code(), 3);
    }

    #[test]
    fn an_ambiguous_abbreviation_is_validation_with_the_candidate_ids() {
        let list = ids(&["rbd-cc11", "rbd-cc22", "rbd-dd33"]);
        let err = resolve_id_in(&list, "c", "c", IdMode::Read).unwrap_err();
        assert_eq!(err.exit_code(), 6, "{err:?}");
        assert!(err.message().contains("rbd-cc11"), "{}", err.message());
        assert!(err.message().contains("rbd-cc22"), "{}", err.message());
        assert!(!err.message().contains("rbd-dd33"), "{}", err.message());
    }

    #[test]
    fn writes_take_full_ids_and_exact_bare_hashes_but_never_abbreviations() {
        let list = ids(&["rbd-aa11", "rbd-bb22"]);
        let write = |input: &str| resolve_id_in(&list, input, input, IdMode::Write);
        assert_eq!(write("rbd-aa11").unwrap(), "rbd-aa11");
        assert_eq!(write("bb22").unwrap(), "rbd-bb22");
        // An abbreviation that would resolve for a read is refused for a write,
        // telling the caller to use the full id.
        let err = write("b").unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err:?}");
        assert!(err.message().contains("full id"), "{}", err.message());
        assert!(err.message().contains("rbd-bb22"), "{}", err.message());
        // An abbreviation that matches several issues is still only exit 3 for a write.
        let list = ids(&["rbd-cc11", "rbd-cc22"]);
        let err = resolve_id_in(&list, "cc", "cc", IdMode::Write).unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err:?}");
        assert!(err.message().contains("full id"), "{}", err.message());
        // A bare hash shared by two issues is ambiguous (exit 6), not an abbreviation.
        let shared = ids(&["one-aa11", "two-aa11"]);
        let err = resolve_id_in(&shared, "aa11", "aa11", IdMode::Read).unwrap_err();
        assert_eq!(err.exit_code(), 6, "{err:?}");
        assert!(err.message().contains("one-aa11") && err.message().contains("two-aa11"));
    }
    #[test]
    fn a_bare_hash_matches_the_issue_not_a_wisp_with_the_same_hash() {
        let ids = vec!["rbd-lci".to_string(), "rbd-w-lci".to_string()];
        let resolved = resolve_id_in(&ids, "lci", "lci", IdMode::Read).expect("the issue wins");
        assert_eq!(resolved, "rbd-lci");
    }
    #[test]
    fn digest_serializes_with_type_and_parent_and_blocked_by() {
        let digest = Digest {
            id: "rbd-a1b2".into(),
            title: "A title".into(),
            status: "open".into(),
            priority: 2,
            type_: "task".into(),
            assignee: None,
            parent: None,
            blocked_by: Vec::new(),
            labels: vec!["alpha".into()],
            updated_at: "2026-12-22T17:52:01.123Z".into(),
            wisp: false,
        };
        let value = serde_json::to_value(&digest).unwrap();
        assert_eq!(value["type"], "task");
        assert!(value.get("parent").is_some());
        assert_eq!(value["parent"], serde_json::Value::Null);
        assert_eq!(value["blocked_by"], serde_json::json!([]));
        assert_eq!(value["labels"], serde_json::json!(["alpha"]));
        assert_eq!(value["updated_at"], "2026-12-22T17:52:01.123Z");
        assert!(value.get("type_").is_none());
        assert!(
            value.get("wisp").is_none(),
            "issue rows omit the wisp marker"
        );
    }

    /// A fresh store directory's `data` dir, unique per call.
    fn temp_data(tag: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("rbd-issues-unit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("create the temp vault");
        data
    }

    #[test]
    fn open_children_close_with_a_warning() {
        let data = temp_data("close-warning");
        let now = "2026-12-22T17:52:01.123Z";
        let later = "2026-12-22T17:52:02.000Z";
        let (parent, child) = crate::with_store_write(&data, |conn| {
            let parent = create_issue(
                conn,
                &NewIssue {
                    title: "Parent".into(),
                    ..NewIssue::default()
                },
                "rbd",
                "tester",
                now,
            )?
            .id;
            let child = create_issue(
                conn,
                &NewIssue {
                    title: "Child".into(),
                    parent: Some(parent.clone()),
                    ..NewIssue::default()
                },
                "rbd",
                "tester",
                now,
            )?
            .id;
            Ok::<_, Error>((parent, child))
        })
        .expect("seed a parent and its open child");

        let batch = crate::with_store_write(&data, |conn| {
            close_issues(conn, std::slice::from_ref(&parent), None, false, later)
        })
        .expect("an issue with open children closes");
        assert_eq!(batch.closed.len(), 1);
        assert_eq!(batch.closed[0].status, "closed");
        assert!(batch.refused.is_empty());
        assert_eq!(
            batch.warnings,
            vec![CloseWarning {
                id: parent.clone(),
                children: vec![child.clone()],
            }]
        );
        assert_eq!(
            serde_json::to_value(&batch.warnings).unwrap(),
            serde_json::json!([{"id": parent, "children": [child]}]),
            "a warning serializes with the id and children keys"
        );

        // An issue with an open ancestor warns about nothing: ancestors are not
        // children (ADR 0016).
        let grandchild = crate::with_store_write(&data, |conn| {
            create_issue(
                conn,
                &NewIssue {
                    title: "Grandparent".into(),
                    parent: Some(child.clone()),
                    ..NewIssue::default()
                },
                "rbd",
                "tester",
                later,
            )
        })
        .expect("seed a grandchild")
        .id;
        let batch = crate::with_store_write(&data, |conn| {
            close_issues(conn, std::slice::from_ref(&grandchild), None, false, later)
        })
        .expect("an issue with an open ancestor closes");
        assert!(batch.warnings.is_empty(), "{:?}", batch.warnings);
        // Remove the whole `rbd-issues-unit-<tag>-<pid>` parent, lock file
        // included, not only its `data` directory.
        let _ = std::fs::remove_dir_all(data.parent().expect("the temp store root"));
    }
}
