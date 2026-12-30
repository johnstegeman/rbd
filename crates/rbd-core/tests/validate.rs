//! Store validation (design section 4) against a real store.
//!
//! Every test seeds the graph by raw Cypher and calls [`validate_store`] inside
//! the caller's write transaction, the way `rbd sync` does: before the explicit
//! checkpoint, so a node without a note file is still recognisable as a stub.
mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use common::{fresh, params, text};
use rbd_core::{
    add_gate_fields, doctor, init_store, render_note, validate_store, with_store_read,
    with_store_write, CheckStatus, ConflictRecord, DoctorOptions, Error, GateFields, InitOptions,
    Note, Prop,
};
use relate::{Connection, Value};
use serde_json::json;

const T1: &str = "2026-12-22T17:52:01.000Z";
const T2: &str = "2026-12-22T17:52:02.000Z";
const CREATED: &str = "2026-12-22T17:00:00.000Z";
const AT: &str = "2026-12-22T17:53:00.000Z";
const ACTOR: &str = "tester";
/// The store's issue id prefix (`config.yaml`); every Issue and Wisp id
/// starts with it.
const PREFIX: &str = "rbd";

fn exec(conn: &mut Connection, cypher: &str, pairs: &[(&str, Value)]) {
    conn.query_with_params(cypher, params(pairs))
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
    with_store_write(data, |conn| {
        validate_store(conn, data, PREFIX, ACTOR, AT, &BTreeSet::new())
    })
    .expect("validate")
}

fn query_strings(data: &Path, cypher: &str, pairs: &[(&str, Value)]) -> Vec<Vec<String>> {
    with_store_read(data, |conn| {
        let rows = conn
            .query_with_params(cypher, params(pairs))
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
        create_node(conn, "Issue", "rbd-aaaa", &[]);
    });

    // `rbd-stub` is created by Cypher only, in the same transaction as the
    // validation, so it has no note file when rule 1 looks: a stub, like the
    // node a dangling link or a deleted note leaves behind.
    let (records, nodes, edges) = with_store_write(&data, |conn| {
        create_node(conn, "Issue", "rbd-stub", &[]);
        create_edge(conn, "BLOCKS", "Issue", "rbd-aaaa", "Issue", "rbd-stub", T1);
        let records = validate_store(conn, &data, PREFIX, ACTOR, AT, &BTreeSet::new())?;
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
    assert_eq!(nodes, 1, "only rbd-aaaa is left");
    assert_eq!(edges, 0, "the stub's edge is gone with it");
    assert_eq!(
        query_strings(&data, "MATCH (n:Issue) RETURN n.name", &[]),
        vec![vec!["rbd-aaaa".to_string()]],
        "the durable issue survives"
    );
    assert!(
        !data.join("Issue").join("rbd-stub.md").exists(),
        "validation must not leave a note for a deleted stub"
    );
    let note = std::fs::read_to_string(data.join("Issue/rbd-aaaa.md")).expect("rbd-aaaa's note");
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
        create_node(conn, "Issue", "rbd-aaaa", &[]);
        create_node(conn, "Wisp", "rbd-w-abcd", &[]);
        create_edge(
            conn,
            "BLOCKS",
            "Issue",
            "rbd-aaaa",
            "Wisp",
            "rbd-w-abcd",
            T1,
        );
        create_edge(
            conn,
            "WAITS_FOR",
            "Wisp",
            "rbd-w-abcd",
            "Issue",
            "rbd-aaaa",
            T1,
        );
    });
    assert!(
        data.join("Wisp/rbd-w-abcd.md").is_file(),
        "a Wisp has its local note file, so it is not a stub"
    );

    let records = validate(&data);

    assert_eq!(kinds(&records), vec!["wisp_edge_removed"], "{records:?}");
    assert_record(
        &records[0],
        "wisp_edge_removed",
        "rbd-aaaa",
        None,
        json!(null),
        json!("BLOCKS->Wisp/rbd-w-abcd"),
    );
    assert_eq!(
        records[0].detail,
        json!({ "from": "rbd-aaaa", "type": "BLOCKS", "to": "rbd-w-abcd" })
    );
    assert!(
        edges(&data, "Issue", "Wisp").is_empty(),
        "the durable issue no longer links to the wisp"
    );
    assert_eq!(
        query_strings(&data, "MATCH (n:Wisp) RETURN n.name", &[]),
        vec![vec!["rbd-w-abcd".to_string()]],
        "the wisp keeps its note: only the durable edge goes"
    );
    assert_eq!(
        edges(&data, "Wisp", "Issue"),
        vec!["rbd-w-abcd -WAITS_FOR-> rbd-aaaa".to_string()],
        "only durable to Wisp edges are removed"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_cycle_drops_the_latest_created_at_edge_section8() {
    let data = fresh("validate-cycle");
    seed(&data, |conn| {
        create_node(conn, "Issue", "rbd-aaaa", &[]);
        create_node(conn, "Issue", "rbd-bbbb", &[]);
        create_edge(conn, "BLOCKS", "Issue", "rbd-aaaa", "Issue", "rbd-bbbb", T1);
        create_edge(conn, "BLOCKS", "Issue", "rbd-bbbb", "Issue", "rbd-aaaa", T2);
    });

    let records = validate(&data);

    assert_eq!(kinds(&records), vec!["cycle_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "cycle_fixed",
        "rbd-bbbb",
        None,
        json!(null),
        json!("BLOCKS->Issue/rbd-aaaa"),
    );
    assert_eq!(
        records[0].detail["cycle"],
        json!(["rbd-aaaa", "rbd-bbbb"]),
        "the record names the cycle it broke: {:?}",
        records[0].detail
    );
    assert_eq!(
        edges(&data, "Issue", "Issue"),
        vec!["rbd-aaaa -BLOCKS-> rbd-bbbb".to_string()],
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
        create_node(conn, "Issue", "rbd-aaaa", &[]);
        create_node(conn, "Issue", "rbd-aaaa.1", &[]);
        // The dotted parent edge is the newer one, so only its protection keeps
        // it: the block edge back to the parent is dropped instead.
        create_edge(
            conn,
            "BLOCKS",
            "Issue",
            "rbd-aaaa.1",
            "Issue",
            "rbd-aaaa",
            T1,
        );
        create_edge(
            conn,
            "PARENT_OF",
            "Issue",
            "rbd-aaaa",
            "Issue",
            "rbd-aaaa.1",
            T2,
        );
    });

    let records = validate(&data);

    assert_eq!(kinds(&records), vec!["cycle_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "cycle_fixed",
        "rbd-aaaa.1",
        None,
        json!(null),
        json!("BLOCKS->Issue/rbd-aaaa"),
    );
    assert_eq!(
        edges(&data, "Issue", "Issue"),
        vec!["rbd-aaaa -PARENT_OF-> rbd-aaaa.1".to_string()],
        "the dotted parent edge survives its cycle"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_cycle_across_edge_types_drops_the_stored_edge_it_names() {
    let data = fresh("validate-cycle-mixed");
    seed(&data, |conn| {
        create_node(conn, "Issue", "rbd-aaaa", &[]);
        create_node(conn, "Issue", "rbd-bbbb", &[]);
        // `WAITS_FOR` stores the waiter to the awaited issue, so `a` waiting
        // for `b` is the precedence edge `b` before `a`: the two edges close a
        // cycle, and the later (WAITS_FOR) edge is dropped in the direction it
        // is stored in.
        create_edge(conn, "BLOCKS", "Issue", "rbd-aaaa", "Issue", "rbd-bbbb", T1);
        create_edge(
            conn,
            "WAITS_FOR",
            "Issue",
            "rbd-aaaa",
            "Issue",
            "rbd-bbbb",
            T2,
        );
    });

    let records = validate(&data);

    assert_eq!(kinds(&records), vec!["cycle_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "cycle_fixed",
        "rbd-aaaa",
        None,
        json!(null),
        json!("WAITS_FOR->Issue/rbd-bbbb"),
    );
    assert_eq!(
        edges(&data, "Issue", "Issue"),
        vec!["rbd-aaaa -BLOCKS-> rbd-bbbb".to_string()],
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
        "rbd-aaaa.1",
        &[("rbd-aaaa", T2), ("rbd-bbbb", T1)],
    );
    assert_eq!(kinds(&records), vec!["two_parents_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "two_parents_fixed",
        "rbd-aaaa.1",
        None,
        json!("rbd-aaaa"),
        json!("rbd-bbbb"),
    );
    assert_eq!(
        records[0].detail,
        json!({ "parents": ["rbd-aaaa", "rbd-bbbb"] })
    );
    assert_eq!(left, vec!["rbd-aaaa".to_string()]);

    // 2. No dotted id: the edge with the earliest `created_at` is kept.
    let (records, left) = two_parents_case(
        "validate-two-parents-earliest",
        "rbd-cccc",
        &[("rbd-yyyy", T2), ("rbd-xxxx", T1)],
    );
    assert_eq!(kinds(&records), vec!["two_parents_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "two_parents_fixed",
        "rbd-cccc",
        None,
        json!("rbd-xxxx"),
        json!("rbd-yyyy"),
    );
    assert_eq!(left, vec!["rbd-xxxx".to_string()]);

    // 3. Equal `created_at`: the smaller parent id is kept.
    let (records, left) = two_parents_case(
        "validate-two-parents-tie",
        "rbd-dddd",
        &[("rbd-yyyy", T1), ("rbd-xxxx", T1)],
    );
    assert_eq!(kinds(&records), vec!["two_parents_fixed"], "{records:?}");
    assert_record(
        &records[0],
        "two_parents_fixed",
        "rbd-dddd",
        None,
        json!("rbd-xxxx"),
        json!("rbd-yyyy"),
    );
    assert_eq!(left, vec!["rbd-xxxx".to_string()]);
}

#[test]
fn a_claim_with_open_status_becomes_in_progress_and_back() {
    let data = fresh("validate-claim");
    seed(&data, |conn| {
        // A claim on an issue that is still open.
        create_node(
            conn,
            "Issue",
            "rbd-aaaa",
            &[("claimed_by", text("alice")), ("claimed_at", text(T1))],
        );
        // `in_progress` with no claim.
        create_node(
            conn,
            "Issue",
            "rbd-bbbb",
            &[("status", text("in_progress"))],
        );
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
        "rbd-aaaa",
        Some("status"),
        json!("in_progress"),
        json!("open"),
    );
    assert_record(
        by_id[1],
        "claim_normalised",
        "rbd-bbbb",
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
                "rbd-aaaa".to_string(),
                "in_progress".to_string(),
                "alice".to_string(),
                T1.to_string(),
            ],
            vec![
                "rbd-bbbb".to_string(),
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

#[test]
fn a_node_created_in_this_transaction_is_not_a_stub() {
    let data = fresh("validate-created-set");
    // Both nodes are created in the same transaction as the validation, the
    // way the conversion writes them: relate writes a note file only at the
    // checkpoint, so rbd-aaaa would look like a stub without the created set.
    let created: BTreeSet<(String, String)> = [("Issue".to_string(), "rbd-aaaa".to_string())]
        .into_iter()
        .collect();
    let records = with_store_write(&data, |conn| {
        create_node(conn, "Issue", "rbd-aaaa", &[]);
        create_node(conn, "Issue", "rbd-bbbb", &[]);
        validate_store(conn, &data, PREFIX, ACTOR, AT, &created)
    })
    .expect("validate");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].kind, "stub_removed");
    assert_eq!(records[0].id, "rbd-bbbb");
    let names = query_strings(&data, "MATCH (i:Issue) RETURN i.name", &[]);
    assert!(
        names.iter().flatten().any(|name| name == "rbd-aaaa"),
        "the node in the created set is kept: {names:?}"
    );
    assert!(
        !names.iter().flatten().any(|name| name == "rbd-bbbb"),
        "the other stub is removed: {names:?}"
    );
}

/// A fresh store created by `rbd init` with `prefix`: `doctor` needs the
/// whole store directory (`config.yaml`, the lock file, the git work tree and
/// the ontology), not just a seeded `data` directory.
fn prefix_store(tag: &str, prefix: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!("rbd-validate-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("create the project directory");
    let outcome = init_store(&InitOptions {
        cwd: project,
        dir_flag: None,
        env_dir: None,
        prefix: Some(prefix.to_string()),
        remote: None,
        local: true,
    })
    .unwrap_or_else(|err| panic!("init a {prefix}-prefix store: {err}"));
    (outcome.store, outcome.data)
}

/// A fresh store created by `rbd init` with prefix `bd`.
fn bd_store(tag: &str) -> (PathBuf, PathBuf) {
    prefix_store(tag, "bd")
}

/// A fresh store created by `rbd init` with prefix `pi-rex`.
fn dashed_store(tag: &str) -> (PathBuf, PathBuf) {
    prefix_store(tag, "pi-rex")
}

#[test]
fn a_three_character_hash_is_not_a_bad_id() {
    // ADR 0014: validation accepts a 3-character hash for an existing id, so a
    // converted bd id (`bd-lci`, `bd-w-lci`) is not a `bad_id` record and
    // doctor reports no error.
    let (store, data) = bd_store("three-char");
    seed(&data, |conn| {
        create_node(conn, "Issue", "bd-lci", &[]);
        create_node(conn, "Wisp", "bd-w-lci", &[]);
    });

    let records = with_store_write(&data, |conn| {
        validate_store(conn, &data, "bd", ACTOR, AT, &BTreeSet::new())
    })
    .expect("validate");
    assert!(
        records.iter().all(|record| record.kind != "bad_id"),
        "a 3-character hash is valid: {records:?}"
    );

    let report = doctor(&store, &DoctorOptions::default(), ACTOR, AT).expect("doctor runs");
    assert_eq!(report.summary.error, 0, "{report:?}");
    let notes = report
        .checks
        .iter()
        .find(|check| check.check == "notes")
        .expect("the notes check");
    assert!(
        notes.message.contains("2 of 2 note(s)"),
        "the notes check parsed both notes: {}",
        notes.message
    );
    let _ = std::fs::remove_dir_all(store.parent().expect("store root"));
}

#[test]
fn a_two_character_hash_is_still_a_bad_id() {
    let (store, data) = bd_store("two-char");
    seed(&data, |conn| {
        create_node(conn, "Issue", "bd-aa", &[]);
    });

    let records = with_store_write(&data, |conn| {
        validate_store(conn, &data, "bd", ACTOR, AT, &BTreeSet::new())
    })
    .expect("validate");
    assert_eq!(kinds(&records), vec!["bad_id"], "{records:?}");
    assert_record(
        &records[0],
        "bad_id",
        "Issue/bd-aa.md",
        None,
        json!(null),
        json!(null),
    );

    let report = doctor(&store, &DoctorOptions::default(), ACTOR, AT).expect("doctor runs");
    let notes = report
        .checks
        .iter()
        .find(|check| check.check == "notes")
        .expect("the notes check");
    assert_eq!(notes.status, rbd_core::CheckStatus::Error, "{notes:?}");
    assert!(
        notes.message.contains("Issue/bd-aa.md"),
        "the notes error names the bad id: {}",
        notes.message
    );
    let _ = std::fs::remove_dir_all(store.parent().expect("store root"));
}

#[test]
fn a_dashed_prefix_validates_issue_and_wisp_ids() {
    let (store, data) = dashed_store("dashed-valid");
    seed(&data, |conn| {
        create_node(conn, "Issue", "pi-rex-8qpl", &[]);
        create_node(conn, "Wisp", "pi-rex-w-8qpl", &[]);
    });
    let records = with_store_write(&data, |conn| {
        validate_store(conn, &data, "pi-rex", ACTOR, AT, &BTreeSet::new())
    })
    .expect("validate");
    assert!(
        records.iter().all(|record| record.kind != "bad_id"),
        "{records:?}"
    );
    assert!(records.is_empty(), "{records:?}");
    let report = doctor(&store, &DoctorOptions::default(), ACTOR, AT).expect("doctor runs");
    assert_eq!(report.summary.error, 0, "{report:?}");
    let _ = std::fs::remove_dir_all(store.parent().expect("store root"));
}

#[test]
fn a_dashed_prefix_reports_foreign_and_wrong_shape_ids() {
    let (store, data) = dashed_store("dashed-bad");
    seed(&data, |conn| {
        create_node(conn, "Issue", "pi-8qpl", &[]);
        create_node(conn, "Issue", "gate-12345678", &[]);
    });
    let records = with_store_write(&data, |conn| {
        validate_store(conn, &data, "pi-rex", ACTOR, AT, &BTreeSet::new())
    })
    .expect("validate");
    assert_eq!(kinds(&records), vec!["bad_id", "bad_id"], "{records:?}");
    let by_id = |id: &str| {
        records
            .iter()
            .find(|record| record.id == id)
            .unwrap_or_else(|| panic!("no record for {id}: {records:?}"))
    };
    assert!(
        by_id("Issue/pi-8qpl.md")
            .detail
            .to_string()
            .contains("the prefix is not the store's prefix"),
        "{:?}",
        records
    );
    assert!(
        by_id("Issue/gate-12345678.md")
            .detail
            .to_string()
            .contains("a Gate id"),
        "{:?}",
        records
    );
    let _ = std::fs::remove_dir_all(store.parent().expect("store root"));
}

#[test]
fn mixed_gate_validates_and_doctors_clean() {
    // ADR 0020: a merged gate after an id collision can hold a combination
    // `gate add` would refuse (`type: human` with a `timeout`). Validation and
    // doctor accept it as it stands; no new check rejects it.
    let (store, data) = prefix_store("mixed-gate", "rbd");
    let mut gate_id = String::new();
    seed(&data, |conn| {
        create_node(conn, "Issue", "rbd-aaaa", &[]);
        let gate = add_gate_fields(
            conn,
            "rbd-aaaa",
            Some("wait"),
            &GateFields {
                type_: "timer".to_string(),
                timeout: Some("30m".to_string()),
                await_id: None,
            },
            ACTOR,
            CREATED,
        )
        .expect("add a timer gate");
        assert_eq!(gate.timeout.as_deref(), Some("30m"));
        // The mixed gate: a `timer`'s timeout under `type: human`.
        exec(
            conn,
            "MATCH (g:Gate {name: $id}) SET g.type = 'human'",
            &[("id", text(&gate.id))],
        );
        gate_id = gate.id;
    });

    let records = validate(&data);
    assert!(
        records.is_empty(),
        "a mixed gate produces no validation record: {records:?}"
    );
    assert_eq!(
        query_strings(
            &data,
            "MATCH (g:Gate) RETURN g.name, g.type, g.timeout, g.state",
            &[],
        ),
        vec![vec![
            gate_id,
            "human".to_string(),
            "30m".to_string(),
            "pending".to_string(),
        ]],
        "the craft landed: type human with the timeout kept"
    );

    let report = doctor(&store, &DoctorOptions::default(), ACTOR, AT).expect("doctor runs");
    assert_eq!(report.summary.error, 0, "{report:?}");
    assert!(
        report
            .checks
            .iter()
            .all(|check| check.status != CheckStatus::Error),
        "no doctor check fails on a mixed gate: {report:?}"
    );
    let notes = report
        .checks
        .iter()
        .find(|check| check.check == "notes")
        .expect("the notes check");
    assert!(
        notes.message.contains("2 of 2 note(s)"),
        "the crafted gate note parsed: {}",
        notes.message
    );
    let _ = std::fs::remove_dir_all(store.parent().expect("store root"));
}
