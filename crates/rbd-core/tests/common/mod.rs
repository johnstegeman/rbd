//! Shared test support: temporary stores and a raw graph builder that writes
//! nodes and edges without going through the production validation.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rbd_core::{with_store_write, Error, Result};
use relate::{Connection, Value};

pub const NOW: &str = "2026-12-22T17:52:01.123Z";

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A fresh, empty directory for one test's store, unique per call so tests in
/// one binary can run in parallel.
pub fn temp_data(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rbd-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create the temp store directory");
    dir
}

/// One graph for [`build_graph`]: every list names ids, never validated.
pub struct Graph {
    pub issues: Vec<(String, String)>,
    pub wisps: Vec<String>,
    pub parents: Vec<(String, String)>,
    pub extra_parents: Vec<(String, String)>,
    pub blocks: Vec<(String, String)>,
    pub waits_for: Vec<(String, String)>,
    pub related: Vec<(String, String)>,
    pub discovered_from: Vec<(String, String)>,
    pub gates: Vec<(String, String, String)>,
}

/// The committed ontology: the node labels and every endpoint combination of
/// the five Issue/Wisp edge types the graph builder writes with properties.
const ONTOLOGY: &str = r#"schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json
id: rbd-test-graph
version: "1"
nodes:
  issue:
    label: Issue
  wisp:
    label: Wisp
relationships:
  blocks_issue_issue:
    type: BLOCKS
    from: { node: issue }
    to: { node: issue }
  blocks_issue_wisp:
    type: BLOCKS
    from: { node: issue }
    to: { node: wisp }
  blocks_wisp_issue:
    type: BLOCKS
    from: { node: wisp }
    to: { node: issue }
  blocks_wisp_wisp:
    type: BLOCKS
    from: { node: wisp }
    to: { node: wisp }
  waits_for_issue_issue:
    type: WAITS_FOR
    from: { node: issue }
    to: { node: issue }
  waits_for_issue_wisp:
    type: WAITS_FOR
    from: { node: issue }
    to: { node: wisp }
  waits_for_wisp_issue:
    type: WAITS_FOR
    from: { node: wisp }
    to: { node: issue }
  waits_for_wisp_wisp:
    type: WAITS_FOR
    from: { node: wisp }
    to: { node: wisp }
  parent_of_issue_issue:
    type: PARENT_OF
    from: { node: issue }
    to: { node: issue }
  parent_of_issue_wisp:
    type: PARENT_OF
    from: { node: issue }
    to: { node: wisp }
  parent_of_wisp_issue:
    type: PARENT_OF
    from: { node: wisp }
    to: { node: issue }
  parent_of_wisp_wisp:
    type: PARENT_OF
    from: { node: wisp }
    to: { node: wisp }
  related_issue_issue:
    type: RELATED
    from: { node: issue }
    to: { node: issue }
  related_issue_wisp:
    type: RELATED
    from: { node: issue }
    to: { node: wisp }
  related_wisp_issue:
    type: RELATED
    from: { node: wisp }
    to: { node: issue }
  related_wisp_wisp:
    type: RELATED
    from: { node: wisp }
    to: { node: wisp }
  discovered_from_issue_issue:
    type: DISCOVERED_FROM
    from: { node: issue }
    to: { node: issue }
  discovered_from_issue_wisp:
    type: DISCOVERED_FROM
    from: { node: issue }
    to: { node: wisp }
  discovered_from_wisp_issue:
    type: DISCOVERED_FROM
    from: { node: wisp }
    to: { node: issue }
  discovered_from_wisp_wisp:
    type: DISCOVERED_FROM
    from: { node: wisp }
    to: { node: wisp }
"#;

fn text(value: &str) -> Value {
    Value::String(value.into())
}

fn run(conn: &mut Connection, cypher: &str, params: BTreeMap<String, Value>) -> Result<()> {
    conn.query_with_params(cypher, params)
        .map_err(|err| Error::Unexpected(err.to_string()))?;
    Ok(())
}

fn edge(
    conn: &mut Connection,
    wisps: &BTreeSet<&str>,
    gate_ids: &BTreeSet<&str>,
    rel: &str,
    from: &str,
    to: &str,
    with_props: bool,
) -> Result<()> {
    let label = |id: &str| {
        if gate_ids.contains(id) {
            "Gate"
        } else if wisps.contains(id) {
            "Wisp"
        } else {
            "Issue"
        }
    };
    let cypher = if with_props {
        format!(
            "MATCH (a:{la} {{name: $a}}), (b:{lb} {{name: $b}}) \
             CREATE (a)-[:{rel} {{created_at: $at, created_by: 'corpus'}}]->(b)",
            la = label(from),
            lb = label(to),
        )
    } else {
        format!(
            "MATCH (a:{la} {{name: $a}}), (b:{lb} {{name: $b}}) CREATE (a)-[:{rel}]->(b)",
            la = label(from),
            lb = label(to),
        )
    };
    let mut params: BTreeMap<String, Value> = BTreeMap::new();
    params.insert("a".to_string(), text(from));
    params.insert("b".to_string(), text(to));
    if with_props {
        params.insert("at".to_string(), text(NOW));
    }
    run(conn, &cypher, params)
}

/// Write `graph` into the store at `data` in one transaction, with raw Cypher
/// and no id validation, so the notes come out canonical.
pub fn build_graph(data: &Path, graph: &Graph) -> Result<()> {
    let wisps: BTreeSet<&str> = graph.wisps.iter().map(String::as_str).collect();
    let statuses: BTreeMap<&str, &str> = graph
        .issues
        .iter()
        .map(|(id, status)| (id.as_str(), status.as_str()))
        .collect();
    let gate_ids: BTreeSet<&str> = graph.gates.iter().map(|(id, _, _)| id.as_str()).collect();

    let mut issue_ids: BTreeSet<&str> = BTreeSet::new();
    issue_ids.extend(graph.issues.iter().map(|(id, _)| id.as_str()));
    issue_ids.extend(graph.wisps.iter().map(String::as_str));
    for (parent, child) in graph.parents.iter().chain(graph.extra_parents.iter()) {
        issue_ids.insert(parent);
        issue_ids.insert(child);
    }
    for (a, b) in graph
        .blocks
        .iter()
        .chain(graph.waits_for.iter())
        .chain(graph.related.iter())
        .chain(graph.discovered_from.iter())
    {
        issue_ids.insert(a);
        issue_ids.insert(b);
    }
    for (_, _, issue) in &graph.gates {
        issue_ids.insert(issue);
    }
    let expected_edges = graph.parents.len()
        + graph.extra_parents.len()
        + graph.blocks.len()
        + graph.waits_for.len()
        + graph.related.len()
        + graph.discovered_from.len()
        + graph.gates.len();
    // Relate 1.7.0 refuses to reload a note whose relationship list holds
    // only map-form entries (edges with properties) when no file declares the
    // relationship type with a bare wikilink. The vault-committed ontology is
    // the declared vocabulary that travels with the notes, so the builder
    // writes it alongside the graph.
    std::fs::write(data.join("ontology.yaml"), ONTOLOGY).expect("write the test ontology");

    let created_edges = with_store_write(data, |conn| {
        for id in &issue_ids {
            if gate_ids.contains(id) {
                continue;
            }
            let label = if wisps.contains(id) { "Wisp" } else { "Issue" };
            let status = statuses.get(id).copied().unwrap_or("open");
            let cypher = format!(
                "CREATE (n:{label} {{name: $name, title: $name, status: $status, \
                 priority: 2, type: 'task', created_at: $at, updated_at: $at, \
                 created_by: 'corpus'}})"
            );
            let mut params: BTreeMap<String, Value> = BTreeMap::new();
            params.insert("name".to_string(), text(id));
            params.insert("status".to_string(), text(status));
            params.insert("at".to_string(), text(NOW));
            run(conn, &cypher, params)?;
        }
        for (id, state, _) in &graph.gates {
            let mut params: BTreeMap<String, Value> = BTreeMap::new();
            params.insert("name".to_string(), text(id));
            params.insert("state".to_string(), text(state));
            run(
                conn,
                "CREATE (g:Gate {name: $name, state: $state, type: 'human'})",
                params,
            )?;
        }

        for (parent, child) in graph.parents.iter().chain(graph.extra_parents.iter()) {
            edge(conn, &wisps, &gate_ids, "PARENT_OF", parent, child, true)?;
        }
        for (blocker, blocked) in &graph.blocks {
            edge(conn, &wisps, &gate_ids, "BLOCKS", blocker, blocked, true)?;
        }
        for (waiter, awaited) in &graph.waits_for {
            edge(conn, &wisps, &gate_ids, "WAITS_FOR", waiter, awaited, true)?;
        }
        for (a, b) in &graph.related {
            edge(conn, &wisps, &gate_ids, "RELATED", a, b, true)?;
        }
        for (new, origin) in &graph.discovered_from {
            edge(
                conn,
                &wisps,
                &gate_ids,
                "DISCOVERED_FROM",
                new,
                origin,
                true,
            )?;
        }
        for (gate, _, issue) in &graph.gates {
            edge(conn, &wisps, &gate_ids, "GATES", gate, issue, false)?;
        }
        let rows = conn
            .query("MATCH ()-[r]->() RETURN count(r)")
            .map_err(|err| Error::Unexpected(err.to_string()))?;
        let created = rows
            .rows
            .first()
            .and_then(|row| row.first())
            .and_then(|value| match value {
                Value::Int(count) => Some(*count),
                _ => None,
            })
            .expect("count(r) returns an integer");
        Ok(created)
    })?;
    assert_eq!(
        created_edges as usize, expected_edges,
        "build_graph must write every edge in the graph"
    );
    Ok(())
}
