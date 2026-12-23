//! The cycle corpus (`tests/readiness/cycles.yaml`) against a real store:
//! every `dep add` attempt and every whole-graph validation case.

mod common;
use common::{build_graph, temp_data, Graph, NOW};
use rbd_core::{
    dep_add, dependency_cycle_message, find_cycles, find_two_parents, parent_edges,
    precedence_edges, with_store_read, with_store_write, Error,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Gate {
    id: String,
    state: String,
    gates: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGraph {
    #[serde(default)]
    issues: BTreeMap<String, String>,
    #[serde(default)]
    wisps: Vec<String>,
    #[serde(default)]
    parents: BTreeMap<String, String>,
    #[serde(default)]
    extra_parents: Vec<(String, String)>,
    #[serde(default)]
    blocks: Vec<(String, String)>,
    #[serde(default)]
    waits_for: Vec<(String, String)>,
    #[serde(default)]
    related: Vec<(String, String)>,
    #[serde(default)]
    discovered_from: Vec<(String, String)>,
    #[serde(default)]
    gates: Vec<Gate>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttemptEdge {
    from: String,
    #[serde(rename = "type")]
    type_: String,
    to: String,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Expect {
    Word(String),
    Cycle { cycle: Vec<String> },
    Error { error: String },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attempt {
    name: String,
    #[serde(default)]
    #[allow(dead_code)]
    doc: Option<String>,
    graph: RawGraph,
    attempt: AttemptEdge,
    expect: Expect,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Validate {
    name: String,
    #[serde(default)]
    #[allow(dead_code)]
    doc: Option<String>,
    graph: RawGraph,
    cycles: Vec<Vec<String>>,
    #[serde(default)]
    parent_errors: Option<Vec<(String, Vec<String>)>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Doc {
    attempts: Vec<Attempt>,
    validate: Vec<Validate>,
}

fn doc() -> Doc {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/readiness/cycles.yaml");
    serde_norway::from_str(&std::fs::read_to_string(&path).expect("read cycles.yaml"))
        .expect("parse cycles.yaml")
}

/// True when `graph` names `id` anywhere: as a node, as an edge end, or as the
/// issue of a gate.
fn graph_names(graph: &Graph, id: &str) -> bool {
    graph.issues.iter().any(|(known, _)| known == id)
        || graph.wisps.iter().any(|wisp| wisp == id)
        || graph
            .parents
            .iter()
            .chain(graph.extra_parents.iter())
            .chain(graph.blocks.iter())
            .chain(graph.waits_for.iter())
            .chain(graph.related.iter())
            .chain(graph.discovered_from.iter())
            .any(|(a, b)| a == id || b == id)
        || graph
            .gates
            .iter()
            .any(|(gate, _, issue)| gate == id || issue == id)
}

impl RawGraph {
    /// Build the graph; any id in `extra_ids` the graph never names — as a node,
    /// an edge end or a gate's issue — becomes an open Issue, because an attempt
    /// may name its endpoints only there.
    fn build(&self, tag: &str, extra_ids: &[&str]) -> PathBuf {
        let data = temp_data(tag);
        let mut g = Graph {
            issues: self
                .issues
                .iter()
                .map(|(id, status)| (id.clone(), status.clone()))
                .collect(),
            wisps: self.wisps.clone(),
            parents: self
                .parents
                .iter()
                .map(|(child, parent)| (parent.clone(), child.clone()))
                .collect(),
            extra_parents: self.extra_parents.clone(),
            blocks: self.blocks.clone(),
            waits_for: self.waits_for.clone(),
            related: self.related.clone(),
            discovered_from: self.discovered_from.clone(),
            gates: self
                .gates
                .iter()
                .map(|g| (g.id.clone(), g.state.clone(), g.gates.clone()))
                .collect(),
        };
        for id in extra_ids {
            if !graph_names(&g, id) {
                g.issues.push((id.to_string(), "open".to_string()));
            }
        }
        build_graph(&data, &g).expect("build the graph");
        data
    }
}

#[test]
fn every_cycle_attempt_has_its_expected_result() {
    let doc = doc();
    assert_eq!(doc.attempts.len(), 23, "the corpus must have 23 attempts");
    for case in &doc.attempts {
        let a = &case.attempt;
        let data = case
            .graph
            .build(&format!("attempt-{}", case.name), &[&a.from, &a.to]);
        check_attempt(&data, case);
        rebuild_from_notes(&data);
        check_attempt(&data, case);
        let _ = std::fs::remove_dir_all(&data);
    }
}

/// Run one attempt against the store and assert its expected result. Leaves
/// the store as the corpus built it, so the rebuilt pass sees the same graph.
fn check_attempt(data: &Path, case: &Attempt) {
    let a = &case.attempt;
    let got = with_store_write(data, |conn| {
        dep_add(conn, &a.from, &a.type_, &a.to, "tester", NOW)
    });
    match &case.expect {
        Expect::Word(w) if w == "ok" => {
            let edge = got.unwrap_or_else(|err| panic!("{} should be ok: {err:?}", case.name));
            if edge.changed {
                remove_edge(data, &a.from, &a.type_, &a.to);
            }
        }
        Expect::Cycle { cycle } => {
            let err = got.expect_err("a cycle is refused");
            assert_eq!(err.exit_code(), 6, "{}: {err:?}", case.name);
            assert_eq!(
                err.message(),
                dependency_cycle_message(cycle),
                "{}",
                case.name
            );
            // Forcing the edge in must make the validation sweep report the same cycle.
            let forced = force_edge(data, &a.from, &a.type_, &a.to);
            let reports = with_store_read(data, |conn| Ok(find_cycles(&precedence_edges(conn)?)))
                .expect("sweep");
            assert_eq!(reports.len(), 1, "{}: {forced:?}", case.name);
            let mut got_ids = reports[0].clone();
            got_ids.sort();
            let mut want_ids = cycle.clone();
            want_ids.sort();
            assert_eq!(got_ids, want_ids, "{}", case.name);
            remove_edge(data, &a.from, &a.type_, &a.to);
        }
        Expect::Error { error } => {
            assert_eq!(
                error, "second_parent",
                "{}: unexpected expect {error}",
                case.name
            );
            let err = got.expect_err("a second parent is refused");
            assert_eq!(err.exit_code(), 6, "{}: {err:?}", case.name);
            let existing = case.graph.parents.get(&a.to).expect("the existing parent");
            assert_eq!(
                err.message(),
                format!("{} already has parent {existing}", a.to),
                "{}",
                case.name
            );
        }
        Expect::Word(other) => panic!("{}: unexpected expect {other}", case.name),
    }
}

/// Delete `.relate/` and rebuild the sidecar from the notes, as after a git
/// merge.
fn rebuild_from_notes(data: &Path) {
    std::fs::remove_dir_all(data.join(".relate"))
        .expect("delete .relate so the store rebuilds from the notes");
    // Relate's read-only open needs an existing WAL; one empty writable open
    // rebuilds `.relate/` from the notes.
    with_store_write(data, |_| Ok(())).expect("rebuild the store from the notes");
}

/// The stored relationship label for a corpus edge type.
fn stored_label(type_: &str) -> &'static str {
    match type_ {
        "blocks" => "BLOCKS",
        "waits_for" => "WAITS_FOR",
        "parent_of" => "PARENT_OF",
        "related" => "RELATED",
        "discovered_from" => "DISCOVERED_FROM",
        other => panic!("no stored type for {other}"),
    }
}

/// Writes the edge with raw Cypher, bypassing every check (the stored direction).
fn force_edge(data: &Path, from: &str, type_: &str, to: &str) -> String {
    let label = stored_label(type_);
    let cypher =
        format!("MATCH (a:Issue {{name: $a}}), (b:Issue {{name: $b}}) CREATE (a)-[:{label}]->(b)");
    let mut params: BTreeMap<String, relate::Value> = BTreeMap::new();
    params.insert("a".to_string(), relate::Value::String(from.into()));
    params.insert("b".to_string(), relate::Value::String(to.into()));
    with_store_write(data, move |conn| {
        conn.query_with_params(&cypher, params.clone())
            .map_err(|err| Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("force the edge in");
    format!("{from} {type_} {to}")
}

/// Deletes the edge with raw Cypher, undoing an add or a forced edge so the
/// rebuilt pass starts from the graph the corpus built.
fn remove_edge(data: &Path, from: &str, type_: &str, to: &str) {
    let label = stored_label(type_);
    let cypher =
        format!("MATCH (a:Issue {{name: $a}})-[r:{label}]->(b:Issue {{name: $b}}) DELETE r");
    let mut params: BTreeMap<String, relate::Value> = BTreeMap::new();
    params.insert("a".to_string(), relate::Value::String(from.into()));
    params.insert("b".to_string(), relate::Value::String(to.into()));
    with_store_write(data, move |conn| {
        conn.query_with_params(&cypher, params.clone())
            .map_err(|err| Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("remove the edge");
}

#[test]
fn every_validation_case_has_its_expected_reports() {
    let doc = doc();
    assert_eq!(
        doc.validate.len(),
        8,
        "the corpus must have 8 validation cases"
    );
    for case in &doc.validate {
        let data = case.graph.build(&format!("validate-{}", case.name), &[]);
        check_validation(&data, case);
        rebuild_from_notes(&data);
        check_validation(&data, case);
        let _ = std::fs::remove_dir_all(&data);
    }
}

/// Assert one validation case's cycle and two-parent reports against the store.
fn check_validation(data: &Path, case: &Validate) {
    let cycles =
        with_store_read(data, |conn| Ok(find_cycles(&precedence_edges(conn)?))).expect("sweep");
    let mut want = case.cycles.clone();
    want.sort();
    assert_eq!(cycles, want, "{}", case.name);
    let parents = with_store_read(data, |conn| Ok(find_two_parents(&parent_edges(conn)?)))
        .expect("two parents");
    let mut want_parents = case.parent_errors.clone().unwrap_or_default();
    for (_, ps) in &mut want_parents {
        ps.sort();
    }
    want_parents.sort();
    assert_eq!(parents, want_parents, "{}", case.name);
}
