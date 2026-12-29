//! Per-label id shapes in validation (`docs/design/remaining-commands.md`
//! section 1): a Wisp note is accepted, and Gate, Comment and Memory notes
//! with the wrong shape are reported by label.
mod common;

use std::collections::BTreeSet;
use std::path::Path;

use common::{fresh, params, text};
use rbd_core::{validate_store, with_store_write, ConflictRecord};

const CREATED: &str = "2026-12-22T17:00:00.000Z";
const AT: &str = "2026-12-22T17:53:00.000Z";
const ACTOR: &str = "tester";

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
        let records = validate_store(conn, &data, "rbd", ACTOR, AT, &BTreeSet::new())?;
        assert!(records.is_empty(), "{records:?}");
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
        let records = validate_store(conn, &data, "rbd", ACTOR, AT, &BTreeSet::new())?;
        let bad: Vec<&ConflictRecord> = records.iter().filter(|r| r.kind == "bad_id").collect();
        let mut ids: Vec<&str> = bad.iter().map(|r| r.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            vec![
                "Comment/cmt-1234567.md",
                "Gate/gate-toolongname.md",
                "Memory/Bad Key.md",
            ],
            "{records:?}"
        );
        for record in &bad {
            let label = record.id.split_once('/').expect("a label path").0;
            assert_eq!(record.detail["label"], label, "{record:?}");
            assert!(
                record.detail["reason"]
                    .as_str()
                    .is_some_and(|reason| !reason.is_empty()),
                "the record says why the id is bad: {record:?}"
            );
        }
        Ok(())
    })
    .unwrap();
    let _ = std::fs::remove_dir_all(&data);
}
