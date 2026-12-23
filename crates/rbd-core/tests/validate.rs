//! Store validation (design section 4) against a real store.
//!
//! Every test seeds the graph by raw Cypher and calls [`validate_store`] inside
//! the caller's write transaction, the way `rbd sync` does: before the explicit
//! checkpoint, so a node without a note file is still recognisable as a stub.
// Only `temp_data` is used here; the rest of the shared helpers are for the
// other integration tests, so dead-code warnings on them are silenced.
#[allow(dead_code)]
mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use common::temp_data;
use rbd_core::{
    render_note, validate_store, with_store_read, with_store_write, ConflictRecord, Error, Note,
    Prop, DATA_ONTOLOGY, ONTOLOGY_FILE,
};
use relate::{Connection, Value};
use serde_json::json;

const T1: &str = "2026-12-22T17:52:01.000Z";
const T2: &str = "2026-12-22T17:52:02.000Z";
const CREATED: &str = "2026-12-22T17:00:00.000Z";
const AT: &str = "2026-12-22T17:53:00.000Z";
const ACTOR: &str = "tester";

fn text(value: &str) -> Value {
    Value::String(value.into())
}

/// A fresh store directory with the committed ontology, so the notes relate
/// writes can be loaded back.
fn fresh(tag: &str) -> PathBuf {
    let data = temp_data(tag);
    std::fs::write(data.join(ONTOLOGY_FILE), DATA_ONTOLOGY).expect("write the product ontology");
    data
}

fn map(params: &[(&str, Value)]) -> BTreeMap<String, Value> {
    params
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

fn exec(conn: &mut Connection, cypher: &str, params: &[(&str, Value)]) {
    conn.query_with_params(cypher, map(params))
        .unwrap_or_else(|err| panic!("{cypher}: {err}"));
}

/// An Issue or Wisp node with the properties the commands write, seeded by
/// Cypher. `extra` adds a property, or replaces one of the defaults.
fn create_node(conn: &mut Connection, label: &str, name: &str, extra: &[(&str, Value)]) {
    let mut props: Vec<(String, Value)> = vec![
        ("name".to_string(), text(name)),
        ("title".to_string(), text(name)),
        ("status".to_string(), text("open")),
        ("priority".to_string(), Value::Int(2)),
        ("created_at".to_string(), text(CREATED)),
        ("updated_at".to_string(), text(CREATED)),
        ("created_by".to_string(), text(ACTOR)),
    ];
    for (key, value) in extra {
        match props.iter_mut().find(|(existing, _)| existing == key) {
            Some(slot) => slot.1 = value.clone(),
            None => props.push(((*key).to_string(), value.clone())),
        }
    }
    let keys: Vec<String> = props
        .iter()
        .enumerate()
        .map(|(index, (key, _))| format!("{key}: $p{index}"))
        .collect();
    let cypher = format!("CREATE (n:{label} {{{}}})", keys.join(", "));
    let params: Vec<(String, Value)> = props
        .iter()
        .enumerate()
        .map(|(index, (_, value))| (format!("p{index}"), value.clone()))
        .collect();
    let params: Vec<(&str, Value)> = params
        .iter()
        .map(|(key, value)| (key.as_str(), value.clone()))
        .collect();
    exec(conn, &cypher, &params);
}

/// A stored edge with the properties `dep add` writes, `created_at` given.
fn create_edge(
    conn: &mut Connection,
    label: &str,
    from_label: &str,
    from: &str,
    to_label: &str,
    to: &str,
    created_at: &str,
) {
    let cypher = format!(
        "MATCH (a:{from_label} {{name: $from}}), (b:{to_label} {{name: $to}}) \
         CREATE (a)-[:{label} {{created_at: $at, created_by: $actor}}]->(b)"
    );
    exec(
        conn,
        &cypher,
        &[
            ("from", text(from)),
            ("to", text(to)),
            ("at", text(created_at)),
            ("actor", text(ACTOR)),
        ],
    );
}

/// Seed the graph in its own transaction, so the notes come out canonical.
fn seed(data: &Path, mut f: impl FnMut(&mut Connection)) {
    with_store_write(data, |conn| {
        f(conn);
        Ok(())
    })
    .expect("seed the graph");
}

/// Run validation in one write transaction, as `sync` does, and return the
/// records it appended to the one it returns.
fn validate(data: &Path) -> Vec<ConflictRecord> {
    with_store_write(data, |conn| validate_store(conn, data, ACTOR, AT)).expect("validate")
}

fn query_strings(data: &Path, cypher: &str, params: &[(&str, Value)]) -> Vec<Vec<String>> {
    with_store_read(data, |conn| {
        let rows = conn
            .query_with_params(cypher, map(params))
            .map_err(|err| Error::Unexpected(err.to_string()))?;
        Ok(rows
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|value| match value {
                        Value::String(s) => s.to_string(),
                        other => format!("<{other:?}>"),
                    })
                    .collect()
            })
            .collect())
    })
    .expect("read the graph")
}

/// Every stored edge from label `from` to label `to`, as `from -TYPE-> to`,
/// sorted.
fn edges(data: &Path, from: &str, to: &str) -> Vec<String> {
    let cypher = format!("MATCH (a:{from})-[r]->(b:{to}) RETURN a.name, type(r), b.name");
    let mut out: Vec<String> = query_strings(data, &cypher, &[])
        .into_iter()
        .map(|row| format!("{} -{}-> {}", row[0], row[1], row[2]))
        .collect();
    out.sort();
    out
}

fn kinds(records: &[ConflictRecord]) -> Vec<&str> {
    records.iter().map(|r| r.kind.as_str()).collect()
}

/// What one record says about one issue, for the whole-record assertions.
fn assert_record(
    record: &ConflictRecord,
    kind: &str,
    id: &str,
    field: Option<&str>,
    kept: serde_json::Value,
    lost: serde_json::Value,
) {
    assert_eq!(record.kind, kind, "{record:?}");
    assert_eq!(record.id, id, "{record:?}");
    assert_eq!(record.field.as_deref(), field, "{record:?}");
    assert_eq!(record.kept, kept, "{record:?}");
    assert_eq!(record.lost, lost, "{record:?}");
    assert_eq!(record.actor, ACTOR, "{record:?}");
    assert_eq!(record.at, AT, "{record:?}");
    assert_eq!(record.sync, "", "the caller fills sync: {record:?}");
}

#[test]
fn a_node_without_a_note_file_is_deleted_with_its_edges() {
    let data = fresh("validate-stub");
    seed(&data, |conn| {
        create_node(conn, "Issue", "rbd-a", &[]);
    });

    // `rbd-stub` is created by Cypher only, in the same transaction as the
    // validation, so it has no note file when rule 1 looks: a stub, like the
    // node a dangling link or a deleted note leaves behind.
    let (records, nodes, edges) = with_store_write(&data, |conn| {
        create_node(conn, "Issue", "rbd-stub", &[]);
        create_edge(conn, "BLOCKS", "Issue", "rbd-a", "Issue", "rbd-stub", T1);
        let records = validate_store(conn, &data, ACTOR, AT)?;
        let count = |conn: &mut Connection, cypher: &str| -> rbd_core::Result<i64> {
            let rows = conn
                .query(cypher)
                .map_err(|err| Error::Unexpected(err.to_string()))?;
            match rows.rows.first().and_then(|row| row.first()) {
                Some(Value::Int(n)) => Ok(*n),
                other => Err(Error::Unexpected(format!("not a count: {other:?}"))),
            }
        };
        let nodes = count(conn, "MATCH (n:Issue) RETURN count(n)")?;
        let edges = count(conn, "MATCH ()-[r]->() RETURN count(r)")?;
        Ok((records, nodes, edges))
    })
    .expect("validate");

    assert_eq!(kinds(&records), vec!["stub_removed"], "{records:?}");
    assert_record(
        &records[0],
        "stub_removed",
        "rbd-stub",
        None,
        json!(null),
        json!(null),
    );
    assert_eq!(
        records[0].detail,
        json!({ "label": "Issue", "note": "Issue/rbd-stub.md" }),
        "the record names the missing note"
    );
    assert_eq!(nodes, 1, "only rbd-a is left");
    assert_eq!(edges, 0, "the stub's edge is gone with it");
    assert_eq!(
        query_strings(&data, "MATCH (n:Issue) RETURN n.name", &[]),
        vec![vec!["rbd-a".to_string()]],
        "the durable issue survives"
    );
    assert!(
        !data.join("Issue").join("rbd-stub.md").exists(),
        "validation must not leave a note for a deleted stub"
    );
    let note = std::fs::read_to_string(data.join("Issue/rbd-a.md")).expect("rbd-a's note");
    assert!(
        !note.contains("rbd-stub"),
        "the durable note holds no link to the deleted stub: {note}"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn an_edge_from_a_durable_issue_to_a_wisp_is_removed() {
    let data = fresh("validate-wisp-edge");
    seed(&data, |conn| {
        create_node(conn, "Issue", "rbd-a", &[]);
        create_node(conn, "Wisp", "rbd-w", &[]);
        create_edge(conn, "BLOCKS", "Issue", "rbd-a", "Wisp", "rbd-w", T1);
        create_edge(conn, "WAITS_FOR", "Wisp", "rbd-w", "Issue", "rbd-a", T1);
    });
    assert!(
        data.join("Wisp/rbd-w.md").is_file(),
        "a Wisp has its local note file, so it is not a stub"
    );

    let records = validate(&data);

    assert_eq!(kinds(&records), vec!["wisp_edge_removed"], "{records:?}");
    assert_record(
        &records[0],
        "wisp_edge_removed",
        "rbd-a",
        None,
        json!(null),
        json!("BLOCKS->Wisp/rbd-w"),
    );
    assert_eq!(
        records[0].detail,
        json!({ "from": "rbd-a", "type": "BLOCKS", "to": "rbd-w" })
    );
    assert!(
        edges(&data, "Issue", "Wisp").is_empty(),
        "the durable issue no longer links to the wisp"
    );
    assert_eq!(
        query_strings(&data, "MATCH (n:Wisp) RETURN n.name", &[]),
        vec![vec!["rbd-w".to_string()]],
        "the wisp keeps its note: only the durable edge goes"
    );
    assert_eq!(
        edges(&data, "Wisp", "Issue"),
        vec!["rbd-w -WAITS_FOR-> rbd-a".to_string()],
        "only durable to Wisp edges are removed"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_cycle_drops_the_latest_created_at_edge_section8() {
    let data = fresh("validate-cycle");
    seed(&data, |conn| {
        create_node(conn, "Issue", "rbd-a", &[]);
        create_node(conn, "Issue", "rbd-b", &[]);
        create_edge(conn, "BLOCKS", "Issue", "rbd-a", "Issue", "rbd-b", T1);
        create_edge(conn, "BLOCKS", "Issue", "rbd-b", "Issue", "rbd-a", T2);
    });

    let records = validate(&data);

    assert_eq!(kinds(&records), vec!["cycle_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "cycle_fixed",
        "rbd-b",
        None,
        json!(null),
        json!("BLOCKS->Issue/rbd-a"),
    );
    assert_eq!(
        records[0].detail["cycle"],
        json!(["rbd-a", "rbd-b"]),
        "the record names the cycle it broke: {:?}",
        records[0].detail
    );
    assert_eq!(
        edges(&data, "Issue", "Issue"),
        vec!["rbd-a -BLOCKS-> rbd-b".to_string()],
        "the later edge is the one dropped"
    );
    assert!(
        validate(&data).is_empty(),
        "a fixed cycle needs no second fix"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_cycle_never_drops_the_dotted_parent_edge() {
    let data = fresh("validate-cycle-dotted");
    seed(&data, |conn| {
        create_node(conn, "Issue", "rbd-a", &[]);
        create_node(conn, "Issue", "rbd-a.1", &[]);
        // The dotted parent edge is the newer one, so only its protection keeps
        // it: the block edge back to the parent is dropped instead.
        create_edge(conn, "BLOCKS", "Issue", "rbd-a.1", "Issue", "rbd-a", T1);
        create_edge(conn, "PARENT_OF", "Issue", "rbd-a", "Issue", "rbd-a.1", T2);
    });

    let records = validate(&data);

    assert_eq!(kinds(&records), vec!["cycle_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "cycle_fixed",
        "rbd-a.1",
        None,
        json!(null),
        json!("BLOCKS->Issue/rbd-a"),
    );
    assert_eq!(
        edges(&data, "Issue", "Issue"),
        vec!["rbd-a -PARENT_OF-> rbd-a.1".to_string()],
        "the dotted parent edge survives its cycle"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_cycle_across_edge_types_drops_the_stored_edge_it_names() {
    let data = fresh("validate-cycle-mixed");
    seed(&data, |conn| {
        create_node(conn, "Issue", "rbd-a", &[]);
        create_node(conn, "Issue", "rbd-b", &[]);
        // `WAITS_FOR` stores the waiter to the awaited issue, so `a` waiting
        // for `b` is the precedence edge `b` before `a`: the two edges close a
        // cycle, and the later (WAITS_FOR) edge is dropped in the direction it
        // is stored in.
        create_edge(conn, "BLOCKS", "Issue", "rbd-a", "Issue", "rbd-b", T1);
        create_edge(conn, "WAITS_FOR", "Issue", "rbd-a", "Issue", "rbd-b", T2);
    });

    let records = validate(&data);

    assert_eq!(kinds(&records), vec!["cycle_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "cycle_fixed",
        "rbd-a",
        None,
        json!(null),
        json!("WAITS_FOR->Issue/rbd-b"),
    );
    assert_eq!(
        edges(&data, "Issue", "Issue"),
        vec!["rbd-a -BLOCKS-> rbd-b".to_string()],
        "the waits_for edge is gone, the block edge stays"
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// One two-parents case: `parents` is `(parent id, created_at)`; returns the
/// records and the parent edges left in the graph.
fn two_parents_case(
    tag: &str,
    child: &str,
    parents: &[(&str, &str)],
) -> (Vec<ConflictRecord>, Vec<String>) {
    let data = fresh(tag);
    seed(&data, |conn| {
        create_node(conn, "Issue", child, &[]);
        for (parent, at) in parents {
            create_node(conn, "Issue", parent, &[]);
            create_edge(conn, "PARENT_OF", "Issue", parent, "Issue", child, at);
        }
    });
    let records = validate(&data);
    let mut left: Vec<String> = query_strings(
        &data,
        "MATCH (p:Issue)-[:PARENT_OF]->(c:Issue {name: $child}) RETURN p.name",
        &[("child", text(child))],
    )
    .into_iter()
    .map(|row| row[0].clone())
    .collect();
    left.sort();
    let _ = std::fs::remove_dir_all(&data);
    (records, left)
}

#[test]
fn two_parents_keeps_the_dotted_parent_then_the_earliest_edge() {
    // 1. The child's dotted id names its parent: that parent is kept even
    //    though the other parent's edge is the later one.
    let (records, left) = two_parents_case(
        "validate-two-parents-dotted",
        "rbd-a.1",
        &[("rbd-a", T2), ("rbd-b", T1)],
    );
    assert_eq!(kinds(&records), vec!["two_parents_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "two_parents_fixed",
        "rbd-a.1",
        None,
        json!("rbd-a"),
        json!("rbd-b"),
    );
    assert_eq!(records[0].detail, json!({ "parents": ["rbd-a", "rbd-b"] }));
    assert_eq!(left, vec!["rbd-a".to_string()]);

    // 2. No dotted id: the edge with the earliest `created_at` is kept.
    let (records, left) = two_parents_case(
        "validate-two-parents-earliest",
        "rbd-c",
        &[("rbd-y", T2), ("rbd-x", T1)],
    );
    assert_eq!(kinds(&records), vec!["two_parents_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "two_parents_fixed",
        "rbd-c",
        None,
        json!("rbd-x"),
        json!("rbd-y"),
    );
    assert_eq!(left, vec!["rbd-x".to_string()]);

    // 3. Equal `created_at`: the smaller parent id is kept.
    let (records, left) = two_parents_case(
        "validate-two-parents-tie",
        "rbd-d",
        &[("rbd-y", T1), ("rbd-x", T1)],
    );
    assert_eq!(kinds(&records), vec!["two_parents_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "two_parents_fixed",
        "rbd-d",
        None,
        json!("rbd-x"),
        json!("rbd-y"),
    );
    assert_eq!(left, vec!["rbd-x".to_string()]);
}

#[test]
fn a_claim_with_open_status_becomes_in_progress_and_back() {
    let data = fresh("validate-claim");
    seed(&data, |conn| {
        // A claim on an issue that is still open.
        create_node(
            conn,
            "Issue",
            "rbd-a",
            &[("claimed_by", text("alice")), ("claimed_at", text(T1))],
        );
        // `in_progress` with no claim.
        create_node(conn, "Issue", "rbd-b", &[("status", text("in_progress"))]);
    });

    let records = validate(&data);

    let mut by_id: Vec<&ConflictRecord> = records.iter().collect();
    by_id.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(
        kinds(&records),
        vec!["claim_normalised", "claim_normalised"],
        "{records:?}"
    );
    assert_record(
        by_id[0],
        "claim_normalised",
        "rbd-a",
        Some("status"),
        json!("in_progress"),
        json!("open"),
    );
    assert_record(
        by_id[1],
        "claim_normalised",
        "rbd-b",
        Some("status"),
        json!("open"),
        json!("in_progress"),
    );
    assert_eq!(
        query_strings(
            &data,
            "MATCH (n:Issue) RETURN n.name, n.status, n.claimed_by, n.claimed_at ORDER BY n.name",
            &[],
        ),
        vec![
            vec![
                "rbd-a".to_string(),
                "in_progress".to_string(),
                "alice".to_string(),
                T1.to_string(),
            ],
            vec![
                "rbd-b".to_string(),
                "open".to_string(),
                "<Null>".to_string(),
                "<Null>".to_string(),
            ],
        ],
        "the claim fields are untouched; only the status is normalised"
    );
    assert!(
        validate(&data).is_empty(),
        "normalised claims need no second pass"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_bad_id_is_reported_and_left_alone() {
    let data = fresh("validate-bad-id");
    let mut props = BTreeMap::new();
    props.insert("created_at".to_string(), Prop::Text(CREATED.to_string()));
    props.insert("created_by".to_string(), Prop::Text(ACTOR.to_string()));
    props.insert("priority".to_string(), Prop::Int(2));
    props.insert("status".to_string(), Prop::Text("open".to_string()));
    props.insert(
        "title".to_string(),
        Prop::Text("An id rbd never writes".to_string()),
    );
    props.insert("type".to_string(), Prop::Text("task".to_string()));
    props.insert("updated_at".to_string(), Prop::Text(CREATED.to_string()));
    let note = Note {
        label: "Issue".to_string(),
        name: "Bad_ID".to_string(),
        props,
        edges: BTreeMap::new(),
    };
    let bytes = render_note(&note).expect("render the note");
    std::fs::create_dir_all(data.join("Issue")).expect("create the label directory");
    let path = data.join("Issue").join("Bad_ID.md");
    std::fs::write(&path, &bytes).expect("write the note");

    let records = validate(&data);

    assert_eq!(kinds(&records), vec!["bad_id"], "{records:?}");
    assert_record(
        &records[0],
        "bad_id",
        "Issue/Bad_ID.md",
        None,
        json!(null),
        json!(null),
    );
    assert!(
        records[0].detail["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "the record says why the id is bad: {:?}",
        records[0].detail
    );
    assert_eq!(
        std::fs::read(&path).expect("read the note back"),
        bytes,
        "a bad id note is never rewritten"
    );
    assert_eq!(
        query_strings(&data, "MATCH (n:Issue) RETURN n.name, n.title", &[]),
        vec![vec![
            "Bad_ID".to_string(),
            "An id rbd never writes".to_string(),
        ]],
        "the node is left alone"
    );
    let _ = std::fs::remove_dir_all(&data);
}
