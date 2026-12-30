//! `export` (`docs/design/remaining-commands.md` section 8): the one-way JSONL
//! exit. One JSON object per line, ordered by kind (`issue`, `gate`,
//! `comment`, `memory`, `wisp`) then id, every query inside the caller's single
//! read transaction so the output is one consistent snapshot. Issue lines use
//! bd's field names where they exist, and `dependencies` is bd-shaped.

use std::collections::BTreeMap;

use relate::Connection;
use serde::Serialize;

use crate::comments::all_comments;
use crate::error::{Error, Result};
use crate::gates::all_gates;
use crate::issues::{list_of_strings, opt_i64, opt_str, run, DEFAULT_PRIORITY, DEFAULT_TYPE};
use crate::metadata;

/// The deps name of an exported edge label, or `None` for an edge that is not
/// a dependency (`GATES` and `ON` are not exported as dependencies).
fn dependency_name(edge_type: &str) -> Option<&'static str> {
    Some(match edge_type {
        "BLOCKS" => "blocks",
        "WAITS_FOR" => "waits_for",
        "PARENT_OF" => "parent_of",
        "RELATED" => "related",
        "DISCOVERED_FROM" => "discovered_from",
        _ => return None,
    })
}

/// The bd `type` name of a deps name, or `None` when export has no mapping.
fn bd_dependency_type(dep_name: &str) -> Option<&'static str> {
    Some(match dep_name {
        "blocks" => "blocks",
        "waits_for" => "waits-for",
        "parent_of" => "parent-child",
        "related" => "related",
        "discovered_from" => "discovered-from",
        _ => return None,
    })
}

/// The bd-shaped dependency an edge produces: the issue that owns the entry
/// (`issue_id`, the dependent), the issue it points at (`depends_on_id`) and
/// the bd type name.
///
/// The three precedence types (`blocks`, `waits_for`, `parent_of`) derive the
/// pair through [`crate::deps::precedence_edge`] and emit `(second, first)`:
/// `precedence_edge` yields `(before, after)`, so the second is the dependent
/// (`issue_id`) and the first is what it depends on. `related` and
/// `discovered_from` already point from the dependent to the other end and
/// are kept forward.
fn dependency_ends(
    edge_type: &str,
    from: &str,
    to: &str,
) -> Option<(String, String, &'static str)> {
    let dep_name = dependency_name(edge_type)?;
    let bd_type = bd_dependency_type(dep_name)?;
    let (issue_id, depends_on_id) = match dep_name {
        "blocks" | "waits_for" | "parent_of" => {
            let (first, second) = crate::deps::precedence_edge(dep_name, from, to)?;
            (second, first)
        }
        _ => (from.to_string(), to.to_string()),
    };
    Some((issue_id, depends_on_id, bd_type))
}

/// The line shape of an issue, and of a wisp (the same shape with
/// `kind: "wisp"`).
#[derive(Debug, Serialize)]
struct IssueLine {
    kind: &'static str,
    id: String,
    title: String,
    description: Option<String>,
    design: Option<String>,
    acceptance_criteria: Option<String>,
    notes: Option<String>,
    status: String,
    priority: i64,
    issue_type: String,
    assignee: Option<String>,
    created_at: String,
    created_by: String,
    updated_at: String,
    closed_at: Option<String>,
    close_reason: Option<String>,
    labels: Vec<String>,
    metadata: BTreeMap<String, String>,
    external_ref: Option<String>,
    claimed_by: Option<String>,
    claimed_at: Option<String>,
    dependencies: Vec<DependencyLine>,
    comment_count: i64,
}

/// One bd-shaped entry of an issue's `dependencies` array.
#[derive(Debug, Serialize)]
struct DependencyLine {
    issue_id: String,
    depends_on_id: String,
    #[serde(rename = "type")]
    type_: String,
    created_at: Option<String>,
    created_by: Option<String>,
}

/// One gate line.
#[derive(Debug, Serialize)]
struct GateLine {
    kind: &'static str,
    id: String,
    issue: Option<String>,
    #[serde(rename = "type")]
    type_: String,
    state: String,
    reason: Option<String>,
    timeout: Option<String>,
    #[serde(rename = "await_id")]
    await_id: Option<String>,
    checked_at: Option<String>,
    created_at: Option<String>,
    created_by: Option<String>,
    metadata: BTreeMap<String, String>,
}

/// One comment line.
#[derive(Debug, Serialize)]
struct CommentLine {
    kind: &'static str,
    id: String,
    issue: Option<String>,
    author: String,
    created_at: String,
    text: String,
}

/// One memory line.
#[derive(Debug, Serialize)]
struct MemoryLine {
    kind: &'static str,
    key: String,
    text: String,
    updated_at: String,
}

/// The store as JSONL lines: one JSON object per line, ordered by kind
/// (`issue`, `gate`, `comment`, `memory`, `wisp`) then id, with timestamps as
/// stored (section 8).
///
/// Everything is read inside the caller's one read transaction, so the lines
/// are a single consistent snapshot. The comment count on an issue line comes
/// from the `ON` edges of the comments. Wisp lines are omitted entirely unless
/// `include_wisps` is set; they carry the issue shape with `dependencies: []`.
pub fn export_lines(conn: &mut Connection, include_wisps: bool) -> Result<Vec<String>> {
    // Comments: the lines themselves and the per-issue comment counts.
    let mut comments: Vec<CommentLine> = Vec::new();
    let mut comment_counts: BTreeMap<String, i64> = BTreeMap::new();
    for comment in all_comments(conn)? {
        let issue = non_empty(comment.issue);
        if let Some(issue_id) = &issue {
            *comment_counts.entry(issue_id.clone()).or_default() += 1;
        }
        comments.push(CommentLine {
            kind: "comment",
            id: comment.id,
            issue,
            author: comment.author,
            created_at: comment.created_at,
            text: comment.text,
        });
    }
    comments.sort_by(|a, b| a.id.cmp(&b.id));

    // Dependencies: every Issue-to-Issue edge, mapped to the bd shape and
    // grouped under the issue that owns the entry (edges of other types are
    // not dependencies and are skipped).
    let edge_rows = run(
        conn,
        "MATCH (a:Issue)-[r]->(b:Issue) \
         RETURN type(r), a.name, b.name, r.created_at, r.created_by",
        BTreeMap::new(),
    )?;
    let mut dependencies: BTreeMap<String, Vec<DependencyLine>> = BTreeMap::new();
    for row in &edge_rows.rows {
        let (Some(edge_type), Some(from), Some(to)) = (
            row.first().and_then(opt_str),
            row.get(1).and_then(opt_str),
            row.get(2).and_then(opt_str),
        ) else {
            continue;
        };
        let Some((issue_id, depends_on_id, bd_type)) = dependency_ends(&edge_type, &from, &to)
        else {
            continue;
        };
        dependencies
            .entry(issue_id.clone())
            .or_default()
            .push(DependencyLine {
                issue_id,
                depends_on_id,
                type_: bd_type.to_string(),
                created_at: row.get(3).and_then(opt_str),
                created_by: row.get(4).and_then(opt_str),
            });
    }
    for entries in dependencies.values_mut() {
        entries.sort_by(|a, b| {
            a.depends_on_id
                .cmp(&b.depends_on_id)
                .then_with(|| a.type_.cmp(&b.type_))
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.created_by.cmp(&b.created_by))
        });
    }

    // Issue lines, ordered by id.
    let mut issues = issue_lines(conn, "Issue", "issue")?;
    for line in &mut issues {
        line.dependencies = dependencies.remove(&line.id).unwrap_or_default();
        line.comment_count = comment_counts.get(&line.id).copied().unwrap_or(0);
    }
    issues.sort_by(|a, b| a.id.cmp(&b.id));

    // Gate lines, ordered by id.
    let mut gates: Vec<GateLine> = all_gates(conn)?
        .into_iter()
        .map(|gate| GateLine {
            kind: "gate",
            id: gate.id,
            issue: non_empty(gate.issue),
            type_: gate.type_,
            state: gate.state,
            reason: gate.reason,
            timeout: gate.timeout,
            await_id: gate.await_id,
            checked_at: gate.checked_at,
            created_at: gate.created_at,
            created_by: gate.created_by,
            metadata: gate.metadata,
        })
        .collect();
    gates.sort_by(|a, b| a.id.cmp(&b.id));

    // Memory lines, ordered by key (the memory's id).
    let memory_rows = run(
        conn,
        "MATCH (m:Memory) RETURN m.name, m.description, m.updated_at",
        BTreeMap::new(),
    )?;
    let mut memories: Vec<MemoryLine> = memory_rows
        .rows
        .iter()
        .filter_map(|row| {
            Some(MemoryLine {
                kind: "memory",
                key: row.first().and_then(opt_str)?,
                text: row.get(1).and_then(opt_str).unwrap_or_default(),
                updated_at: row.get(2).and_then(opt_str).unwrap_or_default(),
            })
        })
        .collect();
    memories.sort_by(|a, b| a.key.cmp(&b.key));

    // Wisp lines: the issue shape with `kind: "wisp"` and no dependencies.
    let wisps = if include_wisps {
        let mut lines = issue_lines(conn, "Wisp", "wisp")?;
        for line in &mut lines {
            line.comment_count = comment_counts.get(&line.id).copied().unwrap_or(0);
        }
        lines.sort_by(|a, b| a.id.cmp(&b.id));
        lines
    } else {
        Vec::new()
    };

    let mut out: Vec<String> = Vec::new();
    for issue in &issues {
        out.push(to_line(issue)?);
    }
    for gate in &gates {
        out.push(to_line(gate)?);
    }
    for comment in &comments {
        out.push(to_line(comment)?);
    }
    for memory in &memories {
        out.push(to_line(memory)?);
    }
    for wisp in &wisps {
        out.push(to_line(wisp)?);
    }
    Ok(out)
}

/// Every node of `label` in the issue line shape; `dependencies` and
/// `comment_count` are filled in by the caller.
fn issue_lines(conn: &mut Connection, label: &str, kind: &'static str) -> Result<Vec<IssueLine>> {
    let query = format!(
        "MATCH (n:{label}) RETURN n.name, n.title, n.description, n.design, n.acceptance, \
         n.notes, n.status, n.priority, n.type, n.assignee, n.created_at, n.created_by, \
         n.updated_at, n.closed_at, n.close_reason, n.labels, n.external_ref, n.claimed_by, \
         n.claimed_at, properties(n)"
    );
    let rows = run(conn, &query, BTreeMap::new())?;
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| {
            Some(IssueLine {
                kind,
                id: row.first().and_then(opt_str)?,
                title: row.get(1).and_then(opt_str).unwrap_or_default(),
                description: row.get(2).and_then(opt_str),
                design: row.get(3).and_then(opt_str),
                acceptance_criteria: row.get(4).and_then(opt_str),
                notes: row.get(5).and_then(opt_str),
                status: row.get(6).and_then(opt_str).unwrap_or_default(),
                priority: row.get(7).and_then(opt_i64).unwrap_or(DEFAULT_PRIORITY),
                issue_type: row
                    .get(8)
                    .and_then(opt_str)
                    .unwrap_or_else(|| DEFAULT_TYPE.to_string()),
                assignee: row.get(9).and_then(opt_str),
                created_at: row.get(10).and_then(opt_str).unwrap_or_default(),
                created_by: row.get(11).and_then(opt_str).unwrap_or_default(),
                updated_at: row.get(12).and_then(opt_str).unwrap_or_default(),
                closed_at: row.get(13).and_then(opt_str),
                close_reason: row.get(14).and_then(opt_str),
                labels: row.get(15).map(list_of_strings).unwrap_or_default(),
                metadata: row
                    .get(19)
                    .map(metadata::from_properties)
                    .unwrap_or_default(),
                external_ref: row.get(16).and_then(opt_str),
                claimed_by: row.get(17).and_then(opt_str),
                claimed_at: row.get(18).and_then(opt_str),
                dependencies: Vec::new(),
                comment_count: 0,
            })
        })
        .collect())
}

/// The issue id a comment or gate carries, with an empty one — an orphan
/// comment or gate, whose `OPTIONAL MATCH` found no issue — as `None`.
fn non_empty(id: String) -> Option<String> {
    if id.is_empty() {
        None
    } else {
        Some(id)
    }
}

/// One line: the object as compact JSON, never containing a raw newline.
fn to_line<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value)
        .map_err(|err| Error::Unexpected(format!("cannot serialize an export line: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_ends_follow_the_bd_mapping() {
        // BLOCKS a->b: b depends on a.
        assert_eq!(
            dependency_ends("BLOCKS", "a", "b"),
            Some(("b".to_string(), "a".to_string(), "blocks"))
        );
        // WAITS_FOR w->x: the waiter w depends on x.
        assert_eq!(
            dependency_ends("WAITS_FOR", "w", "x"),
            Some(("w".to_string(), "x".to_string(), "waits-for"))
        );
        // PARENT_OF p->c: the child c depends on its parent p.
        assert_eq!(
            dependency_ends("PARENT_OF", "p", "c"),
            Some(("c".to_string(), "p".to_string(), "parent-child"))
        );
        // RELATED and DISCOVERED_FROM keep issue_id = from.
        assert_eq!(
            dependency_ends("RELATED", "a", "b"),
            Some(("a".to_string(), "b".to_string(), "related"))
        );
        assert_eq!(
            dependency_ends("DISCOVERED_FROM", "a", "b"),
            Some(("a".to_string(), "b".to_string(), "discovered-from"))
        );
        // GATES and ON are not dependencies.
        assert_eq!(dependency_ends("GATES", "g", "a"), None);
        assert_eq!(dependency_ends("ON", "c", "a"), None);
    }

    #[test]
    fn every_dep_type_has_a_bd_export_type() {
        for dep_name in crate::deps::DEP_TYPES {
            assert!(
                bd_dependency_type(dep_name).is_some(),
                "deps::DEP_TYPES names {dep_name:?} with no bd export type"
            );
        }
        for label in crate::deps::dep_labels() {
            assert!(
                dependency_name(label).is_some(),
                "deps label {label:?} has no export mapping"
            );
        }
    }
}
