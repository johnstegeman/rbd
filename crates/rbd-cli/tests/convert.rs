//! CLI integration tests for `rbd convert-from-bd` (plan task 10): the command,
//! the text report, the exit codes, the `--report` file and the two-clone sync
//! (`docs/design/convert-from-bd.md` sections 1, 8 and 9). Every test drives
//! the built `rbd` binary against temporary stores created with
//! `rbd init --prefix bd`, and the authoritative bd export fixture in
//! `tests/fixtures/convert-from-bd/`.

mod common;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use common::{
    env_pairs, gate_list, list_all, read_tree, run_as, sync_ok, two_clones_with_prefix, Fixture,
    Run, ACTOR_A, ACTOR_B,
};
use rbd_core::read_conflicts;
use serde_json::{json, Value};

/// The path of one checked-in fixture export.
fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/convert-from-bd")
        .join(name)
}

/// The fixture export as a CLI argument.
fn fixture_arg(name: &str) -> String {
    fixture_path(name).display().to_string()
}

/// The `tests/fixtures/convert-from-bd/bd-export.jsonl` argument.
fn bd_fixture() -> String {
    fixture_arg("bd-export.jsonl")
}

/// A fresh project at `T/ws` with a store created by `rbd init --local
/// --prefix bd` as `ada`; returns the fixture and the directory `rbd` runs in.
fn store_with_prefix(tag: &str, prefix: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", prefix], ACTOR_A).ok();
    (f, cwd)
}

/// A fresh store with the `bd` prefix: the prefix the fixture's ids carry.
fn store(tag: &str) -> (Fixture, PathBuf) {
    store_with_prefix(tag, "bd")
}

/// The store's data directory (relate's markdown vault) inside `T/ws`.
fn data_dir(f: &Fixture) -> PathBuf {
    f.path("ws/.rbd/data")
}

/// The `--report` argument and path for one test: a file under `T` that does
/// not exist yet.
fn report_path(f: &Fixture, rel: &str) -> (PathBuf, String) {
    let path = f.path(rel);
    let arg = path.display().to_string();
    (path, arg)
}

/// Run `rbd <args>` in `cwd` as `actor` with `input` piped to its stdin.
fn run_with_stdin(f: &Fixture, cwd: &Path, args: &[&str], actor: &str, input: &str) -> Run {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let env = env_pairs(&[("RBD_ACTOR", actor)]);
    let mut child = f
        .rbd_command(&args, cwd, &f.home, &env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rbd");
    child
        .stdin
        .as_mut()
        .expect("a stdin handle")
        .write_all(input.as_bytes())
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait for rbd");
    Run::from_output(output)
}

/// The last JSON value printed on stdout: a failure after the report was
/// printed (a failed `--report` write) leaves the report envelope first and
/// the failure envelope last.
fn last_json_line(run: &Run) -> Value {
    let line = run
        .stdout
        .lines()
        .last()
        .unwrap_or_else(|| panic!("no stdout: {:?}", run.stdout));
    serde_json::from_str(line)
        .unwrap_or_else(|err| panic!("the last stdout line is not JSON ({err}): {line:?}"))
}

#[test]
fn converts_the_fixture_and_exports_it_back() {
    let (f, cwd) = store("convert-fixture");
    let fixture = bd_fixture();
    let run = run_as(&f, &cwd, &["convert-from-bd", "--from", &fixture], ACTOR_A);
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines.last().copied(),
        Some("converted; run rbd sync to publish"),
        "{:?}",
        run.stdout
    );
    assert!(
        lines.contains(&"mode: convert"),
        "the text report names the mode: {:?}",
        run.stdout
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("source: file records=46 ")),
        "the report counts the records read: {:?}",
        run.stdout
    );

    // `rbd export --include-wisps` carries the fixture's issues, gates,
    // comments, memories and wisps.
    let exported = run_as(&f, &cwd, &["export", "--include-wisps"], ACTOR_A);
    exported.ok();
    let values: Vec<Value> = exported
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("an export line is JSON"))
        .collect();
    let of_kind = |kind: &str| -> Vec<&Value> {
        values
            .iter()
            .filter(|value| value["kind"] == kind)
            .collect()
    };

    let issues = of_kind("issue");
    assert_eq!(issues.len(), 31, "the fixture's issues");
    let issue_ids: Vec<&str> = issues
        .iter()
        .map(|issue| issue["id"].as_str().expect("issue id"))
        .collect();
    for id in ["bd-aaaa", "bd-gggg", "bd-plx.1", "bd-nott"] {
        assert!(issue_ids.contains(&id), "issue {id} in {issue_ids:?}");
    }

    let gates = of_kind("gate");
    assert_eq!(gates.len(), 7, "one gate per (gate, gated issue) pair");
    let gate_type = |issue: &str| -> &str {
        gates
            .iter()
            .find(|gate| gate["issue"] == issue)
            .unwrap_or_else(|| panic!("the gate on {issue}"))["type"]
            .as_str()
            .expect("gate type")
    };
    assert_eq!(gate_type("bd-gat1"), "human");
    assert_eq!(gate_type("bd-gat2"), "gh:pr");
    assert_eq!(gate_type("bd-gat3"), "gh:pr");
    assert_eq!(gate_type("bd-gat4"), "gh:run");
    assert_eq!(gate_type("bd-gat5"), "timer");
    // The mail gate has no rbd type: it degrades to a human gate.
    assert_eq!(gate_type("bd-gat6"), "human");
    assert_eq!(gate_type("bd-gat7"), "human");
    let passed: Vec<&&Value> = gates
        .iter()
        .filter(|gate| gate["state"] == "passed")
        .collect();
    assert_eq!(passed.len(), 1, "{gates:?}");
    assert_eq!(passed[0]["issue"], "bd-gat7");

    let comments = of_kind("comment");
    assert_eq!(comments.len(), 1, "{comments:?}");
    assert_eq!(comments[0]["text"], "Fixed it");
    assert_eq!(comments[0]["issue"], "bd-gggg");

    let memories = of_kind("memory");
    let keys: Vec<&str> = memories
        .iter()
        .map(|memory| memory["key"].as_str().expect("memory key"))
        .collect();
    assert_eq!(
        keys,
        vec!["a-fact-with-a-key-longer-than-sixty", "bd-scratch-note"]
    );

    let wisps = of_kind("wisp");
    assert_eq!(wisps.len(), 1, "{wisps:?}");
    assert_eq!(wisps[0]["labels"], json!(["bd-id:bd-wisp-abc1"]));

    // A converted store passes `doctor`.
    run_as(&f, &cwd, &["doctor"], ACTOR_A).ok();
}

#[test]
fn a_second_run_reports_existing_and_changes_nothing() {
    let (f, cwd) = store("convert-rerun");
    let fixture = bd_fixture();
    let first = run_as(
        &f,
        &cwd,
        &["--json", "convert-from-bd", "--from", &fixture],
        ACTOR_A,
    );
    first.ok();
    let first_report = first.json()["data"].clone();
    let before = read_tree(&data_dir(&f));

    let second = run_as(
        &f,
        &cwd,
        &["--json", "convert-from-bd", "--from", &fixture],
        ACTOR_A,
    );
    second.ok();
    let report = second.json()["data"].clone();

    assert_eq!(
        read_tree(&data_dir(&f)),
        before,
        "a second run leaves every file in the data directory byte-identical"
    );
    assert_eq!(
        report["created"],
        json!({
            "issues": 0,
            "wisps": 0,
            "gates": 0,
            "comments": 0,
            "memories": 0,
            "molecules": 0,
            "molecule_steps": 0,
            "edges": {
                "BLOCKS": 0,
                "WAITS_FOR": 0,
                "PARENT_OF": 0,
                "RELATED": 0,
                "DISCOVERED_FROM": 0
            }
        }),
        "a second run creates nothing"
    );
    for key in ["issues", "wisps", "gates", "comments", "memories"] {
        assert_eq!(
            report["existing_skipped"][key], first_report["created"][key],
            "existing_skipped.{key} equals the first run's created.{key}"
        );
    }
    let first_edges: i64 = first_report["created"]["edges"]
        .as_object()
        .expect("created.edges")
        .values()
        .map(|count| count.as_i64().expect("an edge count"))
        .sum();
    assert_eq!(
        report["existing_skipped"]["edges"],
        json!(first_edges),
        "existing_skipped.edges equals the first run's created edges"
    );
}

#[test]
fn json_output_is_the_report_object() {
    let (f, cwd) = store("convert-json");
    let fixture = bd_fixture();
    let run = run_as(
        &f,
        &cwd,
        &["--json", "convert-from-bd", "--from", &fixture],
        ACTOR_A,
    );
    run.ok();
    let envelope = run.json();
    assert_eq!(envelope["ok"], json!(true), "{envelope}");
    let data = envelope["data"].as_object().expect("data is an object");
    let keys: Vec<&str> = data.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec![
            "mode",
            "source",
            "created",
            "existing_skipped",
            "skipped",
            "gates",
            "dropped",
            "notes",
            "minted",
            "templates",
            "problems",
            "conflicts"
        ],
        "the report keys in contract section 8 order"
    );
    assert_eq!(data["mode"], json!("convert"));
    assert_eq!(data["source"]["kind"], json!("file"));
    assert_eq!(data["source"]["records"], json!(46));
    assert_eq!(data["source"]["prefixes"], json!(["bd"]));
    assert_eq!(data["templates"], json!(1));
    assert_eq!(data["problems"], json!([]));
    assert_eq!(data["conflicts"], json!([]));
    assert_eq!(data["notes"]["empty_title"], json!(1));
}

#[test]
fn preflight_failure_exits_6_prints_the_report_and_writes_the_report_file() {
    let (f, cwd) = store_with_prefix("convert-blocked", "rbd");
    let data = data_dir(&f);
    let before = read_tree(&data);
    let foreign = fixture_arg("foreign-prefix.jsonl");
    let (report_path, report_arg) = report_path(&f, "report.json");

    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "convert-from-bd",
            "--from",
            &foreign,
            "--report",
            &report_arg,
        ],
        ACTOR_A,
    );
    run.failed(6);
    let envelope = run.json();
    assert_eq!(
        envelope["ok"],
        json!(true),
        "exit 6 still prints the success envelope with the report: {envelope}"
    );
    let report = envelope["data"].clone();
    assert_eq!(report["mode"], json!("convert"));

    let problems = report["problems"]
        .as_array()
        .unwrap_or_else(|| panic!("problems is not an array: {report}"));
    assert_eq!(problems.len(), 2, "{problems:?}");
    let ids: Vec<&str> = problems
        .iter()
        .map(|problem| problem["id"].as_str().expect("problem id"))
        .collect();
    assert_eq!(ids, vec!["bd-frgn1", "bd-frgn2"]);
    for problem in problems {
        assert_eq!(problem["code"], json!("bad_id"), "{problem}");
        let detail = problem["detail"].as_str().expect("problem detail");
        assert!(
            detail.contains("\"bd\"") && detail.contains("\"rbd\""),
            "the detail names both prefixes: {detail:?}"
        );
    }

    assert_eq!(
        report["created"],
        json!({
            "issues": 0,
            "wisps": 0,
            "gates": 0,
            "comments": 0,
            "memories": 0,
            "molecules": 0,
            "molecule_steps": 0,
            "edges": {
                "BLOCKS": 0,
                "WAITS_FOR": 0,
                "PARENT_OF": 0,
                "RELATED": 0,
                "DISCOVERED_FROM": 0,
            },
        }),
        "a blocked real conversion reports no created counts: {report}"
    );

    let written: Value = serde_json::from_str(
        &std::fs::read_to_string(&report_path)
            .unwrap_or_else(|err| panic!("read {}: {err}", report_path.display())),
    )
    .expect("the --report file is JSON");
    assert_eq!(
        written, report,
        "the --report file holds the report that was printed"
    );
    assert_eq!(
        read_tree(&data),
        before,
        "a blocked preflight writes nothing to the store"
    );
}

#[test]
fn skip_invalid_converts_the_rest_and_names_the_dropped_count() {
    let (f, cwd) = store("convert-skip-invalid");
    let fixture = std::fs::read_to_string(fixture_path("bd-export.jsonl")).expect("the fixture");
    let extra = concat!(
        r#"{"_type":"issue","id":"rbd-mix1","title":"Wrong prefix one","status":"open","priority":2,"#,
        r#""issue_type":"task","created_at":"2026-12-28T19:00:00Z","updated_at":"2026-12-28T19:00:00Z","#,
        r#""created_by":"jstegeman"}"#,
        "\n",
        r#"{"_type":"issue","id":"rbd-mix2","title":"Wrong prefix two","status":"open","priority":2,"#,
        r#""issue_type":"task","created_at":"2026-12-28T19:00:01Z","updated_at":"2026-12-28T19:00:01Z","#,
        r#""created_by":"jstegeman"}"#,
        "\n",
    );
    let input = f.path("mixed.jsonl");
    std::fs::write(&input, format!("{fixture}{extra}")).expect("write the input");
    let input_arg = input.display().to_string();

    let run = run_as(
        &f,
        &cwd,
        &["convert-from-bd", "--from", &input_arg, "--skip-invalid"],
        ACTOR_A,
    );
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines.last().copied(),
        Some("converted (2 records dropped); run rbd sync to publish"),
        "{:?}",
        run.stdout
    );
    assert!(
        lines.contains(&"problems: 2"),
        "the dropped records stay counted: {:?}",
        run.stdout
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("bad_id: rbd-mix1, rbd-mix2")),
        "the dropped records stay listed: {:?}",
        run.stdout
    );
    let minted = lines
        .iter()
        .position(|line| *line == "minted: count=0 by_reason=none")
        .unwrap_or_else(|| panic!("the minted line is printed: {:?}", run.stdout));
    let templates = lines
        .iter()
        .position(|line| line.starts_with("templates: "))
        .expect("the templates line is printed");
    assert!(
        minted < templates,
        "the minted line comes before templates: {:?}",
        run.stdout
    );

    // The rest of the fixture converted.
    let listed = list_all(&f, &cwd);
    let ids: Vec<&str> = listed
        .as_array()
        .expect("list data")
        .iter()
        .map(|digest| digest["id"].as_str().expect("issue id"))
        .collect();
    assert!(ids.contains(&"bd-aaaa"), "{ids:?}");
    assert!(!ids.contains(&"rbd-mix1"), "{ids:?}");
}

#[test]
fn the_problem_lines_show_five_ids_per_class_and_count_the_rest() {
    let (f, cwd) = store("convert-problem-lines");
    // Seven ids out of the store's prefix and two bad priorities: one line per
    // problem class in report order, the first five ids and `(+n more)`.
    let mut input = String::new();
    for index in 1..=7 {
        input.push_str(&format!(
            "{{\"_type\":\"issue\",\"id\":\"rbd-pp{index}\",\"title\":\"Wrong prefix {index}\",\"status\":\"open\",\"priority\":2,\"issue_type\":\"task\",\"created_at\":\"2026-12-28T19:00:0{index}Z\",\"updated_at\":\"2026-12-28T19:00:0{index}Z\",\"created_by\":\"jstegeman\"}}\n"
        ));
    }
    for index in 1..=2 {
        input.push_str(&format!(
            "{{\"_type\":\"issue\",\"id\":\"bd-pri{index}\",\"title\":\"Bad priority {index}\",\"status\":\"open\",\"priority\":9,\"issue_type\":\"task\",\"created_at\":\"2026-12-28T19:00:0{index}Z\",\"updated_at\":\"2026-12-28T19:00:0{index}Z\",\"created_by\":\"jstegeman\"}}\n"
        ));
    }
    let path = f.path("problems.jsonl");
    std::fs::write(&path, input).expect("write the input");
    let input_arg = path.display().to_string();

    let run = run_as(
        &f,
        &cwd,
        &["convert-from-bd", "--from", &input_arg],
        ACTOR_A,
    );
    run.failed(6);
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert!(lines.contains(&"problems: 9"), "{:?}", run.stdout);
    let bad_ids: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.starts_with("bad_id:"))
        .collect();
    assert_eq!(
        bad_ids,
        vec!["bad_id: rbd-pp1, rbd-pp2, rbd-pp3, rbd-pp4, rbd-pp5 (+2 more)"],
        "{:?}",
        run.stdout
    );
    let bad_priorities: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.starts_with("bad_priority:"))
        .collect();
    assert_eq!(
        bad_priorities,
        vec!["bad_priority: bd-pri1, bd-pri2"],
        "a class of five or fewer ids has no (+n more): {:?}",
        run.stdout
    );
    assert_eq!(
        lines.last().copied(),
        Some("nothing written; 9 preflight problems"),
        "{:?}",
        run.stdout
    );
}

#[test]
fn dry_run_writes_nothing_and_reports_dry_run() {
    let (f, cwd) = store("convert-dry-run");
    let data = data_dir(&f);
    let before = read_tree(&data);
    let (report_path, report_arg) = report_path(&f, "dry-run-report.json");
    let fixture = bd_fixture();

    let run = run_as(
        &f,
        &cwd,
        &[
            "convert-from-bd",
            "--from",
            &fixture,
            "--dry-run",
            "--report",
            &report_arg,
        ],
        ACTOR_A,
    );
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert!(
        lines.contains(&"mode: dry_run"),
        "the report names the dry-run mode: {:?}",
        run.stdout
    );
    assert_eq!(
        lines.last().copied(),
        Some("dry run; nothing written"),
        "{:?}",
        run.stdout
    );
    assert_eq!(
        read_tree(&data),
        before,
        "a dry run writes nothing to the store"
    );
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).expect("the --report file"))
            .expect("the --report file is JSON");
    assert_eq!(written["mode"], json!("dry_run"));
}

#[test]
fn an_existing_report_path_is_exit_2_before_any_read() {
    let (f, cwd) = store("convert-report-exists");
    let existing = f.path("taken.json");
    std::fs::write(&existing, "{}").expect("write the existing report path");
    let existing_arg = existing.display().to_string();

    let run = run_as(
        &f,
        &cwd,
        &[
            "convert-from-bd",
            "--from",
            "/nonexistent/export.jsonl",
            "--report",
            &existing_arg,
        ],
        ACTOR_A,
    );
    run.failed(2);
    assert!(
        run.error_message().contains("--report"),
        "the message names the flag: {:?}",
        run.stderr
    );

    let dry = run_as(
        &f,
        &cwd,
        &[
            "convert-from-bd",
            "--from",
            "/nonexistent/export.jsonl",
            "--dry-run",
            "--report",
            &existing_arg,
        ],
        ACTOR_A,
    );
    dry.failed(2);
    assert_eq!(
        std::fs::read_to_string(&existing).expect("read the existing file"),
        "{}",
        "the existing file is left untouched"
    );
}

#[test]
fn a_report_inside_the_store_is_not_a_note_and_a_second_run_hits_exit_2() {
    let (f, cwd) = store("convert-report-inside");
    let report_path = data_dir(&f).join("report.json");
    let report_arg = report_path.display().to_string();
    let fixture = bd_fixture();

    let first = run_as(
        &f,
        &cwd,
        &[
            "convert-from-bd",
            "--from",
            &fixture,
            "--report",
            &report_arg,
        ],
        ACTOR_A,
    );
    first.ok();
    assert!(
        report_path.is_file(),
        "the report was written into the store"
    );

    // The JSON file in the data directory is not a note: doctor stays clean.
    run_as(&f, &cwd, &["doctor"], ACTOR_A).ok();

    let second = run_as(
        &f,
        &cwd,
        &[
            "convert-from-bd",
            "--from",
            &fixture,
            "--report",
            &report_arg,
        ],
        ACTOR_A,
    );
    second.failed(2);
}

#[test]
fn a_failed_report_write_after_the_commit_is_exit_1() {
    let (f, cwd) = store("convert-report-write-fails");
    let report_path = f.path("missing-parent/report.json");
    let report_arg = report_path.display().to_string();
    let fixture = bd_fixture();

    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "convert-from-bd",
            "--from",
            &fixture,
            "--report",
            &report_arg,
        ],
        ACTOR_A,
    );
    run.failed(1);
    let envelope = last_json_line(&run);
    assert_eq!(envelope["ok"], json!(false), "{envelope}");
    let error = &envelope["error"];
    let details = &error["details"];
    assert_eq!(
        details["committed"],
        json!(true),
        "the failure says the conversion itself was committed: {error}"
    );
    assert_eq!(details["path"], json!(report_arg));
    assert!(
        details["os_error"].is_string(),
        "the OS error is in details: {details}"
    );
    let message = error["message"].as_str().expect("the error message");
    assert!(
        message.contains("committed"),
        "the message says the conversion itself was committed: {message:?}"
    );

    // The store holds the conversion regardless: the report was the only loss.
    let listed = list_all(&f, &cwd);
    let ids: Vec<&str> = listed
        .as_array()
        .expect("list data")
        .iter()
        .map(|digest| digest["id"].as_str().expect("issue id"))
        .collect();
    assert!(ids.contains(&"bd-aaaa"), "{ids:?}");
}

#[test]
fn from_stdin_empty_input_and_invalid_json() {
    let (f, cwd) = store("convert-stdin");
    let fixture = std::fs::read_to_string(fixture_path("bd-export.jsonl")).expect("the fixture");

    let piped = run_with_stdin(
        &f,
        &cwd,
        &["convert-from-bd", "--from", "-"],
        ACTOR_A,
        &fixture,
    );
    piped.ok();
    assert_eq!(
        piped.stdout.lines().last(),
        Some("converted; run rbd sync to publish"),
        "{:?}",
        piped.stdout
    );
    assert!(
        piped
            .stdout
            .lines()
            .any(|line| line.starts_with("source: file records=46 ")),
        "stdin is a saved export: {:?}",
        piped.stdout
    );

    let empty = run_with_stdin(&f, &cwd, &["convert-from-bd", "--from", "-"], ACTOR_A, "");
    empty.failed(2);

    let invalid = fixture_arg("invalid-json.jsonl");
    let bad = run_as(&f, &cwd, &["convert-from-bd", "--from", &invalid], ACTOR_A);
    bad.failed(6);
    assert!(
        bad.error_message().contains("line 2"),
        "invalid JSON names the line: {:?}",
        bad.stderr
    );

    let missing = run_as(
        &f,
        &cwd,
        &["convert-from-bd", "--from", "/nonexistent/export.jsonl"],
        ACTOR_A,
    );
    missing.failed(3);
}

#[test]
fn bd_missing_is_exit_2() {
    let (f, cwd) = store("convert-bd-missing");
    let empty_path = f.path("empty-path");
    std::fs::create_dir_all(&empty_path).expect("mkdir");
    let bd_dir = f.path("bd-dir");
    std::fs::create_dir_all(&bd_dir).expect("mkdir");

    let args = vec![
        "convert-from-bd".to_string(),
        "--bd-dir".to_string(),
        bd_dir.display().to_string(),
    ];
    let env = env_pairs(&[
        ("PATH", &empty_path.display().to_string()),
        ("RBD_ACTOR", ACTOR_A),
    ]);
    let output = f.rbd(&args, &cwd, &f.home, &env).expect("run rbd");
    let run = Run::from_output(output);
    run.failed(2);
    assert_eq!(
        run.error_message(),
        "bd not found on PATH; pass --from <export.jsonl>"
    );
}

#[cfg(unix)]
#[test]
fn a_fake_bd_on_path_prints_the_fixture() {
    use std::os::unix::fs::PermissionsExt;

    let (f, cwd) = store("convert-fake-bd");
    let bin = f.path("fake-bin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    let script = bin.join("bd");
    let fixture = fixture_path("bd-export.jsonl");
    std::fs::write(
        &script,
        format!("#!/bin/sh\n/bin/cat '{}'\n", fixture.display()),
    )
    .expect("write the fake bd");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let bd_dir = f.path("bd-dir");
    std::fs::create_dir_all(&bd_dir).expect("mkdir");

    let args = vec![
        "convert-from-bd".to_string(),
        "--bd-dir".to_string(),
        bd_dir.display().to_string(),
    ];
    let env = env_pairs(&[("PATH", &bin.display().to_string()), ("RBD_ACTOR", ACTOR_A)]);
    let output = f.rbd(&args, &cwd, &f.home, &env).expect("run rbd");
    let run = Run::from_output(output);
    run.ok();
    assert_eq!(
        run.stdout.lines().last(),
        Some("converted; run rbd sync to publish"),
        "{:?}",
        run.stdout
    );
    assert!(
        run.stdout
            .lines()
            .any(|line| line.starts_with("source: bd_export records=46 ")),
        "the report names the bd export as its source: {:?}",
        run.stdout
    );

    let listed = list_all(&f, &cwd);
    let ids: Vec<&str> = listed
        .as_array()
        .expect("list data")
        .iter()
        .map(|digest| digest["id"].as_str().expect("issue id"))
        .collect();
    assert!(ids.contains(&"bd-aaaa"), "{ids:?}");
}

#[cfg(unix)]
#[test]
fn a_failing_fake_bd_is_exit_1_with_stderr_in_details() {
    use std::os::unix::fs::PermissionsExt;

    let (f, cwd) = store("convert-fake-bd-fails");
    let bin = f.path("fake-bin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    let script = bin.join("bd");
    std::fs::write(&script, "#!/bin/sh\necho boom >&2\nexit 3\n").expect("write the fake bd");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let bd_dir = f.path("bd-dir");
    std::fs::create_dir_all(&bd_dir).expect("mkdir");

    let args = vec![
        "--json".to_string(),
        "convert-from-bd".to_string(),
        "--bd-dir".to_string(),
        bd_dir.display().to_string(),
    ];
    let env = env_pairs(&[("PATH", &bin.display().to_string()), ("RBD_ACTOR", ACTOR_A)]);
    let output = f.rbd(&args, &cwd, &f.home, &env).expect("run rbd");
    let run = Run::from_output(output);
    run.failed(1);
    let envelope = run.json();
    assert_eq!(envelope["ok"], json!(false), "{envelope}");
    assert_eq!(envelope["error"]["code"], json!("unexpected"), "{envelope}");
    let stderr = envelope["error"]["details"]["stderr"]
        .as_str()
        .unwrap_or_else(|| panic!("no stderr in details: {envelope}"));
    assert!(stderr.contains("boom"), "{stderr:?}");
}

#[test]
fn a_crlf_and_bom_export_converts() {
    let (f, cwd) = store("convert-crlf-bom");
    let fixture = std::fs::read_to_string(fixture_path("bd-export.jsonl")).expect("the fixture");
    let crlf = format!("\u{feff}{}", fixture.replace('\n', "\r\n"));
    let input = f.path("crlf-export.jsonl");
    std::fs::write(&input, crlf).expect("write the input");
    let input_arg = input.display().to_string();

    let run = run_as(
        &f,
        &cwd,
        &["convert-from-bd", "--from", &input_arg],
        ACTOR_A,
    );
    run.ok();
    assert_eq!(
        run.stdout.lines().last(),
        Some("converted; run rbd sync to publish"),
        "{:?}",
        run.stdout
    );
    let listed = list_all(&f, &cwd);
    let ids: Vec<&str> = listed
        .as_array()
        .expect("list data")
        .iter()
        .map(|digest| digest["id"].as_str().expect("issue id"))
        .collect();
    assert!(ids.contains(&"bd-aaaa"), "{ids:?}");
}

#[cfg(windows)]
#[test]
fn bd_exe_is_found_on_windows() {
    let (f, cwd) = store("convert-bd-exe");
    let bin = f.path("fake-bin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    std::fs::copy(Path::new(env!("CARGO_BIN_EXE_rbd")), bin.join("bd.exe"))
        .expect("copy rbd.exe to bd.exe");
    let bd_dir = f.path("bd-dir");
    std::fs::create_dir_all(&bd_dir).expect("mkdir");

    let args = vec![
        "--json".to_string(),
        "convert-from-bd".to_string(),
        "--bd-dir".to_string(),
        bd_dir.display().to_string(),
    ];
    let env = env_pairs(&[("PATH", &bin.display().to_string()), ("RBD_ACTOR", ACTOR_A)]);
    let output = f.rbd(&args, &cwd, &f.home, &env).expect("run rbd");
    let run = Run::from_output(output);
    // `bd.exe` was found and failed, so this is exit 1 (unexpected), not exit 2
    // (bd not found on PATH).
    run.failed(1);
    let envelope = run.json();
    assert_eq!(
        envelope["error"]["code"],
        json!("unexpected"),
        "bd.exe was found and failed: {envelope}"
    );
}

#[cfg(windows)]
#[test]
fn a_report_path_with_windows_separators_works() {
    let (f, cwd) = store("convert-windows-report");
    let dir = f.path("reports");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let report_path = dir.join("report.json");
    let report_arg = format!("{}\\report.json", dir.display());
    let fixture = bd_fixture();

    let run = run_as(
        &f,
        &cwd,
        &[
            "convert-from-bd",
            "--from",
            &fixture,
            "--report",
            &report_arg,
        ],
        ACTOR_A,
    );
    run.ok();
    assert!(
        report_path.is_file(),
        "the report was written to {}",
        report_path.display()
    );
}

#[test]
fn two_clones_convert_and_sync_with_zero_conflicts() {
    let f = Fixture::new("convert-two-clones").expect("fixture");
    let c = two_clones_with_prefix(&f, "convert", "bd");
    let fixture = bd_fixture();

    run_as(&f, &c.a, &["convert-from-bd", "--from", &fixture], ACTOR_A).ok();
    run_as(&f, &c.b, &["convert-from-bd", "--from", &fixture], ACTOR_B).ok();
    for _ in 0..2 {
        sync_ok(&f, &c.a, ACTOR_A);
        sync_ok(&f, &c.b, ACTOR_B);
    }

    c.assert_converged(&f, "convert");

    for (name, store) in [("A", &c.store_a), ("B", &c.store_b)] {
        let records = read_conflicts(store).expect("the conflict records");
        assert!(
            records.is_empty(),
            "{name}: converting the same fixture records no conflict: {records:?}"
        );
    }

    // Both clones show the fixture's issues and gates.
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let listed = list_all(&f, cwd);
        let ids: Vec<&str> = listed
            .as_array()
            .expect("list data")
            .iter()
            .map(|digest| digest["id"].as_str().expect("issue id"))
            .collect();
        assert!(ids.contains(&"bd-aaaa"), "{name}: {ids:?}");
        assert!(ids.contains(&"bd-gat1"), "{name}: {ids:?}");
        let gates = gate_list(&f, cwd, &["--all"]);
        assert_eq!(gates.len(), 7, "{name}: {gates:?}");
    }

    // A wisp is local only: no `Wisp/` note reaches the synced data tree.
    let tree = read_tree(&c.data_b);
    assert!(
        tree.keys().all(|path| !path.starts_with("Wisp/")),
        "no wisp note in the synced data tree: {:?}",
        tree.keys().collect::<Vec<_>>()
    );
    let tracked = f.git(&c.data_b, &["ls-files"]).expect("git ls-files");
    assert!(
        !tracked.lines().any(|path| path.starts_with("Wisp/")),
        "no wisp note is committed: {tracked}"
    );
}

/// The checkout this test binary was built in: the repository's own bd store
/// sits in (or above) it, so `bd export` run in that directory has records.
fn checkout_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the checkout root")
}

#[test]
#[ignore = "needs the real bd on PATH; runs `bd export --all --include-memories` on the checkout"]
fn converts_a_real_bd_export_dry_run() {
    let f = Fixture::new("convert-real-bd").expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    // The checkout's own ids carry the `rbd` prefix.
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], ACTOR_A).ok();

    let bd_dir = checkout_root();
    let bd_dir_arg = bd_dir.display().to_string();
    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "convert-from-bd",
            "--bd-dir",
            &bd_dir_arg,
            "--dry-run",
        ],
        ACTOR_A,
    );
    assert!(
        run.code == 0 || run.code == 6,
        "expected exit 0 (converted) or 6 (preflight problems), got {}\nstdout: {:?}\nstderr: {:?}",
        run.code,
        run.stdout,
        run.stderr
    );
    let envelope = run.json();
    assert_eq!(envelope["ok"], json!(true), "{envelope}");
    let data = &envelope["data"];
    assert_eq!(data["mode"], json!("dry_run"), "{envelope}");
    assert_eq!(data["source"]["kind"], json!("bd_export"), "{envelope}");
    assert!(
        data["source"]["records"]
            .as_u64()
            .expect("the record count")
            > 0,
        "the checkout's bd export has records: {envelope}"
    );
}
