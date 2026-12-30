//! Readiness (docs/design/readiness.md): the reasons an open issue is
//! blocked, `ready` and `blocked` lists, and the digest's `blocked_by`.
//!
//! An open issue with no reason is ready; with at least one it is blocked.
//! The reasons query 3.1 is the single definition; `blocked_by` comes from
//! query 3.4 and carries direct reasons only.

use std::collections::BTreeMap;

use relate::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::issues::{list_issues, opt_str, run, Digest, ListFilter, MOLECULE_TYPE};

/// The reasons query, copied verbatim from readiness.md 3.1.
///
/// [`NON_CLOSED_REASONS_QUERY`] below repeats these five clauses with each
/// target opened to any non-closed status: keep the two in step.
const REASONS_QUERY: &str = r"MATCH (b:Issue)-[:BLOCKS]->(i:Issue {status: 'open'}) WHERE b.status <> 'closed'
RETURN i.name AS issue, 'blocker' AS kind, b.name AS ref
UNION ALL
MATCH (i:Issue {status: 'open'})-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed'
RETURN i.name AS issue, 'awaiting' AS kind, a.name AS ref
UNION ALL
MATCH (g:Gate)-[:GATES]->(i:Issue {status: 'open'}) WHERE g.state <> 'passed'
RETURN i.name AS issue, 'gate' AS kind, g.name AS ref
UNION ALL
MATCH (p:Issue)-[:PARENT_OF*1..]->(i:Issue {status: 'open'})
WHERE p.status <> 'closed' AND (
        EXISTS { MATCH (b:Issue)-[:BLOCKS]->(p) WHERE b.status <> 'closed' }
     OR EXISTS { MATCH (p)-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed' }
     OR EXISTS { MATCH (g:Gate)-[:GATES]->(p) WHERE g.state <> 'passed' } )
RETURN DISTINCT i.name AS issue, 'ancestor' AS kind, p.name AS ref
UNION ALL
MATCH (p:Issue {status: 'deferred'})-[:PARENT_OF*1..]->(i:Issue {status: 'open'})
RETURN DISTINCT i.name AS issue, 'deferred_ancestor' AS kind, p.name AS ref";

/// The reasons query for every non-closed issue (`mol current`, spec "Reads ->
/// `mol current`": `blocked` is "open or deferred with a non-closed blocker or
/// a pending gate"). It is [`REASONS_QUERY`] with each target opened to any
/// non-closed status; `ready` and `blocked` keep the open-only query. Every
/// clause is also in [`REASONS_QUERY`] above: keep the two in step.
const NON_CLOSED_REASONS_QUERY: &str = r"MATCH (b:Issue)-[:BLOCKS]->(i:Issue) WHERE i.status <> 'closed' AND b.status <> 'closed'
RETURN i.name AS issue, 'blocker' AS kind, b.name AS ref
UNION ALL
MATCH (i:Issue)-[:WAITS_FOR]->(a:Issue) WHERE i.status <> 'closed' AND a.status <> 'closed'
RETURN i.name AS issue, 'awaiting' AS kind, a.name AS ref
UNION ALL
MATCH (g:Gate)-[:GATES]->(i:Issue) WHERE i.status <> 'closed' AND g.state <> 'passed'
RETURN i.name AS issue, 'gate' AS kind, g.name AS ref
UNION ALL
MATCH (p:Issue)-[:PARENT_OF*1..]->(i:Issue)
WHERE i.status <> 'closed' AND p.status <> 'closed' AND (
        EXISTS { MATCH (b:Issue)-[:BLOCKS]->(p) WHERE b.status <> 'closed' }
     OR EXISTS { MATCH (p)-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed' }
     OR EXISTS { MATCH (g:Gate)-[:GATES]->(p) WHERE g.state <> 'passed' } )
RETURN DISTINCT i.name AS issue, 'ancestor' AS kind, p.name AS ref
UNION ALL
MATCH (p:Issue {status: 'deferred'})-[:PARENT_OF*1..]->(i:Issue)
WHERE i.status <> 'closed'
RETURN DISTINCT i.name AS issue, 'deferred_ancestor' AS kind, p.name AS ref";

/// The digest `blocked_by` query, copied verbatim from readiness.md 3.4.
const BLOCKED_BY_QUERY: &str = r"MATCH (b:Issue)-[:BLOCKS]->(i:Issue) WHERE i.status <> 'closed' AND b.status <> 'closed'
RETURN i.name AS issue, b.name AS ref
UNION ALL
MATCH (i:Issue)-[:WAITS_FOR]->(a:Issue) WHERE i.status <> 'closed' AND a.status <> 'closed'
RETURN i.name AS issue, a.name AS ref
UNION ALL
MATCH (g:Gate)-[:GATES]->(i:Issue) WHERE i.status <> 'closed' AND g.state <> 'passed'
RETURN i.name AS issue, g.name AS ref";

/// One reason an open issue is blocked: its kind (`blocker`, `awaiting`,
/// `gate`, `ancestor`, `deferred_ancestor`) and the id it points at.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Reason {
    pub kind: String,
    pub id: String,
}

/// One blocked issue: the digest fields plus its sorted, deduplicated reasons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlockedIssue {
    #[serde(flatten)]
    pub digest: Digest,
    pub reasons: Vec<Reason>,
}

/// The open issues with no reason, in `list` order, `filter.limit` applied
/// after the blocked rows are dropped. The filter's `status` and `all` are
/// forced to open issues (`blocked_issues` keeps its own open-only listing);
/// every other field — labels, type, assignee, priority, `include_wisps`,
/// `exclude_molecule_steps` — applies; the step exclusion is a listing filter
/// only, so an excluded step still blocks (ADR 0022). A wisp never has a
/// reason, so with `include_wisps` an open wisp stays in and a closed one is
/// dropped by the open status. A molecule root
/// (type [`MOLECULE_TYPE`]) is a container: it is dropped whatever its
/// reasons, so it is never ready.
pub fn ready_issues(conn: &mut Connection, filter: &ListFilter) -> Result<Vec<Digest>> {
    let reasons = reasons_map(conn)?;
    let mut digests = list_issues(
        conn,
        &ListFilter {
            status: Some("open".to_string()),
            all: false,
            limit: None,
            ..filter.clone()
        },
    )?;
    digests.retain(|digest| digest.type_ != MOLECULE_TYPE && !reasons.contains_key(&digest.id));
    if let Some(limit) = filter.limit {
        digests.truncate(limit);
    }
    Ok(digests)
}

/// Every open issue with at least one reason, in `list` order, each with its
/// reasons sorted by (kind, id) and deduplicated. A molecule root (type
/// [`MOLECULE_TYPE`]) is a container and is never blocked.
pub fn blocked_issues(conn: &mut Connection) -> Result<Vec<BlockedIssue>> {
    let reasons = reasons_map(conn)?;
    let digests = list_issues(
        conn,
        &ListFilter {
            status: Some("open".to_string()),
            ..ListFilter::default()
        },
    )?;
    let mut blocked = Vec::new();
    for digest in digests {
        if digest.type_ == MOLECULE_TYPE {
            continue;
        }
        if let Some(issue_reasons) = reasons.get(&digest.id) {
            blocked.push(BlockedIssue {
                digest,
                reasons: issue_reasons.clone(),
            });
        }
    }
    Ok(blocked)
}

/// Issue id → sorted, deduplicated direct blocker ids for the whole graph
/// (readiness.md 3.4). Closed issues are absent.
pub(crate) fn blocked_by_map(conn: &mut Connection) -> Result<BTreeMap<String, Vec<String>>> {
    let rows = run(conn, BLOCKED_BY_QUERY, BTreeMap::new())?;
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in &rows.rows {
        let (Some(issue), Some(reference)) =
            (row.first().and_then(opt_str), row.get(1).and_then(opt_str))
        else {
            continue;
        };
        map.entry(issue).or_default().push(reference);
    }
    for references in map.values_mut() {
        references.sort();
        references.dedup();
    }
    Ok(map)
}

/// Issue id → its reasons for the whole graph (readiness.md 3.1), each list
/// sorted by (kind, id) and deduplicated.
pub(crate) fn reasons_map(conn: &mut Connection) -> Result<BTreeMap<String, Vec<Reason>>> {
    let rows = run(conn, REASONS_QUERY, BTreeMap::new())?;
    Ok(reasons_from_rows(&rows))
}

/// Like [`reasons_map`], for every non-closed issue (open, deferred and in
/// progress): `mol current` reads a deferred step's blockers and gates, while
/// `ready` and `blocked` stay open-only.
pub(crate) fn non_closed_reasons_map(
    conn: &mut Connection,
) -> Result<BTreeMap<String, Vec<Reason>>> {
    let rows = run(conn, NON_CLOSED_REASONS_QUERY, BTreeMap::new())?;
    Ok(reasons_from_rows(&rows))
}

fn reasons_from_rows(rows: &relate::QueryResult) -> BTreeMap<String, Vec<Reason>> {
    let mut map: BTreeMap<String, Vec<Reason>> = BTreeMap::new();
    for row in &rows.rows {
        let (Some(issue), Some(kind), Some(id)) = (
            row.first().and_then(opt_str),
            row.get(1).and_then(opt_str),
            row.get(2).and_then(opt_str),
        ) else {
            continue;
        };
        map.entry(issue).or_default().push(Reason { kind, id });
    }
    for reasons in map.values_mut() {
        reasons.sort();
        reasons.dedup();
    }
    map
}
