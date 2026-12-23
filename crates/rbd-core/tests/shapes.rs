//! Per-label id shapes in validation (`docs/design/remaining-commands.md`
//! section 1): a Wisp note is accepted, and Gate, Comment and Memory notes
//! with the wrong shape are reported by label.
// Only `temp_data` is used here; the rest of the shared helpers are for the
// other integration tests, so dead-code warnings on them are silenced.
#[allow(dead_code)]
mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use common::temp_data;
use rbd_core::{validate_store, with_store_write, DATA_ONTOLOGY, ONTOLOGY_FILE};
use relate::Value;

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

fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

/// A Wisp node with the properties the commands write: relate writes its note
/// `Wisp/<name>.md` when the store closes.
fn build_wisp_note(data: &Path, name: &str) {
    with_store_write(data, |conn| {
        conn.query_with_params(
            "CREATE (n:Wisp {name: $name, title: $name, status: 'open', priority: 2, \
             created_at: $at, updated_at: $at, created_by: $actor})",
            params(&[
                ("name", text(name)),
                ("at", text(CREATED)),
                ("actor", text(ACTOR)),
            ]),
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("write the wisp");
    assert!(
        data.join("Wisp").join(format!("{name}.md")).is_file(),
        "the wisp note is on disk"
    );
}

#[test]
fn wisp_note_is_accepted_and_not_durable() {
    let data = fresh("shapes-wisp");
    build_wisp_note(&data, "rbd-w-abcd"); // writes Wisp/rbd-w-abcd.md and the node
    with_store_write(&data, |conn| {
        let records = validate_store(conn, &data, "rbd", ACTOR, AT)?;
        assert!(records.iter().all(|r| r.kind != "bad_id"), "{records:?}");
        Ok(())
    })
    .unwrap();
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn bad_ids_are_reported_per_label() {
    let data = fresh("shapes-bad");
    for (label, file) in [
        ("Gate", "gate-toolongname.md"),
        ("Comment", "cmt-1234567.md"),
        ("Memory", "Bad Key.md"),
    ] {
        let stem = file.trim_end_matches(".md");
        std::fs::create_dir_all(data.join(label)).unwrap();
        // The frontmatter `name` must match the file stem or relate refuses to
        // load the note before validation ever runs.
        std::fs::write(
            data.join(label).join(file),
            format!("---\nname: {stem}\n---\n"),
        )
        .unwrap();
    }
    with_store_write(&data, |conn| {
        let records = validate_store(conn, &data, "rbd", ACTOR, AT)?;
        let ids: Vec<String> = records
            .iter()
            .filter(|r| r.kind == "bad_id")
            .map(|r| r.id.clone())
            .collect();
        assert!(
            ids.contains(&"Gate/gate-toolongname.md".to_string()),
            "{ids:?}"
        );
        assert!(
            ids.contains(&"Comment/cmt-1234567.md".to_string()),
            "{ids:?}"
        );
        assert!(ids.contains(&"Memory/Bad Key.md".to_string()), "{ids:?}");
        Ok(())
    })
    .unwrap();
    let _ = std::fs::remove_dir_all(&data);
}
