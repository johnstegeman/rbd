//! CLI integration tests for `doctor` (step 7a, task 11):
//! `docs/design/remaining-commands.md` section 7 — the offline integrity
//! checks, read-only, driven through the built `rbd` binary against temporary
//! stores.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod common;

use common::{create_issue, issue_note_with, run_as, seed_scale_graph, Fixture, Run};
use relate::Value;

/// A timestamp used for every seeded row: the graph checks print no timestamps,
/// and fixed values keep the seeded graph identical on every run.
const AT: &str = "2026-01-01T00:00:00.000Z";

/// The checks, in the order section 7 lists them.
const CHECK_ORDER: [&str; 15] = [
    "layout",
    "ontology",
    "git_config",
    "merge_state",
    "symlinks",
    "sidecar",
    "notes",
    "links",
    "graph",
    "claims",
    "stale_claims",
    "orphans",
    "metadata",
    "locks",
    "conflicts",
];

/// A fresh store at `T/ws` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    store_with_prefix(tag, "rbd")
}

/// A fresh store at `T/ws` with an explicit prefix, initialised as `ada`.
fn store_with_prefix(tag: &str, prefix: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", prefix], "ada").ok();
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

/// The status of the check named `name` in a doctor report.
fn status(run: &Run, name: &str) -> String {
    check(run, name)["status"]
        .as_str()
        .expect("a status string")
        .to_string()
}

/// The message of the check named `name` in a doctor report.
fn message(run: &Run, name: &str) -> String {
    check(run, name)["message"]
        .as_str()
        .expect("a message string")
        .to_string()
}

/// Every check name in report order.
fn check_names(run: &Run) -> Vec<String> {
    run.json()["data"]["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .map(|check| check["check"].as_str().expect("name").to_string())
        .collect()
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

// --- the clean store ---------------------------------------------------------

#[test]
fn a_clean_store_is_all_ok_and_exits_zero() {
    let (f, cwd) = store("doctor-clean");

    let json = doctor_json(&f, &cwd, &[]);
    json.ok();
    let value = json.json();
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(check_names(&json), CHECK_ORDER);
    for name in CHECK_ORDER {
        let check = check(&json, name);
        assert_eq!(check["status"], "ok", "{check}");
        assert_eq!(check["fixed"], false, "{check}");
        assert!(
            check["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty()),
            "{check}"
        );
    }
    assert_eq!(
        value["data"]["summary"],
        serde_json::json!({"ok": 15, "warn": 0, "error": 0, "fixed": 0})
    );

    // `--fix` is only an exclusive-lock read here: nothing to repair in a
    // clean store, so the same report comes back.
    let fixable = |run: &Run, name: &str| check(run, name)["fixable"].as_bool().expect("fixable");
    for name in [
        "ontology",
        "git_config",
        "sidecar",
        "links",
        "graph",
        "claims",
    ] {
        assert!(fixable(&json, name), "{name} is fixable");
    }
    for name in [
        "layout",
        "merge_state",
        "symlinks",
        "notes",
        "stale_claims",
        "orphans",
        "metadata",
        "locks",
        "conflicts",
    ] {
        assert!(!fixable(&json, name), "{name} is not fixable");
    }
}

#[test]
fn the_text_form_prints_one_line_per_check_and_a_summary() {
    let (f, cwd) = store("doctor-text");

    let run = run_as(&f, &cwd, &["doctor"], "ada");
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(lines.len(), CHECK_ORDER.len() + 1, "{:?}", run.stdout);
    for (line, name) in lines.iter().zip(CHECK_ORDER) {
        let prefix = format!("ok {name}: ");
        assert!(
            line.starts_with(&prefix),
            "{line:?} does not start with {prefix:?}"
        );
    }
    assert_eq!(
        lines.last().copied(),
        Some("summary: 15 ok, 0 warn, 0 error, 0 fixed")
    );
}

// --- one seeded case per check -----------------------------------------------

#[test]
fn layout_data_on_the_wrong_branch_is_an_error() {
    let (f, cwd) = store("doctor-layout");
    let data = data_dir(&f);
    f.git(&data, &["checkout", "-q", "-b", "other"])
        .expect("switch the data branch");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "layout"), "error");
    assert!(
        message(&run, "layout").contains("other") && message(&run, "layout").contains("rbd-data"),
        "{:?}",
        message(&run, "layout")
    );
}

#[test]
fn ontology_with_an_older_header_is_an_error() {
    let (f, cwd) = store("doctor-ontology");
    let path = data_dir(&f).join("ontology.yaml");
    let text = std::fs::read_to_string(&path).expect("read ontology");
    assert!(text.starts_with("# rbd-ontology: 1"));
    std::fs::write(
        &path,
        text.replacen("# rbd-ontology: 1", "# rbd-ontology: 0", 1),
    )
    .expect("write older ontology");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "ontology"), "error");
    assert!(
        message(&run, "ontology").contains("ontology.yaml"),
        "{:?}",
        message(&run, "ontology")
    );
}

#[test]
fn git_config_missing_driver_is_an_error() {
    let (f, cwd) = store("doctor-git-config");
    f.git(&data_dir(&f), &["config", "--unset", "merge.rbd.driver"])
        .expect("unset the merge driver");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "git_config"), "error");
    assert!(
        message(&run, "git_config").contains("merge.rbd.driver"),
        "{:?}",
        message(&run, "git_config")
    );
}

#[test]
fn merge_state_with_merge_head_is_an_error() {
    let (f, cwd) = store("doctor-merge-state");
    std::fs::write(
        data_dir(&f).join(".git").join("MERGE_HEAD"),
        format!("{}\n", "0".repeat(40)),
    )
    .expect("write MERGE_HEAD");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "merge_state"), "error");
    assert!(
        message(&run, "merge_state").contains("rbd sync"),
        "{:?}",
        message(&run, "merge_state")
    );
}

#[test]
fn symlinks_reports_a_tracked_symlink() {
    let (f, cwd) = store("doctor-symlinks");
    let data = data_dir(&f);
    // A cache entry with mode 120000 marks the path as a symlink in the index
    // on every platform; no file system link is created.
    let blob = f
        .git(&data, &["rev-parse", "HEAD:ontology.yaml"])
        .expect("blob sha");
    f.git(
        &data,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            "120000",
            &blob,
            "Issue/evil.md",
        ],
    )
    .expect("add the symlink entry");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "symlinks"), "error");
    assert!(
        message(&run, "symlinks").contains("Issue/evil.md"),
        "{:?}",
        message(&run, "symlinks")
    );
}

#[test]
fn sidecar_missing_is_reported_and_not_rebuilt() {
    let (f, cwd) = store("doctor-sidecar");
    let sidecar = data_dir(&f).join(".relate");
    std::fs::remove_dir_all(&sidecar).expect("remove the sidecar");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "sidecar"), "error");
    assert!(
        message(&run, "sidecar").contains(".relate"),
        "{:?}",
        message(&run, "sidecar")
    );
    assert!(
        !sidecar.exists(),
        "doctor without --fix must not rebuild the .relate sidecar"
    );
}

#[test]
fn notes_reports_a_bad_id() {
    let (f, cwd) = store("doctor-notes-bad-id");
    let issue_dir = data_dir(&f).join("Issue");
    std::fs::create_dir_all(&issue_dir).expect("create the Issue directory");
    let bytes = issue_note_with("bad", AT, "ada", "Bad id", AT);
    std::fs::write(issue_dir.join("bad.md"), bytes).expect("write the bad id note");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "notes"), "error");
    assert!(
        message(&run, "notes").contains("Issue/bad.md"),
        "{:?}",
        message(&run, "notes")
    );
}

#[test]
fn a_dashed_prefix_store_is_clean_and_a_foreign_id_is_reported() {
    let (f, cwd) = store_with_prefix("doctor-dashed", "pi-rex");
    let run = doctor_json(&f, &cwd, &[]);
    run.ok();
    assert_eq!(status(&run, "notes"), "ok");
    let issue_dir = data_dir(&f).join("Issue");
    std::fs::create_dir_all(&issue_dir).expect("create the Issue directory");
    let bytes = issue_note_with("pi-8qpl", AT, "ada", "Foreign prefix", AT);
    std::fs::write(issue_dir.join("pi-8qpl.md"), bytes).expect("write the foreign-prefix note");
    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "notes"), "error");
    assert!(
        message(&run, "notes").contains("Issue/pi-8qpl.md"),
        "{:?}",
        message(&run, "notes")
    );
}

#[test]
fn notes_reports_an_unparseable_note() {
    let (f, cwd) = store("doctor-notes-unparseable");
    let issue_dir = data_dir(&f).join("Issue");
    std::fs::create_dir_all(&issue_dir).expect("create the Issue directory");
    std::fs::write(
        issue_dir.join("rbd-zzzz.md"),
        "<<<<<<< HEAD\n=======\n>>>>>>> other\n",
    )
    .expect("write the unparseable note");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "notes"), "error");
    assert!(
        message(&run, "notes").contains("rbd-zzzz.md"),
        "{:?}",
        message(&run, "notes")
    );
}

/// ADR 0023: a note whose body carries a duplicated section is a relate body
/// refusal at open, which rbd maps to `Error::Validation`; doctor classifies
/// that as a parse failure and names the note instead of reporting a generic
/// open failure.
#[test]
fn notes_names_a_note_with_a_duplicated_body_section() {
    let (f, cwd) = store("doctor-notes-dup-section");
    let issue_dir = data_dir(&f).join("Issue");
    std::fs::create_dir_all(&issue_dir).expect("create the Issue directory");
    std::fs::write(
        issue_dir.join("rbd-zzzz.md"),
        "---\ntype: Issue\ntype_property: task\nname: rbd-zzzz\n\
         title: \"Duplicated section\"\n---\n\n\
         a\n## notes\nb\n\n## notes\n\nn\n",
    )
    .expect("write the duplicated-section note");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "notes"), "error");
    let notes = message(&run, "notes");
    assert!(notes.contains("rbd-zzzz.md"), "{notes:?}");
    assert!(notes.contains("unparseable note"), "{notes:?}");
}

#[test]
fn notes_names_a_note_that_makes_the_store_open_fail() {
    let (f, cwd) = store("doctor-notes-open-fail");
    let issue_dir = data_dir(&f).join("Issue");
    std::fs::create_dir_all(&issue_dir).expect("create the Issue directory");
    std::fs::write(
        issue_dir.join("rbd-zzzz.md"),
        "---\ntype: Issue\nname: rbd-zzzz\ntitle: Broken: title\n---\n",
    )
    .expect("write the unparseable note");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "sidecar"), "error");
    assert_eq!(status(&run, "notes"), "error");
    assert!(
        message(&run, "notes").contains("Issue/rbd-zzzz.md"),
        "{:?}",
        message(&run, "notes")
    );
}

#[test]
fn notes_reports_a_bad_gate_id() {
    let (f, cwd) = store("doctor-notes-bad-gate-id");
    let gate_dir = data_dir(&f).join("Gate");
    std::fs::create_dir_all(&gate_dir).expect("create the Gate directory");
    std::fs::write(
        gate_dir.join("gate-123.md"),
        "---\ntype: Gate\nname: gate-123\n---\n",
    )
    .expect("write the bad gate note");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "notes"), "error");
    let text = message(&run, "notes");
    assert!(text.contains("bad id Gate/gate-123.md"), "{text:?}");
}

#[test]
fn notes_reports_a_case_only_collision() {
    let (f, cwd) = store("doctor-notes-case-collision");
    let issue_dir = data_dir(&f).join("Issue");
    std::fs::create_dir_all(&issue_dir).expect("create the Issue directory");
    std::fs::write(
        issue_dir.join("rbd-aaaa.md"),
        issue_note_with("rbd-aaaa", AT, "ada", "Lowercase", AT),
    )
    .expect("write the lowercase note");
    std::fs::write(
        issue_dir.join("RBD-AAAA.md"),
        issue_note_with("RBD-AAAA", AT, "ada", "Uppercase", AT),
    )
    .expect("write the uppercase note");
    let names: Vec<String> = std::fs::read_dir(&issue_dir)
        .expect("read the Issue directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    if !names.contains(&"rbd-aaaa.md".to_string()) || !names.contains(&"RBD-AAAA.md".to_string()) {
        eprintln!("skipping: this file system folds the two case variants together");
        return;
    }

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "notes"), "error");
    let text = message(&run, "notes");
    assert!(text.contains("case-only collision in Issue"), "{text:?}");
    assert!(text.contains("rbd-aaaa.md"), "{text:?}");
    assert!(text.contains("RBD-AAAA.md"), "{text:?}");
    assert!(
        !text.contains("was not loaded"),
        "a case-only pair is not also a not-loaded finding: {text:?}"
    );
}

#[test]
fn notes_reports_a_note_file_the_open_did_not_load() {
    let (f, cwd) = store("doctor-notes-not-loaded");
    let issue_dir = data_dir(&f).join("Issue");
    std::fs::create_dir_all(&issue_dir).expect("create the Issue directory");
    // Relate walks visible files only, so a hidden note is in the directory
    // listing but not among the nodes the read-only open loaded.
    std::fs::write(
        issue_dir.join(".hidden.md"),
        "---\ntype: Issue\nname: .hidden\ntitle: Hidden\n---\n",
    )
    .expect("write the hidden note");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "notes"), "error");
    let text = message(&run, "notes");
    assert!(text.contains("Issue/.hidden.md"), "{text:?}");
    assert!(text.contains("was not loaded"), "{text:?}");
}

#[test]
fn notes_warns_with_the_skip_reason_when_the_store_does_not_open() {
    let (f, cwd) = store("doctor-notes-skip");
    std::fs::remove_dir_all(data_dir(&f).join(".relate")).expect("remove the sidecar");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "sidecar"), "error");
    assert_eq!(status(&run, "notes"), "warn");
    let text = message(&run, "notes");
    assert!(
        text.contains("loaded-node comparison skipped (no sidecar)"),
        "{text:?}"
    );

    let issue_dir = data_dir(&f).join("Issue");
    std::fs::create_dir_all(&issue_dir).expect("create the Issue directory");
    std::fs::write(
        issue_dir.join("bad.md"),
        issue_note_with("bad", AT, "ada", "Bad id", AT),
    )
    .expect("write the bad id note");
    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "notes"), "error");
    let text = message(&run, "notes");
    assert!(text.contains("bad id Issue/bad.md"), "{text:?}");
    assert!(
        text.contains("loaded-node comparison skipped (no sidecar)"),
        "{text:?}"
    );
}

#[test]
fn links_reports_a_stub() {
    let (f, cwd) = store("doctor-links-stub");
    let kept = create_issue(&f, &cwd, "Kept issue", "ada");
    let stubbed = create_issue(&f, &cwd, "Stubbed issue", "ada");
    run_as(&f, &cwd, &["dep", "add", &kept, "blocks", &stubbed], "ada").ok();
    // A note that another note still links to is loaded as a stub node when
    // its own note file is gone.
    std::fs::remove_file(data_dir(&f).join("Issue").join(format!("{stubbed}.md")))
        .expect("delete the note file");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "links"), "error");
    assert!(
        message(&run, "links").contains(&stubbed),
        "{:?}",
        message(&run, "links")
    );
}

#[test]
fn links_reports_a_durable_to_wisp_edge() {
    let (f, cwd) = store("doctor-links-wisp");
    let issue = create_issue(&f, &cwd, "Durable issue", "ada");
    let wisp_run = run_as(
        &f,
        &cwd,
        &["--json", "wisp", "create", "Scratch epic"],
        "ada",
    );
    wisp_run.ok();
    let wisp = wisp_run.json()["data"]["id"]
        .as_str()
        .expect("the wisp id")
        .to_string();
    seed_cypher(
        &f,
        "MATCH (i:Issue {name: $issue}), (w:Wisp {name: $wisp}) \
         CREATE (i)-[:BLOCKS {created_at: $at, created_by: 'ada'}]->(w)",
        &[("issue", &issue), ("wisp", &wisp), ("at", AT)],
    );

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "links"), "error");
    assert!(
        message(&run, "links").contains(&wisp),
        "{:?}",
        message(&run, "links")
    );
}

#[test]
fn graph_reports_a_cycle() {
    let (f, cwd) = store("doctor-graph-cycle");
    let a = create_issue(&f, &cwd, "Cycle a", "ada");
    let b = create_issue(&f, &cwd, "Cycle b", "ada");
    seed_cypher(
        &f,
        "MATCH (a:Issue {name: $a}), (b:Issue {name: $b}) \
         CREATE (a)-[:BLOCKS {created_at: $at, created_by: 'ada'}]->(b), \
                (b)-[:BLOCKS {created_at: $at, created_by: 'ada'}]->(a)",
        &[("a", &a), ("b", &b), ("at", AT)],
    );

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "graph"), "error");
    assert!(
        message(&run, "graph").contains("cycle"),
        "{:?}",
        message(&run, "graph")
    );
}

#[test]
fn graph_reports_an_issue_with_two_parents() {
    let (f, cwd) = store("doctor-graph-two-parents");
    let p1 = create_issue(&f, &cwd, "Parent one", "ada");
    let p2 = create_issue(&f, &cwd, "Parent two", "ada");
    let child = create_issue(&f, &cwd, "The child", "ada");
    for parent in [&p1, &p2] {
        seed_cypher(
            &f,
            "MATCH (p:Issue {name: $parent}), (c:Issue {name: $child}) \
             CREATE (p)-[:PARENT_OF {created_at: $at, created_by: 'ada'}]->(c)",
            &[("parent", parent), ("child", &child), ("at", AT)],
        );
    }

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "graph"), "error");
    assert!(
        message(&run, "graph").contains(&child),
        "{:?}",
        message(&run, "graph")
    );
}

#[test]
fn claims_reports_an_inconsistent_claim() {
    let (f, cwd) = store("doctor-claims");
    let id = create_issue(&f, &cwd, "Claimed but open", "ada");
    seed_cypher(
        &f,
        "MATCH (i:Issue {name: $id}) SET i.claimed_by = 'ada', i.claimed_at = $at",
        &[("id", &id), ("at", AT)],
    );

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "claims"), "error");
    assert!(
        message(&run, "claims").contains(&id),
        "{:?}",
        message(&run, "claims")
    );
}

#[test]
fn stale_claims_warns_for_an_old_claim() {
    let (f, cwd) = store("doctor-stale-claims");
    let id = create_issue(&f, &cwd, "Old claim", "ada");
    seed_cypher(
        &f,
        "MATCH (i:Issue {name: $id}) SET i.status = 'in_progress', \
         i.claimed_by = 'ada', i.claimed_at = '2020-01-01T00:00:00.000Z'",
        &[("id", &id)],
    );

    let run = doctor_json(&f, &cwd, &[]);
    // A warning does not change the exit code.
    run.ok();
    assert_eq!(status(&run, "stale_claims"), "warn");
    assert!(
        message(&run, "stale_claims").contains(&id),
        "{:?}",
        message(&run, "stale_claims")
    );
    assert_eq!(
        run.json()["data"]["summary"],
        serde_json::json!({"ok": 14, "warn": 1, "error": 0, "fixed": 0})
    );

    // A threshold older than the claim makes it fresh again.
    let relaxed = doctor_json(&f, &cwd, &["--stale-days", "100000"]);
    relaxed.ok();
    assert_eq!(status(&relaxed, "stale_claims"), "ok");
}

#[test]
fn negative_stale_days_is_a_usage_error() {
    let (f, cwd) = store("doctor-negative-stale-days");
    // A negative threshold would make every claim stale; it is refused as a
    // usage error (exit 2) instead of reading as "all claims are old".
    let run = run_as(&f, &cwd, &["doctor", "--stale-days=-1"], "ada");
    run.failed(2);
    assert!(
        run.error_message().contains("--stale-days"),
        "{:?}",
        run.stderr
    );
}

#[test]
fn orphans_warns_for_an_orphan_comment_and_gate() {
    let (f, cwd) = store("doctor-orphans");
    seed_cypher(
        &f,
        "CREATE (c:Comment {name: 'cmt-aaaaaaaa', author: 'ada', created_at: $at, \
                          description: 'orphan comment'}) \
         CREATE (g:Gate {name: 'gate-bbbbbbbb', type: 'human', state: 'pending', \
                         created_at: $at, updated_at: $at, created_by: 'ada'})",
        &[("at", AT)],
    );

    let run = doctor_json(&f, &cwd, &[]);
    run.ok();
    assert_eq!(status(&run, "orphans"), "warn");
    assert!(
        message(&run, "orphans").contains("cmt-aaaaaaaa"),
        "{:?}",
        message(&run, "orphans")
    );
    assert!(
        message(&run, "orphans").contains("gate-bbbbbbbb"),
        "{:?}",
        message(&run, "orphans")
    );
    assert_eq!(
        run.json()["data"]["summary"],
        serde_json::json!({"ok": 14, "warn": 1, "error": 0, "fixed": 0})
    );
}

#[test]
fn leftover_lock_files_warn_when_the_sidecar_is_missing() {
    let (f, cwd) = store("doctor-locks");
    std::fs::remove_dir_all(data_dir(&f).join(".relate")).expect("remove the sidecar");
    assert!(
        data_dir(&f).join(".relate.writer").exists(),
        "relate leaves its writer lease behind"
    );

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "locks"), "warn");
    assert!(
        message(&run, "locks").contains(".relate.writer")
            || message(&run, "locks").contains(".relate.lock"),
        "{:?}",
        message(&run, "locks")
    );
}

/// Seed `count` `meta.over.<n>` string properties on one node through the
/// store. The CLI's 256-key limit stops `--set-metadata` from growing a node
/// past the cap, so a node over it is seeded the way a merge leaves it.
fn seed_metadata_keys(f: &Fixture, label: &str, id: &str, count: usize) {
    let data = data_dir(f);
    rbd_core::with_store_write(&data, |conn| {
        let mut props = relate::ValueMap::new();
        for index in 0..count {
            props.insert(
                format!("meta.over.{index:04}"),
                Value::String(format!("v{index}").into()),
            );
        }
        let mut bound = BTreeMap::new();
        bound.insert("id".to_string(), Value::String(id.to_string().into()));
        bound.insert("props".to_string(), Value::Map(Arc::new(props)));
        conn.query_with_params(
            &format!("MATCH (n:{label} {{name: $id}}) SET n += $props"),
            bound,
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("seed the metadata keys");
}

#[test]
fn doctor_warns_when_a_node_is_over_the_metadata_key_limit() {
    let (f, cwd) = store("doctor-metadata-limit");
    let issue = create_issue(&f, &cwd, "Metadata-heavy issue", "ada");
    let gate_run = run_as(&f, &cwd, &["--json", "gate", "add", &issue], "ada");
    gate_run.ok();
    let gate = gate_run.json()["data"]["id"]
        .as_str()
        .expect("the gate id")
        .to_string();

    // At the limit every node is fine: 256 keys is allowed.
    seed_metadata_keys(&f, "Issue", &issue, 256);
    let at_limit = doctor_json(&f, &cwd, &[]);
    at_limit.ok();
    assert_eq!(status(&at_limit, "metadata"), "ok");
    assert_eq!(
        message(&at_limit, "metadata"),
        "no node is over the metadata key limit"
    );

    // An issue one key over the limit is a warning, not an error.
    seed_metadata_keys(&f, "Issue", &issue, 257);
    let run = doctor_json(&f, &cwd, &[]);
    run.ok();
    let check = check(&run, "metadata");
    assert_eq!(check["status"], "warn", "{check}");
    assert_eq!(check["fixable"], false, "{check}");
    assert_eq!(check["fixed"], false, "{check}");
    assert_eq!(
        check["message"],
        format!("{issue} has 257 metadata keys (limit 256)"),
        "{check}"
    );
    assert_eq!(
        run.json()["data"]["summary"],
        serde_json::json!({"ok": 14, "warn": 1, "error": 0, "fixed": 0})
    );

    // A gate over the limit warns too, and the findings are sorted by name.
    seed_metadata_keys(&f, "Gate", &gate, 257);
    let both = doctor_json(&f, &cwd, &[]);
    both.ok();
    let mut expected = [
        format!("{issue} has 257 metadata keys (limit 256)"),
        format!("{gate} has 257 metadata keys (limit 256)"),
    ];
    expected.sort();
    assert_eq!(message(&both, "metadata"), expected.join("; "));
}

#[test]
fn conflicts_warns_for_an_unreviewed_record() {
    let (f, cwd) = store("doctor-conflicts");
    let record = serde_json::json!({
        "at": AT,
        "sync": "",
        "actor": "ada",
        "kind": "bad_id",
        "id": "Issue/bad.md",
        "field": null,
        "kept": null,
        "lost": null,
        "detail": {}
    });
    std::fs::write(store_dir(&f).join("conflicts.jsonl"), format!("{record}\n"))
        .expect("write the conflict record");

    let run = doctor_json(&f, &cwd, &[]);
    run.ok();
    assert_eq!(status(&run, "conflicts"), "warn");
    assert!(
        message(&run, "conflicts").contains("bad_id"),
        "{:?}",
        message(&run, "conflicts")
    );
    assert_eq!(
        run.json()["data"]["summary"],
        serde_json::json!({"ok": 14, "warn": 1, "error": 0, "fixed": 0})
    );
}

#[test]
fn exit_code_is_six_when_an_error_coexists_with_a_warning() {
    let (f, cwd) = store("doctor-exit-code");
    let record = serde_json::json!({
        "at": AT,
        "sync": "",
        "actor": "ada",
        "kind": "field",
        "id": "rbd-aaaa",
        "field": "title",
        "kept": "a",
        "lost": "b",
        "detail": {}
    });
    std::fs::write(store_dir(&f).join("conflicts.jsonl"), format!("{record}\n"))
        .expect("write the conflict record");
    let path = data_dir(&f).join("ontology.yaml");
    let text = std::fs::read_to_string(&path).expect("read ontology");
    std::fs::write(
        &path,
        text.replacen("# rbd-ontology: 1", "# rbd-ontology: 0", 1),
    )
    .expect("write older ontology");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "ontology"), "error");
    assert_eq!(status(&run, "conflicts"), "warn");
    assert_eq!(
        run.json()["data"]["summary"],
        serde_json::json!({"ok": 13, "warn": 1, "error": 1, "fixed": 0})
    );
}

#[test]
fn conflicts_damaged_is_an_error_and_exits_six() {
    let (f, cwd) = store("doctor-conflicts-damaged");
    std::fs::write(store_dir(&f).join("conflicts.jsonl"), "not json\n")
        .expect("write a damaged conflicts.jsonl");

    let run = doctor_json(&f, &cwd, &[]);
    run.failed(6);
    assert_eq!(status(&run, "conflicts"), "error");
    assert!(
        message(&run, "conflicts").contains("cannot read conflicts.jsonl"),
        "{:?}",
        message(&run, "conflicts")
    );
    assert_eq!(
        run.json()["data"]["summary"],
        serde_json::json!({"ok": 14, "warn": 0, "error": 1, "fixed": 0})
    );
}

#[test]
fn stale_claims_reports_a_wisp_with_an_unparseable_claimed_at() {
    let (f, cwd) = store("doctor-stale-wisp");
    let run = run_as(
        &f,
        &cwd,
        &["--json", "wisp", "create", "Stale scratch"],
        "ada",
    );
    run.ok();
    let id = run.json()["data"]["id"]
        .as_str()
        .expect("wisp id")
        .to_string();
    seed_cypher(
        &f,
        "MATCH (w:Wisp {name: $id}) SET w.status = 'in_progress', \
         w.claimed_by = 'ada', w.claimed_at = 'not-a-timestamp'",
        &[("id", &id)],
    );

    let run = doctor_json(&f, &cwd, &[]);
    run.ok();
    assert_eq!(status(&run, "claims"), "ok");
    assert_eq!(status(&run, "stale_claims"), "ok");
    assert!(
        message(&run, "stale_claims")
            .contains("1 in-progress claim(s) have an unparseable claimed_at"),
        "{:?}",
        message(&run, "stale_claims")
    );
}

#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-doctor`"]
fn perf_doctor_at_2000_issues_stays_under_2s() {
    let (f, cwd) = store("doctor-scale");
    let data_path = data_dir(&f);
    rbd_core::with_store_write(&data_path, |conn| seed_scale_graph(conn, AT))
        .expect("seed 2,000 issues and 2,500 edges");

    // Warm run: the first `doctor` warms the sidecar and the page cache.
    run_as(&f, &cwd, &["doctor"], "ada").ok();

    let started = Instant::now();
    let args = vec!["--json".to_string(), "doctor".to_string()];
    let env = [
        ("RBD_ACTOR".to_string(), "ada".to_string()),
        ("RBD_DOCTOR_TIMINGS".to_string(), "1".to_string()),
    ];
    let output = f.rbd(&args, &cwd, &f.home, &env).expect("run rbd doctor");
    let run = Run::from_output(output);
    let elapsed = started.elapsed();
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(
        data["summary"],
        serde_json::json!({"ok": 15, "warn": 0, "error": 0, "fixed": 0})
    );
    let per_check = run
        .stderr
        .lines()
        .filter(|line| line.starts_with("doctor ") && !line.starts_with("doctor checks total"))
        .count();
    assert_eq!(per_check, CHECK_ORDER.len(), "{}", run.stderr);
    assert!(
        run.stderr.contains("doctor checks total:"),
        "{}",
        run.stderr
    );
    eprintln!("{}", run.stderr.trim_end());
    eprintln!("doctor CLI total at 2,000 issues: {elapsed:?}");
    assert!(
        elapsed < Duration::from_secs(2),
        "doctor took {elapsed:?}, over the 2 s budget"
    );
}
