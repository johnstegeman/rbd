//! Canonical-form golden test (implementation spec section 10, ADR 0002).
//!
//! Relate's markdown rendering is not a documented contract: a relate upgrade
//! can change it. This test builds one fixed `Issue` note in a fresh store and
//! compares its exact bytes against `tests/golden/issue-note.md`, so a
//! rendering change is a single reviewable diff.
//!
//! It also pins the graph side of the `type` property: relate writes it to
//! frontmatter as `type_property` (the `type:` key names the label) and reads
//! it back as `i.type`. The merge driver depends on that round trip.
//!
//! Regenerate the golden file after a deliberate relate upgrade (review the
//! diff before committing it):
//!
//! ```sh
//! RBD_BLESS_GOLDEN=1 cargo test -p rbd-core --test canonical_form
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rbd_core::{open_store, OpenMode};
use relate::Value;

const ISSUE: &str = "rbd-g0ld";

fn golden_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/issue-note.md")
}

fn temp_store(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rbd-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp store dir");
    dir
}

fn text(value: &str) -> Value {
    Value::String(value.into())
}

fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

/// The first line where `expected` and `actual` differ, for a readable failure.
fn first_difference(expected: &str, actual: &str) -> String {
    let expected_lines: Vec<&str> = expected.lines().collect();
    let actual_lines: Vec<&str> = actual.lines().collect();
    let count = expected_lines.len().max(actual_lines.len());
    for index in 0..count {
        let e = expected_lines.get(index).copied();
        let a = actual_lines.get(index).copied();
        if e != a {
            return format!(
                "line {}:\n  golden: {:?}\n  actual: {:?}",
                index + 1,
                e.unwrap_or("<end of file>"),
                a.unwrap_or("<end of file>")
            );
        }
    }
    "the lines match but the bytes differ (trailing newline or line endings)".to_string()
}

#[test]
fn issue_note_bytes_match_the_golden_file() {
    let dir = temp_store("canonical-form");

    {
        let store = open_store(&dir, OpenMode::Writable).expect("open a fresh writable store");
        let mut conn = store.connect().expect("connect");

        // Targets are inserted out of order: rbd-zzz first, then rbd-aaa, and
        // the zzz edge is written first too. The golden file must show the
        // entries sorted by target.
        for name in ["rbd-zzz", "rbd-aaa"] {
            conn.query_with_params(
                "CREATE (:Issue {name: $name, status: 'open', title: $title, \
                 created_at: $at, updated_at: $at})",
                params(&[
                    ("name", text(name)),
                    ("title", text("A linked issue")),
                    ("at", text("2026-01-02T03:04:05Z")),
                ]),
            )
            .expect("create a linked issue");
        }

        conn.query_with_params(
            "CREATE (:Issue {name: $name, type: $kind, status: 'open', title: $title, \
             priority: 1, assignee: 'ada', created_at: $at, updated_at: $at, \
             description: $description, design: $design, acceptance: $acceptance, \
             notes: $notes})",
            params(&[
                ("name", text(ISSUE)),
                ("kind", text("task")),
                ("title", text("Golden note: canonical form & sorting")),
                ("at", text("2026-01-02T03:04:05Z")),
                (
                    "description",
                    text("The issue body.\n\nA second paragraph."),
                ),
                (
                    "design",
                    text("Design section first line.\nDesign second line."),
                ),
                ("acceptance", text("Acceptance criteria go here.")),
                ("notes", text("Some notes.")),
            ]),
        )
        .expect("create the golden issue");

        // Out of order on purpose: zzz is linked before aaa.
        for (target, created_by, metadata) in [
            ("rbd-zzz", "bob", "zzz edge"),
            ("rbd-aaa", "ada", "aaa edge"),
        ] {
            conn.query_with_params(
                "MATCH (a:Issue {name: $from}), (b:Issue {name: $to}) \
                 CREATE (a)-[:BLOCKS {created_at: $at, created_by: $by, metadata: $meta}]->(b)",
                params(&[
                    ("from", text(ISSUE)),
                    ("to", text(target)),
                    ("at", text("2026-01-02T03:05:00Z")),
                    ("by", text(created_by)),
                    ("meta", text(metadata)),
                ]),
            )
            .expect("create a BLOCKS edge");
        }

        drop(conn);
        store.close().expect("close the store");
    }

    let note_path = dir.join("Issue").join(format!("{ISSUE}.md"));
    let actual = std::fs::read(&note_path).unwrap_or_else(|e| {
        panic!("read {}: {e}", note_path.display());
    });
    let actual_text = String::from_utf8(actual.clone()).expect("note is UTF-8");
    let golden = golden_path();

    // The graph contract behind the note: relate renders the Issue's `type`
    // property in frontmatter as `type_property` (the `type:` key names the
    // label) and reads it back as the node's `type` property. The merge
    // driver depends on that round trip.
    let store = open_store(&dir, OpenMode::ReadOnly).expect("reopen the store read-only");
    let mut conn = store.connect().expect("connect");
    let rows = conn
        .query("MATCH (i:Issue {name: 'rbd-g0ld'}) RETURN i.type")
        .expect("read the golden issue's type property");
    assert_eq!(rows.rows.len(), 1, "the golden issue exists after reopen");
    match &rows.rows[0][0] {
        Value::String(kind) => assert_eq!(kind.as_ref(), "task"),
        other => panic!("expected a string for i.type, got {other:?}"),
    }
    drop(conn);
    store.close().expect("close the read-only store");

    if std::env::var_os("RBD_BLESS_GOLDEN").is_some() {
        std::fs::create_dir_all(golden.parent().expect("golden dir")).expect("create golden dir");
        std::fs::write(&golden, &actual).expect("write golden file");
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("blessed {}", golden.display());
        return;
    }

    let expected = std::fs::read(&golden).unwrap_or_else(|e| {
        panic!(
            "read {}: {e} (regenerate with RBD_BLESS_GOLDEN=1 cargo test -p rbd-core --test canonical_form)",
            golden.display()
        )
    });
    let expected_text = String::from_utf8(expected.clone()).expect("golden is UTF-8");

    if actual != expected {
        panic!(
            "{} differs from {}: {}\n(regenerate with RBD_BLESS_GOLDEN=1 cargo test -p rbd-core --test canonical_form)",
            note_path.display(),
            golden.display(),
            first_difference(&expected_text, &actual_text)
        );
    }
    assert!(
        actual.ends_with(b"\n"),
        "the canonical note ends with a trailing newline"
    );
    assert!(
        !actual.contains(&b'\r'),
        "the canonical note has LF line endings only"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
