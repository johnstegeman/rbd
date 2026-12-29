//! CLI integration tests for `doctor --fix`, `doctor conflicts` and
//! `doctor --clear-conflicts --yes` (step 7a, task 12):
//! `docs/design/remaining-commands.md` section 7 — the repairs section 7
//! allows, the conflict listing and the conflict truncation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

mod common;

use common::{create_issue, run_as, Fixture, Run};
use relate::Value;

/// A timestamp used for every seeded row and conflict record.
const AT: &str = "2026-01-01T00:00:00.000Z";

/// A fresh store at `T/ws` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

/// The store directory (`T/ws/.rbd`).
fn store_dir(f: &Fixture) -> PathBuf {
    f.path("ws/.rbd")
}

/// The data work tree (`T/ws/.rbd/data`).
fn data_dir(f: &Fixture) -> PathBuf {
    store_dir(f).join("data")
}

/// Run `rbd --json doctor <args>` as `ada`.
fn doctor_json(f: &Fixture, cwd: &Path, extra: &[&str]) -> Run {
    let mut args = vec!["--json", "doctor"];
    args.extend_from_slice(extra);
    run_as(f, cwd, &args, "ada")
}

/// The check object named `name` in a doctor report.
fn check(run: &Run, name: &str) -> serde_json::Value {
    run.json()["data"]["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no checks array: {:?}", run.stdout))
        .iter()
        .find(|check| check["check"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("no {name} check in {:?}", run.stdout))
}

/// The status of the check named `name`.
fn status(run: &Run, name: &str) -> String {
    check(run, name)["status"]
        .as_str()
        .expect("a status string")
        .to_string()
}

/// The message of the check named `name`.
fn message(run: &Run, name: &str) -> String {
    check(run, name)["message"]
        .as_str()
        .expect("a message string")
        .to_string()
}

/// Whether the check named `name` was fixed by this run.
fn fixed(run: &Run, name: &str) -> bool {
    check(run, name)["fixed"].as_bool().expect("a fixed flag")
}

/// Run one Cypher statement against the store's graph, in a write transaction
/// (so the checkpoint updates the sidecar and writes the notes).
fn seed_cypher(f: &Fixture, cypher: &str, pairs: &[(&str, &str)]) {
    let data = data_dir(f);
    let params: BTreeMap<String, Value> = pairs
        .iter()
        .map(|(key, value)| (key.to_string(), Value::String((*value).into())))
        .collect();
    rbd_core::with_store_write(&data, |conn| {
        conn.query_with_params(cypher, params.clone())
            .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .unwrap_or_else(|err| panic!("seed cypher failed: {err}"));
}

/// Seed the fixable corruptions of section 7: a missing `ontology.yaml`, an
/// unregistered merge driver, a stub node, a cycle and an inconsistent claim.
fn seed_broken_store(f: &Fixture, cwd: &Path) {
    let kept = create_issue(f, cwd, "Kept issue", "ada");
    let stubbed = create_issue(f, cwd, "Stubbed issue", "ada");
    run_as(f, cwd, &["dep", "add", &kept, "blocks", &stubbed], "ada").ok();
    let a = create_issue(f, cwd, "Cycle a", "ada");
    let b = create_issue(f, cwd, "Cycle b", "ada");
    seed_cypher(
        f,
        "MATCH (a:Issue {name: $a}), (b:Issue {name: $b}) \
         CREATE (a)-[:BLOCKS {created_at: $at, created_by: 'ada'}]->(b), \
                (b)-[:BLOCKS {created_at: $at, created_by: 'ada'}]->(a)",
        &[("a", &a), ("b", &b), ("at", AT)],
    );
    let claimed = create_issue(f, cwd, "Claimed open issue", "ada");
    seed_cypher(
        f,
        "MATCH (i:Issue {name: $id}) SET i.claimed_by = 'ada', i.claimed_at = $at",
        &[("id", &claimed), ("at", AT)],
    );

    f.git(&data_dir(f), &["config", "--unset", "merge.rbd.driver"])
        .expect("unset the merge driver");
    std::fs::remove_file(data_dir(f).join("ontology.yaml")).expect("remove ontology.yaml");
    std::fs::remove_file(data_dir(f).join("Issue").join(format!("{stubbed}.md")))
        .expect("delete the stub's note file");
}

/// Every note file in the vault's `Issue/` directory, as vault-relative paths.
fn note_files(data: &Path) -> Vec<String> {
    let mut notes: Vec<String> = std::fs::read_dir(data.join("Issue"))
        .expect("read the Issue directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".md") && name != "index.md" && name != "log.md")
        .map(|name| format!("Issue/{name}"))
        .collect();
    notes.sort();
    notes
}

/// One `conflicts.jsonl` line in the section 6 shape.
fn conflict_line(
    at: &str,
    kind: &str,
    id: &str,
    field: Option<&str>,
    kept: serde_json::Value,
    lost: serde_json::Value,
    detail: serde_json::Value,
) -> String {
    serde_json::json!({
        "at": at,
        "sync": "",
        "actor": "ada",
        "kind": kind,
        "id": id,
        "field": field,
        "kept": kept,
        "lost": lost,
        "detail": detail,
    })
    .to_string()
}

#[test]
fn fix_repairs_every_fixable_check_and_appends_the_validation_records() {
    let (f, cwd) = store("doctor-fix-all");
    seed_broken_store(&f, &cwd);

    let run = doctor_json(&f, &cwd, &["--fix"]);
    run.ok();

    for name in ["ontology", "git_config", "links", "graph", "claims"] {
        assert_eq!(status(&run, name), "ok", "{name}: {:?}", check(&run, name));
        assert!(
            fixed(&run, name),
            "{name} is not marked fixed: {}",
            run.stdout
        );
    }
    assert_eq!(status(&run, "conflicts"), "warn", "{}", run.stdout);
    let summary = &run.json()["data"]["summary"];
    assert_eq!(summary["error"], 0, "{summary}");
    assert!(summary["fixed"].as_u64().expect("fixed") >= 5, "{summary}");

    let conflicts = run_as(&f, &cwd, &["--json", "doctor", "conflicts"], "ada");
    conflicts.ok();
    let records = conflicts.json()["data"]
        .as_array()
        .expect("the record array")
        .clone();
    let kinds: Vec<&str> = records
        .iter()
        .map(|record| record["kind"].as_str().expect("a kind"))
        .collect();
    assert!(kinds.contains(&"stub_removed"), "{kinds:?}");
    assert!(kinds.contains(&"cycle_fixed"), "{kinds:?}");
    assert!(kinds.contains(&"claim_normalised"), "{kinds:?}");
    for record in &records {
        assert_eq!(record["actor"], "ada", "{record}");
    }
}

#[test]
fn fix_leaves_the_data_work_tree_uncommitted_and_keeps_every_note_file() {
    let (f, cwd) = store("doctor-fix-uncommitted");
    seed_broken_store(&f, &cwd);
    let data = data_dir(&f);
    let head_before = f.git(&data, &["rev-parse", "HEAD"]).expect("head sha");
    let notes_before = note_files(&data);
    assert!(!notes_before.is_empty(), "the fixture has no notes");
    let status_before = f.git(&data, &["status", "--porcelain"]).expect("status");
    assert!(
        status_before.contains("ontology.yaml"),
        "the fixture is dirty before --fix: {status_before:?}"
    );

    doctor_json(&f, &cwd, &["--fix"]).ok();

    let head_after = f.git(&data, &["rev-parse", "HEAD"]).expect("head sha");
    assert_eq!(head_after, head_before, "doctor --fix must not commit");
    let status_after = f.git(&data, &["status", "--porcelain"]).expect("status");
    assert!(
        !status_after.trim().is_empty(),
        "doctor --fix must leave uncommitted changes in data/"
    );
    assert_ne!(
        status_after, status_before,
        "doctor --fix did not change what data/ has uncommitted"
    );
    assert!(
        data.join("ontology.yaml").is_file(),
        "doctor --fix must write the missing ontology back"
    );
    for note in &notes_before {
        assert!(
            data.join(note).is_file(),
            "{note} disappeared after doctor --fix"
        );
    }
}

#[test]
fn fix_refuses_a_newer_ontology_and_leaves_the_file_alone() {
    let (f, cwd) = store("doctor-fix-newer-ontology");
    let path = data_dir(&f).join("ontology.yaml");
    let text = std::fs::read_to_string(&path).expect("read ontology.yaml");
    let newer = text.replacen("# rbd-ontology: 1", "# rbd-ontology: 99", 1);
    assert_ne!(newer, text, "the fixture ontology has no header to bump");
    std::fs::write(&path, &newer).expect("write the newer ontology");

    let run = doctor_json(&f, &cwd, &["--fix"]);
    run.failed(6);
    assert_eq!(status(&run, "ontology"), "error");
    assert!(!fixed(&run, "ontology"));
    assert!(
        message(&run, "ontology").contains("upgrade rbd"),
        "{:?}",
        message(&run, "ontology")
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read ontology.yaml"),
        newer,
        "doctor --fix must not touch a newer ontology"
    );
}

#[test]
fn fix_rebuilds_a_missing_sidecar() {
    let (f, cwd) = store("doctor-fix-sidecar");
    let sidecar = data_dir(&f).join(".relate");
    std::fs::remove_dir_all(&sidecar).expect("remove the sidecar");
    assert!(!sidecar.exists());

    let run = doctor_json(&f, &cwd, &["--fix"]);
    run.ok();
    assert_eq!(status(&run, "sidecar"), "ok", "{}", run.stdout);
    assert!(fixed(&run, "sidecar"), "{}", run.stdout);
    assert!(
        sidecar.is_dir(),
        "doctor --fix must rebuild the .relate sidecar"
    );
}

#[test]
fn fix_deletes_and_rebuilds_a_broken_sidecar_without_touching_the_notes() {
    let (f, cwd) = store("doctor-fix-broken-sidecar");
    let data = data_dir(&f);
    std::fs::remove_file(data.join(".relate").join("manifest.json"))
        .expect("corrupt the sidecar's manifest");
    let before = common::read_tree(&data);

    let run = doctor_json(&f, &cwd, &["--fix"]);
    run.ok();
    assert_eq!(status(&run, "sidecar"), "ok", "{}", run.stdout);
    assert!(fixed(&run, "sidecar"), "{}", run.stdout);
    assert!(
        data.join(".relate").join("manifest.json").is_file(),
        "doctor --fix must rebuild a broken .relate sidecar"
    );
    assert_eq!(
        common::read_tree(&data),
        before,
        "rebuilding the sidecar must not touch a note file"
    );
}

#[test]
fn fix_on_a_clean_store_changes_nothing() {
    let (f, cwd) = store("doctor-fix-clean");
    let data = data_dir(&f);
    let before = common::read_tree(&data);

    let run = doctor_json(&f, &cwd, &["--fix"]);
    run.ok();
    assert_eq!(
        run.json()["data"]["summary"],
        serde_json::json!({"ok": 15, "warn": 0, "error": 0, "fixed": 0}),
        "{}",
        run.stdout
    );
    assert_eq!(
        common::read_tree(&data),
        before,
        "doctor --fix changed a clean work tree"
    );
    let conflicts = run_as(&f, &cwd, &["--json", "doctor", "conflicts"], "ada");
    conflicts.ok();
    assert!(conflicts.json()["data"]
        .as_array()
        .expect("the record array")
        .is_empty());
}

#[test]
fn conflicts_lists_records_oldest_first_in_text_and_json() {
    let (f, cwd) = store("doctor-conflicts-list");
    let older = conflict_line(
        "2026-01-01T00:00:00.000Z",
        "stub_removed",
        "rbd-aaaa",
        None,
        serde_json::json!(null),
        serde_json::json!(null),
        serde_json::json!({"label": "Issue", "note": "Issue/rbd-aaaa.md"}),
    );
    let newer = conflict_line(
        "2026-01-02T00:00:00.000Z",
        "field",
        "rbd-bbbb",
        Some("title"),
        serde_json::json!("ours"),
        serde_json::json!("theirs"),
        serde_json::json!({}),
    );
    std::fs::write(
        store_dir(&f).join("conflicts.jsonl"),
        format!("{older}\n{newer}\n"),
    )
    .expect("seed conflicts.jsonl");

    let json = run_as(&f, &cwd, &["--json", "doctor", "conflicts"], "ada");
    json.ok();
    let records = json.json()["data"]
        .as_array()
        .expect("the record array")
        .clone();
    assert_eq!(records.len(), 2, "{records:?}");
    assert_eq!(records[0]["at"], "2026-01-01T00:00:00.000Z");
    assert_eq!(records[0]["kind"], "stub_removed");
    assert_eq!(records[1]["at"], "2026-01-02T00:00:00.000Z");
    assert_eq!(records[1]["kind"], "field");
    assert_eq!(records[1]["field"], "title");

    let text = run_as(&f, &cwd, &["doctor", "conflicts"], "ada");
    text.ok();
    let lines: Vec<&str> = text.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{:?}", text.stdout);
    assert!(
        lines[0].starts_with("2026-01-01T00:00:00.000Z stub_removed rbd-aaaa"),
        "{:?}",
        lines[0]
    );
    assert!(
        lines[1].starts_with("2026-01-02T00:00:00.000Z field rbd-bbbb"),
        "{:?}",
        lines[1]
    );
}

#[test]
fn clear_conflicts_without_yes_is_a_usage_error() {
    let (f, cwd) = store("doctor-clear-no-yes");
    let path = store_dir(&f).join("conflicts.jsonl");
    let record = conflict_line(
        AT,
        "stub_removed",
        "rbd-aaaa",
        None,
        serde_json::json!(null),
        serde_json::json!(null),
        serde_json::json!({"label": "Issue", "note": "Issue/rbd-aaaa.md"}),
    );
    std::fs::write(&path, format!("{record}\n")).expect("seed conflicts.jsonl");

    let run = run_as(&f, &cwd, &["doctor", "--clear-conflicts"], "ada");
    run.failed(2);
    assert!(run.error_message().contains("--yes"), "{:?}", run.stderr);
    assert_eq!(
        std::fs::read_to_string(&path).expect("read conflicts.jsonl"),
        format!("{record}\n"),
        "a refused clear must leave the records alone"
    );
}

#[test]
fn clear_conflicts_with_yes_prints_the_count_and_leaves_an_empty_file() {
    let (f, cwd) = store("doctor-clear-yes");
    let path = store_dir(&f).join("conflicts.jsonl");
    let first = conflict_line(
        "2026-01-01T00:00:00.000Z",
        "stub_removed",
        "rbd-aaaa",
        None,
        serde_json::json!(null),
        serde_json::json!(null),
        serde_json::json!({"label": "Issue", "note": "Issue/rbd-aaaa.md"}),
    );
    let second = conflict_line(
        "2026-01-02T00:00:00.000Z",
        "field",
        "rbd-bbbb",
        Some("title"),
        serde_json::json!("ours"),
        serde_json::json!("theirs"),
        serde_json::json!({}),
    );
    std::fs::write(&path, format!("{first}\n{second}\n")).expect("seed conflicts.jsonl");

    let run = run_as(&f, &cwd, &["doctor", "--clear-conflicts", "--yes"], "ada");
    run.ok();
    assert_eq!(
        run.stdout.trim(),
        "cleared 2 conflict record(s)",
        "{:?}",
        run.stdout
    );
    assert!(path.is_file(), "conflicts.jsonl must still exist");
    assert_eq!(
        std::fs::read(&path).expect("read conflicts.jsonl"),
        b"",
        "conflicts.jsonl must be empty after --clear-conflicts --yes"
    );
    let listed = run_as(&f, &cwd, &["--json", "doctor", "conflicts"], "ada");
    listed.ok();
    assert!(listed.json()["data"]
        .as_array()
        .expect("the record array")
        .is_empty());

    // The JSON form reports the removed count too.
    std::fs::write(&path, format!("{first}\n")).expect("seed one record");
    let cleared = run_as(
        &f,
        &cwd,
        &["--json", "doctor", "--clear-conflicts", "--yes"],
        "ada",
    );
    cleared.ok();
    assert_eq!(cleared.json()["data"], 1, "{}", cleared.stdout);
    assert_eq!(std::fs::read(&path).expect("read conflicts.jsonl"), b"");
}

#[test]
fn clear_conflicts_clears_a_damaged_record_file() {
    let (f, cwd) = store("doctor-clear-damaged");
    let path = store_dir(&f).join("conflicts.jsonl");
    std::fs::write(&path, "not a conflict record\n\n{\"partial\":\n")
        .expect("seed a damaged conflicts.jsonl");

    let run = run_as(&f, &cwd, &["doctor", "--clear-conflicts", "--yes"], "ada");
    run.ok();
    assert_eq!(
        run.stdout.trim(),
        "cleared 2 conflict record(s)",
        "{:?}",
        run.stdout
    );
    assert_eq!(std::fs::read(&path).expect("read conflicts.jsonl"), b"");
}

#[test]
fn conflicts_and_clear_conflicts_together_is_a_usage_error() {
    let (f, cwd) = store("doctor-conflicts-clear-combo");
    let path = store_dir(&f).join("conflicts.jsonl");
    let record = conflict_line(
        AT,
        "stub_removed",
        "rbd-aaaa",
        None,
        serde_json::json!(null),
        serde_json::json!(null),
        serde_json::json!({"label": "Issue", "note": "Issue/rbd-aaaa.md"}),
    );
    std::fs::write(&path, format!("{record}\n")).expect("seed conflicts.jsonl");
    // Clap rejects the trailing flag on the subcommand; the parent-flag order
    // reaches the command's own usage refusal. Both are exit 2 and clear
    // nothing.
    let trailing = run_as(
        &f,
        &cwd,
        &["doctor", "conflicts", "--clear-conflicts", "--yes"],
        "ada",
    );
    trailing.failed(2);
    assert!(
        trailing.error_message().contains("--clear-conflicts"),
        "{:?}",
        trailing.stderr
    );
    let leading = run_as(
        &f,
        &cwd,
        &["doctor", "--clear-conflicts", "--yes", "conflicts"],
        "ada",
    );
    leading.failed(2);
    assert!(
        leading.error_message().contains("cannot be combined"),
        "{:?}",
        leading.stderr
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read conflicts.jsonl"),
        format!("{record}\n"),
        "a refused clear must leave the records alone"
    );
}

#[test]
fn fix_and_clear_conflicts_together_is_a_usage_error() {
    let (f, cwd) = store("doctor-fix-clear-combo");
    let path = store_dir(&f).join("conflicts.jsonl");
    let record = conflict_line(
        AT,
        "stub_removed",
        "rbd-aaaa",
        None,
        serde_json::json!(null),
        serde_json::json!(null),
        serde_json::json!({"label": "Issue", "note": "Issue/rbd-aaaa.md"}),
    );
    std::fs::write(&path, format!("{record}\n")).expect("seed conflicts.jsonl");

    // `--clear-conflicts` repairs nothing, so `--fix` cannot come with it: the
    // combination is refused instead of silently ignoring `--fix`.
    let run = run_as(
        &f,
        &cwd,
        &["doctor", "--fix", "--clear-conflicts", "--yes"],
        "ada",
    );
    run.failed(2);
    assert!(
        run.error_message().contains("cannot be combined"),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read conflicts.jsonl"),
        format!("{record}\n"),
        "a refused clear must leave the records alone"
    );
}

#[test]
fn clear_conflicts_refuses_while_a_sync_merge_is_unfinished() {
    let (f, cwd) = store("doctor-clear-merge-head");
    let path = store_dir(&f).join("conflicts.jsonl");
    let record = conflict_line(
        AT,
        "stub_removed",
        "rbd-aaaa",
        None,
        serde_json::json!(null),
        serde_json::json!(null),
        serde_json::json!({"label": "Issue", "note": "Issue/rbd-aaaa.md"}),
    );
    std::fs::write(&path, format!("{record}\n")).expect("seed conflicts.jsonl");
    std::fs::write(
        data_dir(&f).join(".git").join("MERGE_HEAD"),
        format!("{}\n", "0".repeat(40)),
    )
    .expect("write MERGE_HEAD");

    // Truncating conflicts.jsonl is a write, so it refuses with exit 6 while a
    // sync merge is unfinished, like every other write.
    let run = run_as(&f, &cwd, &["doctor", "--clear-conflicts", "--yes"], "ada");
    run.failed(6);
    assert!(
        run.error_message().contains("sync merge is unfinished"),
        "{:?}",
        run.stderr
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read conflicts.jsonl"),
        format!("{record}\n"),
        "a refused clear must leave the records alone"
    );
}

#[test]
fn clear_conflicts_clears_a_non_utf8_record_file() {
    let (f, cwd) = store("doctor-clear-non-utf8");
    let path = store_dir(&f).join("conflicts.jsonl");
    std::fs::write(&path, [b'a', 0xff, b'\n', 0xfe, 0xff, b'\n'])
        .expect("seed a non-UTF-8 conflicts.jsonl");

    let run = run_as(&f, &cwd, &["doctor", "--clear-conflicts", "--yes"], "ada");
    run.ok();
    assert_eq!(
        run.stdout.trim(),
        "cleared 2 conflict record(s)",
        "{:?}",
        run.stdout
    );
    assert_eq!(std::fs::read(&path).expect("read conflicts.jsonl"), b"");
}
