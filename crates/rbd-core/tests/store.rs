//! `open_store`: writable and read-only modes, the busy error and the
//! not-found error.

use std::path::PathBuf;

use rbd_core::{open_store, Error, OpenMode};
use relate::Value;

fn temp_store(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rbd-store-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp store dir");
    dir
}

fn text(value: &str) -> Value {
    Value::String(value.into())
}

#[test]
fn writable_store_writes_notes_on_close_and_read_only_sees_them() {
    let dir = temp_store("read-only");
    {
        let store = open_store(&dir, OpenMode::Writable).expect("open writable");
        let mut conn = store.connect().expect("connect");
        conn.query_with_params(
            "CREATE (:Issue {name: $name, status: 'open', title: $title})",
            [
                ("name".to_string(), text("rbd-a1b2")),
                ("title".to_string(), text("An issue")),
            ]
            .into_iter()
            .collect(),
        )
        .expect("create issue");
        drop(conn);
        store.close().expect("close writable store");
    }
    assert!(
        dir.join("Issue").join("rbd-a1b2.md").is_file(),
        "the note is written at close"
    );

    let store = open_store(&dir, OpenMode::ReadOnly).expect("open read-only");
    let mut conn = store.connect().expect("connect");
    let rows = conn
        .query("MATCH (i:Issue) RETURN i.name")
        .expect("read the issue");
    assert_eq!(rows.rows.len(), 1);
    let refused = conn.query("CREATE (:Issue {name: 'rbd-c3d4'})");
    assert!(refused.is_err(), "a read-only open refuses mutations");
    drop(conn);
    store.close().expect("close read-only store");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_second_writable_open_is_busy() {
    let dir = temp_store("busy");
    let first = open_store(&dir, OpenMode::Writable).expect("open the first writable store");
    let second = open_store(&dir, OpenMode::Writable);
    match second {
        Err(Error::Busy(_)) => {}
        Err(other) => panic!("expected Error::Busy, got {other:?}"),
        Ok(_) => panic!("a second writable open must not succeed"),
    }
    first.close().expect("close the first store");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_read_only_open_of_a_missing_store_is_not_found() {
    let dir = temp_store("missing").join("absent");
    match open_store(&dir, OpenMode::ReadOnly) {
        Err(Error::NotFound(_)) => {}
        Err(other) => panic!("expected Error::NotFound, got {other:?}"),
        Ok(_) => panic!("a read-only open must not create a store"),
    }
    assert!(!dir.exists(), "the refused open created nothing");
    let _ = std::fs::remove_dir_all(dir.parent().expect("parent"));
}
