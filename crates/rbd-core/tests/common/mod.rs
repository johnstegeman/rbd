//! Shared test support: temporary stores and a raw graph builder that writes
//! nodes and edges without going through the production validation.
// Not every test binary uses every helper, so the module allows unused items.
#![allow(dead_code)]
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rbd_core::{
    list_issues, show_issue, with_store_read, with_store_write, Error, FullIssue, ListFilter,
    PourOutcome, Result, DATA_ONTOLOGY, ONTOLOGY_FILE,
};
use relate::{Connection, Value};

pub const NOW: &str = "2026-12-22T17:52:01.123Z";

/// The fixed timestamp the molecule tests use for their writes.
pub const AT: &str = "2026-12-30T09:00:00.000Z";

/// The actor the molecule tests write as.
pub const ACTOR: &str = "tester";

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A fresh, empty directory for one test's store, unique per call so tests in
/// one binary can run in parallel. It is the `data` directory of its own
/// store directory (`<root>/data`), so the store's lock file (`<root>/lock`,
/// as `.rbd/lock` is for a real store) belongs to this test alone.
pub fn temp_data(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rbd-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    // A stale directory from a killed run with a recycled pid and counter would
    // otherwise be appended to.
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("create the temp store directory");
    data
}

/// The store directory (`.rbd`) of a test store: [`fresh`] returns its `data`
/// path, so the store is the parent.
pub fn store_dir(data: &Path) -> &Path {
    data.parent().expect("the data path has a parent")
}

/// Write `<name>.formula.toml` beside the store and return its path.
pub fn write_formula(data: &Path, name: &str, text: &str) -> PathBuf {
    let path = store_dir(data).join(format!("{name}.formula.toml"));
    std::fs::write(&path, text).expect("write the formula file");
    path
}

/// A two-step demo formula named `demo`: `one`, then `two`.
pub fn demo_formula() -> String {
    r#"
formula = "demo"

[[steps]]
id = "one"
title = "One"

[[steps]]
id = "two"
title = "Two"
"#
    .to_string()
}

/// Show the named issues in one read transaction.
pub fn shown(data: &Path, ids: &[String]) -> Vec<FullIssue> {
    with_store_read(data, |conn| {
        ids.iter()
            .map(|id| show_issue(conn, id, false))
            .collect::<Result<Vec<FullIssue>>>()
    })
    .expect("show the issues")
}

/// Every `Issue/<id>.md` note file in the store.
pub fn issue_notes(data: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(data.join("Issue")) else {
        return Vec::new();
    };
    let mut notes: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    notes.sort();
    notes
}

/// How many issues the store holds, closed and wisps included.
pub fn issue_count(data: &Path) -> usize {
    with_store_read(data, |conn| {
        list_issues(
            conn,
            &ListFilter {
                all: true,
                ..ListFilter::default()
            },
        )
    })
    .expect("list issues")
    .len()
}

/// The ids of a poured molecule's steps, in formula order.
pub fn step_ids(outcome: &PourOutcome) -> Vec<String> {
    outcome
        .steps
        .iter()
        .map(|step| step.id.clone().expect("a poured step has an id"))
        .collect()
}

/// One graph for [`build_graph`]: every list names ids, never validated.
#[derive(Default)]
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

/// A relate string value.
pub fn text(value: &str) -> Value {
    Value::String(value.into())
}

/// Query parameters as the map relate's `query_with_params` takes.
pub fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

/// A fresh store directory with the committed ontology, so the notes relate
/// writes can be loaded back.
pub fn fresh(tag: &str) -> PathBuf {
    let data = temp_data(tag);
    std::fs::write(data.join(ONTOLOGY_FILE), DATA_ONTOLOGY).expect("write the product ontology");
    data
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
    // writes the product's own file alongside the graph (ADR 0007).
    std::fs::write(data.join(rbd_core::ONTOLOGY_FILE), rbd_core::DATA_ONTOLOGY)
        .expect("write the product ontology");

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
