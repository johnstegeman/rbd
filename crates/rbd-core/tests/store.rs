//! `open_store`: writable and read-only modes, the busy error and the
//! not-found error.

use std::path::PathBuf;

use rbd_core::{canonicalize, open_store, Error, OpenMode};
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
fn a_store_created_by_init_can_be_reopened_and_read_after_the_staging_rename() {
    let root = temp_store("init-rename");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("create the project dir");
    let outcome = rbd_core::init_store(&rbd_core::InitOptions {
        cwd: project.clone(),
        dir_flag: None,
        env_dir: None,
        prefix: Some("abc".to_string()),
        remote: None,
        local: true,
    })
    .expect("init creates the store");
    assert_eq!(outcome.store, canonicalize(&project.join(".rbd")));
    let data = outcome.data;
    assert_eq!(data, canonicalize(&project.join(".rbd")).join("data"));
    assert!(data.join(".git").is_dir(), "the data clone exists");

    // Open the store from its FINAL path (the staging directory was renamed),
    // create a note and checkpoint it.
    {
        let store = open_store(&data, OpenMode::Writable).expect("open writable at final path");
        let mut conn = store.connect().expect("connect");
        conn.query_with_params(
            "CREATE (:Issue {name: $name, status: 'open', title: $title})",
            [
                ("name".to_string(), text("abc-1")),
                ("title".to_string(), text("A note after init")),
            ]
            .into_iter()
            .collect(),
        )
        .expect("create issue");
        drop(conn);
        store.close().expect("close writable store");
    }
    assert!(
        data.join("Issue").join("abc-1.md").is_file(),
        "the note file is written under data/Issue/"
    );

    // Reopen the store at the same final path and read the note back.
    let store = open_store(&data, OpenMode::ReadOnly).expect("reopen read-only at final path");
    let mut conn = store.connect().expect("connect");
    let rows = conn
        .query("MATCH (i:Issue) RETURN i.name")
        .expect("read the issue");
    assert_eq!(rows.rows.len(), 1, "the note survives the reopen");
    drop(conn);
    store.close().expect("close read-only store");
    let _ = std::fs::remove_dir_all(&root);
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
