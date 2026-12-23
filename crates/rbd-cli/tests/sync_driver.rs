//! Step 6 CLI integration test: the git merge driver command
//! (`rbd merge-driver %O %A %B %P`, design sections 2.6 and 5).
//!
//! git runs the driver from the worktree root, so the store directory the
//! driver appends `conflicts.jsonl` to is the parent of the working directory
//! (design section 5, "%P and the working directory"). Each test therefore
//! runs the `rbd` binary in `<root>/store/data` and reads the records back
//! from `<root>/store`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use rbd_core::{conflicts_path, read_conflicts, render_note, Note, Prop};

/// The note's vault-relative path (`%P`): `Issue/rbd-7drv.md`.
const REL: &str = "Issue/rbd-7drv.md";

const CREATED_AT: &str = "2026-12-23T09:00:00.000Z";
const BASE_CLOCK: &str = "2026-12-23T10:00:00.000Z";
const OURS_CLOCK: &str = "2026-12-23T10:00:00.001Z";
const THEIRS_CLOCK: &str = "2026-12-23T10:00:00.002Z";

/// A fresh temporary root with the store directory `<root>/store`, the
/// worktree `<root>/store/data` the driver runs from, and `<root>/files` for
/// git's `%O`/`%A`/`%B` snapshots. Removed when the fixture drops.
struct Store {
    root: PathBuf,
    data: PathBuf,
    files: PathBuf,
}

impl Store {
    fn new(tag: &str) -> Store {
        let root = std::env::temp_dir().join(format!(
            "rbd-sync-driver-{tag}-{}-{}",
            std::process::id(),
            unique()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("store").join("data");
        let files = root.join("files");
        std::fs::create_dir_all(&data).expect("create the worktree directory");
        std::fs::create_dir_all(&files).expect("create the snapshot directory");
        Store { root, data, files }
    }

    /// The store directory: the parent of the working directory the driver
    /// runs in, where `conflicts.jsonl` lands.
    fn store_dir(&self) -> PathBuf {
        self.root.join("store")
    }

    /// Run `rbd merge-driver <base> <ours> <theirs> <rel>` from the worktree
    /// root (`<root>/store/data`), with `RBD_DIR` and `RBD_ACTOR` scrubbed so
    /// the fixture controls them.
    fn merge_driver(&self, snapshots: &[&Path], env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rbd"));
        cmd.arg("merge-driver")
            .args(snapshots)
            .current_dir(&self.data)
            .stdin(Stdio::null())
            .env_remove("RBD_DIR")
            .env_remove("RBD_ACTOR");
        for (key, value) in env {
            cmd.env(key, value);
        }
        cmd.output().expect("run rbd merge-driver")
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Distinguishes fixtures created in one process (tests run in parallel).
fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The canonical note relate writes for one Issue named `name` with the given
/// identity, `title` and `updated_at`, all other properties equal.
fn issue_note_with(
    name: &str,
    created_at: &str,
    created_by: &str,
    title: &str,
    updated_at: &str,
) -> Vec<u8> {
    let mut props = BTreeMap::new();
    props.insert("created_at".to_string(), Prop::Text(created_at.to_string()));
    props.insert("created_by".to_string(), Prop::Text(created_by.to_string()));
    props.insert("priority".to_string(), Prop::Int(2));
    props.insert("status".to_string(), Prop::Text("open".to_string()));
    props.insert("title".to_string(), Prop::Text(title.to_string()));
    props.insert("type".to_string(), Prop::Text("task".to_string()));
    props.insert("updated_at".to_string(), Prop::Text(updated_at.to_string()));
    let note = Note {
        label: "Issue".to_string(),
        name: name.to_string(),
        props,
        edges: BTreeMap::new(),
    };
    render_note(&note).expect("render the canonical note")
}

/// The canonical note relate writes for `rbd-7drv` with `title` and
/// `updated_at`, all other properties equal on every side.
fn issue_note(title: &str, updated_at: &str) -> Vec<u8> {
    issue_note_with("rbd-7drv", CREATED_AT, "ada", title, updated_at)
}

/// Write git's three snapshots into `dir`: base `"T0"`, ours `ours_title`,
/// theirs `theirs_title` with theirs' `updated_at` the latest. Returns
/// `(base, ours, theirs, rel)` for the driver's `%O %A %B %P`.
fn driver_files(
    dir: &Path,
    ours_title: &str,
    theirs_title: &str,
) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let base = dir.join("base.md");
    let ours = dir.join("ours.md");
    let theirs = dir.join("theirs.md");
    std::fs::write(&base, issue_note("T0", BASE_CLOCK)).expect("write the base snapshot");
    std::fs::write(&ours, issue_note(ours_title, OURS_CLOCK)).expect("write our snapshot");
    std::fs::write(&theirs, issue_note(theirs_title, THEIRS_CLOCK)).expect("write their snapshot");
    (base, ours, theirs, PathBuf::from(REL))
}

/// Wrap the `title` frontmatter line in git conflict markers, the way a
/// textual merge leaves a note it could not merge.
fn conflict_marked(bytes: &[u8]) -> Vec<u8> {
    let text = String::from_utf8(bytes.to_vec()).expect("the note is UTF-8");
    let mut out = String::new();
    let mut wrapped = false;
    for line in text.split_inclusive('\n') {
        if !wrapped && line.starts_with("title:") {
            out.push_str("<<<<<<< HEAD\n");
            out.push_str(line);
            out.push_str("=======\n");
            out.push_str("title: the other side\n");
            out.push_str(">>>>>>> rbd-data\n");
            wrapped = true;
        } else {
            out.push_str(line);
        }
    }
    assert!(wrapped, "the note has a `title` frontmatter line");
    out.into_bytes()
}

#[test]
fn a_two_sided_edit_merges_to_the_later_title_and_records_a_field_conflict() {
    let store = Store::new("merge");
    let (base, ours, theirs, rel) = driver_files(&store.files, "T1", "T2");

    let out = store.merge_driver(&[&base, &ours, &theirs, &rel], &[("RBD_ACTOR", "bob")]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        out.stdout.is_empty(),
        "the driver prints nothing on success"
    );
    assert!(
        stderr.is_empty(),
        "the driver prints nothing on success: {stderr}"
    );

    assert_eq!(
        std::fs::read(&ours).expect("read the merged note"),
        issue_note("T2", THEIRS_CLOCK),
        "the later side's title is written in relate's canonical bytes"
    );

    let records = read_conflicts(&store.store_dir()).expect("read the conflict records");
    assert_eq!(records.len(), 1, "one record: {records:?}");
    let record = &records[0];
    assert_eq!(record.kind, "field");
    assert_eq!(record.field.as_deref(), Some("title"));
    assert_eq!(record.id, "rbd-7drv");
    assert_eq!(record.kept, serde_json::json!("T2"));
    assert_eq!(record.lost, serde_json::json!("T1"));
    assert_eq!(record.sync, "");
    assert_eq!(record.actor, "bob");
    assert!(!record.at.is_empty(), "at is the merge's timestamp");
    assert_eq!(
        record.detail,
        serde_json::json!({"clocks": {"ours": OURS_CLOCK, "theirs": THEIRS_CLOCK}}),
        "the record carries both sides' note clocks"
    );
}

#[test]
fn a_note_with_conflict_markers_exits_6_and_leaves_ours_untouched() {
    let store = Store::new("markers");
    let (base, ours, theirs, rel) = driver_files(&store.files, "T1", "T2");
    let before = std::fs::read(&ours).expect("read our snapshot");
    std::fs::write(&theirs, conflict_marked(&before)).expect("write the marked note");

    let out = store.merge_driver(&[&base, &ours, &theirs, &rel], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(6), "stderr: {stderr}");
    assert!(
        stderr.contains(REL),
        "the failure names the note {REL}: {stderr}"
    );
    assert_eq!(
        std::fs::read(&ours).expect("read our snapshot"),
        before,
        "%A is byte-identical to before the failed merge"
    );
    assert!(
        !conflicts_path(&store.store_dir()).exists(),
        "a failed merge records nothing: {:?}",
        read_conflicts(&store.store_dir())
    );
}

#[test]
fn an_empty_base_is_an_add_add_and_merges() {
    let store = Store::new("add-add");
    let (_base, ours, theirs, rel) = driver_files(&store.files, "T1", "T2");

    // git passes an empty `%O` for an add/add.
    let empty = PathBuf::from("");
    let out = store.merge_driver(&[&empty, &ours, &theirs, &rel], &[("RBD_ACTOR", "bob")]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        out.stdout.is_empty(),
        "the driver prints nothing on success"
    );
    assert!(
        stderr.is_empty(),
        "the driver prints nothing on success: {stderr}"
    );
    assert_eq!(
        std::fs::read(&ours).expect("read the merged note"),
        issue_note("T2", THEIRS_CLOCK),
        "the later side's title is written in relate's canonical bytes"
    );
    let records = read_conflicts(&store.store_dir()).expect("read the conflict records");
    assert_eq!(records.len(), 1, "one record: {records:?}");
    assert_eq!(records[0].field.as_deref(), Some("title"));
    assert_eq!(records[0].kept, serde_json::json!("T2"));
    assert_eq!(records[0].lost, serde_json::json!("T1"));
}

#[test]
fn a_record_that_cannot_be_appended_exits_6_and_leaves_ours_untouched() {
    let store = Store::new("append");
    let (base, ours, theirs, rel) = driver_files(&store.files, "T1", "T2");
    let before = std::fs::read(&ours).expect("read our snapshot");
    // A directory at the record file's path makes the append fail.
    std::fs::create_dir_all(conflicts_path(&store.store_dir()))
        .expect("create a directory at the record file's path");

    let out = store.merge_driver(&[&base, &ours, &theirs, &rel], &[("RBD_ACTOR", "bob")]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(6), "stderr: {stderr}");
    assert!(
        stderr.contains(REL),
        "the failure names the note {REL}: {stderr}"
    );
    assert_eq!(
        std::fs::read(&ours).expect("read our snapshot"),
        before,
        "%A is byte-identical to before the failed merge: records go in first"
    );
}

#[test]
fn an_add_add_merge_puts_both_original_notes_in_the_id_collision_detail() {
    let store = Store::new("id-collision");
    let rel = PathBuf::from("Issue/rbd-abc.md");
    let ours = store.files.join("ours.md");
    let theirs = store.files.join("theirs.md");
    // Ours was created first and theirs was updated later: the merged note
    // keeps ours' identity and takes theirs' title, and the collision record
    // carries both snapshots as git handed them over.
    let ours_original = issue_note_with("rbd-abc", CREATED_AT, "ada", "T1", OURS_CLOCK);
    let theirs_original = issue_note_with(
        "rbd-abc",
        "2026-12-23T09:00:00.500Z",
        "grace",
        "T2",
        THEIRS_CLOCK,
    );
    std::fs::write(&ours, &ours_original).expect("write our snapshot");
    std::fs::write(&theirs, &theirs_original).expect("write their snapshot");

    // git passes an empty `%O` for an add/add.
    let empty = PathBuf::from("");
    let out = store.merge_driver(&[&empty, &ours, &theirs, &rel], &[("RBD_ACTOR", "bob")]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.is_empty(),
        "the driver prints nothing on success: {stderr}"
    );

    assert_eq!(
        std::fs::read(&ours).expect("read the merged note"),
        issue_note_with("rbd-abc", CREATED_AT, "ada", "T2", THEIRS_CLOCK),
        "the merged note keeps the earlier note's identity and the later title"
    );

    let records = read_conflicts(&store.store_dir()).expect("read the conflict records");
    let kinds: Vec<&str> = records.iter().map(|record| record.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["field", "id_collision"],
        "only the title is a field conflict: {records:?}"
    );
    let collided = &records[1];
    assert_eq!(collided.id, "rbd-abc");
    assert_eq!(collided.field, None);
    assert_eq!(collided.sync, "");
    assert_eq!(collided.actor, "bob");
    assert!(!collided.at.is_empty(), "at is the merge's timestamp");
    assert_eq!(
        collided.detail,
        serde_json::json!({
            "ours": String::from_utf8_lossy(&ours_original).to_string(),
            "theirs": String::from_utf8_lossy(&theirs_original).to_string(),
        }),
        "the detail holds both original notes in full"
    );

    // No rename and no other note is touched: the store directory holds only
    // the worktree the driver ran in and the record file.
    let mut entries: Vec<String> = std::fs::read_dir(store.store_dir())
        .expect("list the store directory")
        .map(|entry| {
            entry
                .expect("a store entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec!["conflicts.jsonl".to_string(), "data".to_string()]
    );
}

#[test]
fn a_zero_byte_base_file_is_an_add_add_too() {
    // git passes `%O` as a relative path to a zero-byte temp file for a path
    // added on both sides (measured in the two-clone add/add scenario), so the
    // driver must read an empty file as the empty base, not as an empty note.
    let store = Store::new("add-add-empty-file");
    let rel = PathBuf::from("Issue/rbd-abc.md");
    let ours = store.files.join("ours.md");
    let theirs = store.files.join("theirs.md");
    let ours_original = issue_note_with("rbd-abc", CREATED_AT, "ada", "T1", OURS_CLOCK);
    let theirs_original = issue_note_with(
        "rbd-abc",
        "2026-12-23T09:00:00.500Z",
        "grace",
        "T2",
        THEIRS_CLOCK,
    );
    std::fs::write(&ours, &ours_original).expect("write our snapshot");
    std::fs::write(&theirs, &theirs_original).expect("write their snapshot");
    // git writes the empty base in the worktree root and passes it relative.
    let empty_base = PathBuf::from(".merge_file_empty");
    std::fs::write(store.data.join(&empty_base), b"").expect("write the empty base");

    let out = store.merge_driver(
        &[&empty_base, &ours, &theirs, &rel],
        &[("RBD_ACTOR", "bob")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.is_empty(),
        "the driver prints nothing on success: {stderr}"
    );

    assert_eq!(
        std::fs::read(&ours).expect("read the merged note"),
        issue_note_with("rbd-abc", CREATED_AT, "ada", "T2", THEIRS_CLOCK),
        "the merged note keeps the earlier identity and the later title"
    );
    let records = read_conflicts(&store.store_dir()).expect("read the conflict records");
    let kinds: Vec<&str> = records.iter().map(|record| record.kind.as_str()).collect();
    assert_eq!(kinds, vec!["field", "id_collision"], "{records:?}");
    let collided = &records[1];
    assert_eq!(collided.id, "rbd-abc");
    assert_eq!(
        collided.detail,
        serde_json::json!({
            "ours": String::from_utf8_lossy(&ours_original).to_string(),
            "theirs": String::from_utf8_lossy(&theirs_original).to_string(),
        }),
        "the detail holds both original notes in full"
    );
}

/// Insert a relationship block into a note's frontmatter, just before the
/// closing fence, so relate reads it as outgoing edges.
fn with_frontmatter_block(bytes: &[u8], block: &str) -> Vec<u8> {
    let text = String::from_utf8(bytes.to_vec()).expect("the note is UTF-8");
    let mut out = String::new();
    let mut inserted = false;
    for line in text.split_inclusive('\n') {
        if !inserted && !out.is_empty() && line.trim_end() == "---" {
            out.push_str(block);
            if !block.ends_with('\n') {
                out.push('\n');
            }
            inserted = true;
        }
        out.push_str(line);
    }
    assert!(inserted, "the note has a closing frontmatter fence");
    out.into_bytes()
}

/// Replace one frontmatter line of a note with `replacement`.
fn with_frontmatter_line(bytes: &[u8], key: &str, replacement: &str) -> Vec<u8> {
    let text = String::from_utf8(bytes.to_vec()).expect("the note is UTF-8");
    let mut out = String::new();
    let mut replaced = false;
    for line in text.split_inclusive('\n') {
        if !replaced && line.starts_with(&format!("{key}:")) {
            out.push_str(replacement);
            out.push('\n');
            replaced = true;
        } else {
            out.push_str(line);
        }
    }
    assert!(replaced, "the note has a `{key}` line");
    out.into_bytes()
}

#[test]
fn a_note_with_two_same_type_edges_to_one_target_with_different_properties_exits_6() {
    let store = Store::new("duplicate-edges");
    let (base, ours, theirs, rel) = driver_files(&store.files, "T1", "T2");
    let before = std::fs::read(&ours).expect("read our snapshot");
    let theirs_bytes = std::fs::read(&theirs).expect("read their snapshot");
    let duplicate = with_frontmatter_block(
        &theirs_bytes,
        "BLOCKS:\n  - created_at: 2026-12-23T09:00:00.000Z\n    created_by: ada\n    metadata: one\n    target: \"[[Issue/rbd-other]]\"\n  - created_at: 2026-12-23T09:00:00.000Z\n    created_by: ada\n    metadata: two\n    target: \"[[Issue/rbd-other]]\"\n",
    );
    std::fs::write(&theirs, &duplicate).expect("write the duplicate-edge note");

    let out = store.merge_driver(&[&base, &ours, &theirs, &rel], &[("RBD_ACTOR", "bob")]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(6), "stderr: {stderr}");
    assert!(
        stderr.contains(REL),
        "the failure names the note {REL}: {stderr}"
    );
    assert_eq!(
        std::fs::read(&ours).expect("read our snapshot"),
        before,
        "%A is byte-identical to before the failed merge"
    );
}

#[test]
fn a_note_with_an_unsupported_property_shape_exits_6_and_leaves_ours_untouched() {
    let store = Store::new("unsupported-prop");
    let (base, ours, theirs, rel) = driver_files(&store.files, "T1", "T2");
    let before = std::fs::read(&ours).expect("read our snapshot");
    let float_priority = with_frontmatter_line(&before, "priority", "priority: 1.5");
    std::fs::write(&ours, &float_priority).expect("write the float-priority note");

    let out = store.merge_driver(&[&base, &ours, &theirs, &rel], &[("RBD_ACTOR", "bob")]);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(6), "stderr: {stderr}");
    assert!(
        stderr.contains(REL),
        "the failure names the note {REL}: {stderr}"
    );
    assert_eq!(
        std::fs::read(&ours).expect("read our snapshot"),
        float_priority,
        "%A is byte-identical to before the failed merge"
    );
}
