//! CLI integration tests for `rbd stale` and `rbd lint` (ADR 0019), driven
//! through the built `rbd` binary: the flags and their exit codes, the text
//! and `--json` output, and `lint_sections_<type>` touching `lint` only.

mod common;

use std::path::{Path, PathBuf};

use common::{run_as, Fixture, Run};

/// A fresh local-only store at `T/ws` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    passed(run_as(
        &f,
        &cwd,
        &["init", "--local", "--prefix", "rbd"],
        "ada",
    ));
    (f, cwd)
}

/// Assert the run exited 0 and hand it back, so a test can chain on stdout.
fn passed(run: Run) -> Run {
    assert_eq!(
        run.code, 0,
        "expected exit 0, got {}\nstdout: {:?}\nstderr: {:?}",
        run.code, run.stdout, run.stderr
    );
    run
}

/// The data work tree (`T/ws/.rbd/data`).
fn data_dir(f: &Fixture) -> PathBuf {
    f.path("ws/.rbd/data")
}

/// Rewrite one note's `updated_at` so the test controls the stored timestamp.
fn set_updated_at(data: &Path, id: &str, value: &str) {
    let path = data.join("Issue").join(format!("{id}.md"));
    let text = std::fs::read_to_string(&path).expect("read the note");
    let mut out = String::new();
    for line in text.lines() {
        if line.starts_with("updated_at:") {
            out.push_str(&format!("updated_at: {value}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    std::fs::write(&path, out).expect("write the note");
}

/// Create one issue as `ada` and return its id.
fn create(f: &Fixture, cwd: &Path, args: &[&str]) -> String {
    let mut all = vec!["create"];
    all.extend_from_slice(args);
    let run = passed(run_as(f, cwd, &all, "ada"));
    run.stdout.trim().to_string()
}

fn stale(f: &Fixture, cwd: &Path, args: &[&str]) -> Run {
    let mut all = vec!["stale"];
    all.extend_from_slice(args);
    run_as(f, cwd, &all, "ada")
}

fn stale_json(f: &Fixture, cwd: &Path, args: &[&str]) -> Run {
    let mut all = vec!["--json", "stale"];
    all.extend_from_slice(args);
    run_as(f, cwd, &all, "ada")
}

fn lint(f: &Fixture, cwd: &Path, args: &[&str]) -> Run {
    let mut all = vec!["lint"];
    all.extend_from_slice(args);
    run_as(f, cwd, &all, "ada")
}

fn lint_json(f: &Fixture, cwd: &Path, args: &[&str]) -> Run {
    let mut all = vec!["--json", "lint"];
    all.extend_from_slice(args);
    run_as(f, cwd, &all, "ada")
}

// --- stale ------------------------------------------------------------------

#[test]
fn stale_lists_old_issues_with_days_stale_in_text_and_json() {
    let (f, cwd) = store("stale-basic");
    let data = data_dir(&f);
    let old = create(&f, &cwd, &["old task"]);
    let fresh = create(&f, &cwd, &["fresh task"]);
    let deferred = create(&f, &cwd, &["deferred task"]);
    passed(run_as(
        &f,
        &cwd,
        &["update", &deferred, "--status", "deferred"],
        "ada",
    ));
    set_updated_at(&data, &old, "2026-01-01T00:00:00.000Z");
    set_updated_at(&data, &deferred, "2026-01-02T00:00:00.000Z");

    // Text mode: one line per row, the digest line plus the age in parentheses.
    let run = passed(stale(&f, &cwd, &["--days", "30"]));
    let stdout = run.stdout.clone();
    assert!(stdout.contains(&old), "{stdout}");
    assert!(stdout.contains("stale)"), "{stdout}");
    assert!(!stdout.contains(&fresh), "{stdout}");
    assert!(!stdout.contains(&deferred), "{stdout}");

    // JSON: the documented data shape; status is null when the default set applied.
    let out = stale_json(&f, &cwd, &["--days", "30", "--limit", "10"]);
    let json = passed(out).json();
    assert_eq!(json["ok"], true);
    let report = &json["data"];
    assert_eq!(report["days"], 30);
    assert_eq!(report["limit"], 10);
    assert!(report["status"].is_null(), "{report}");
    assert_eq!(report["total"], 1);
    let issues = report["issues"].as_array().expect("issues array");
    assert_eq!(issues.len(), 1);
    let row = &issues[0];
    assert_eq!(row["id"], old.as_str());
    assert!(
        row["days_stale"].as_i64().expect("days_stale") >= 100,
        "{row}"
    );
    // The digest row fields are all there.
    for key in [
        "title",
        "status",
        "priority",
        "type",
        "assignee",
        "parent",
        "blocked_by",
        "labels",
        "updated_at",
    ] {
        assert!(row.get(key).is_some(), "row is missing {key}: {row}");
    }

    // `--status deferred` reaches the deferred issue and reports the status given.
    let deferred_out = stale_json(&f, &cwd, &["--days", "30", "--status", "deferred"]);
    let deferred_json = passed(deferred_out).json();
    assert_eq!(deferred_json["data"]["status"], "deferred");
    let rows = deferred_json["data"]["issues"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], deferred.as_str());
}

#[test]
fn stale_always_exits_0_even_with_no_matches_and_validates_its_flags() {
    let (f, cwd) = store("stale-exit");
    create(&f, &cwd, &["recent"]);

    // No matches is exit 0 in both modes.
    let empty = passed(stale(&f, &cwd, &["--days", "30"]));
    assert_eq!(empty.code, 0);
    assert_eq!(empty.stdout.trim(), "");
    let empty_json = passed(stale_json(&f, &cwd, &["--days", "30"]));
    assert_eq!(empty_json.json()["data"]["total"], 0);

    // `--status closed` is exit 2, as is an unknown status.
    let closed = stale(&f, &cwd, &["--status", "closed"]);
    assert_eq!(closed.code, 2, "{}", closed.error_message());
    let unknown = stale(&f, &cwd, &["--status", "nope"]);
    assert_eq!(unknown.code, 2, "{}", unknown.error_message());

    // `--days` below 1 and `--limit` below 1 are exit 2.
    assert_eq!(stale(&f, &cwd, &["--days", "0"]).code, 2);
    assert_eq!(stale(&f, &cwd, &["--limit", "0"]).code, 2);
    assert_eq!(stale(&f, &cwd, &["--days", "-1"]).code, 2);
}

#[test]
fn stale_takes_the_short_flags_and_label_filters() {
    let (f, cwd) = store("stale-flags");
    let data = data_dir(&f);
    let tagged = create(&f, &cwd, &["tagged", "--label", "a", "--label", "b"]);
    let other = create(&f, &cwd, &["other", "--label", "a"]);
    set_updated_at(&data, &tagged, "2026-01-01T00:00:00.000Z");
    set_updated_at(&data, &other, "2026-01-01T00:00:00.000Z");

    let and = stale_json(&f, &cwd, &["-d", "30", "-n", "10", "--label", "a,b"]);
    let and_json = passed(and).json();
    let rows = and_json["data"]["issues"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], tagged.as_str());

    let any = stale_json(&f, &cwd, &["-d", "30", "-n", "1", "--label-any", "a"]);
    let any_json = passed(any).json();
    assert_eq!(
        any_json["data"]["total"], 2,
        "total counts before the limit"
    );
    assert_eq!(
        any_json["data"]["issues"].as_array().expect("rows").len(),
        1
    );
}

// --- lint -------------------------------------------------------------------

#[test]
fn lint_reports_task_issues_without_acceptance_in_text_and_json() {
    let (f, cwd) = store("lint-basic");
    let bad = create(&f, &cwd, &["no acceptance"]);
    let good = create(&f, &cwd, &["has acceptance", "--acceptance", "it works"]);
    let chore = create(&f, &cwd, &["a chore", "--type", "chore"]);

    // Text: the finding line then the missing section lines; findings exit 0.
    let run = passed(lint(&f, &cwd, &[]));
    assert_eq!(run.code, 0);
    let stdout = run.stdout.clone();
    assert!(
        stdout.starts_with(&format!(
            "{bad} [task]: no acceptance\n  missing: acceptance\n"
        )),
        "{stdout}"
    );
    assert_eq!(stdout.lines().count(), 2, "{stdout}");
    assert!(!stdout.contains(&good), "{stdout}");
    assert!(!stdout.contains(&chore), "{stdout}");

    // JSON: bd's field names and counts.
    let json_out = passed(lint_json(&f, &cwd, &[]));
    let json = json_out.json();
    let report = &json["data"];
    assert_eq!(report["total"], 1);
    assert_eq!(report["issues"], 1);
    assert_eq!(report["checked"], 3);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result["id"], bad.as_str());
    assert_eq!(result["title"], "no acceptance");
    assert_eq!(result["type"], "task");
    assert_eq!(result["missing"], serde_json::json!(["acceptance"]));
    assert_eq!(result["warnings"], 1);

    // A clean run prints the one summary line.
    let clean = passed(run_as(&f, &cwd, &["lint", &good, &chore], "ada"));
    assert_eq!(clean.stdout.trim(), "no lint warnings (2 issues checked)");
    let clean_out = passed(run_as(&f, &cwd, &["--json", "lint", &good, &chore], "ada"));
    let clean_json = clean_out.json();
    assert_eq!(clean_json["data"]["total"], 0);
    assert_eq!(clean_json["data"]["issues"], 0);
    assert_eq!(clean_json["data"]["checked"], 2);
    assert_eq!(clean_json["data"]["results"], serde_json::json!([]));
}

#[test]
fn lint_id_mode_set_mode_and_the_exit_codes() {
    let (f, cwd) = store("lint-modes");
    let a = create(&f, &cwd, &["task a"]);
    let b = create(&f, &cwd, &["task b", "--acceptance", "yes"]);
    let closed = create(&f, &cwd, &["closed task"]);
    passed(run_as(&f, &cwd, &["close", &closed], "ada"));

    // Id mode: exactly those ids, in the given order; closed is reachable.
    let id_out = passed(run_as(
        &f,
        &cwd,
        &["--json", "lint", &closed, &b, &a],
        "ada",
    ));
    let json = id_out.json();
    assert_eq!(json["data"]["checked"], 3);
    let ids: Vec<&str> = json["data"]["results"]
        .as_array()
        .expect("results")
        .iter()
        .map(|result| result["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, vec![closed.as_str(), a.as_str()]);

    // An unknown id is exit 3 for the whole call.
    let unknown = run_as(&f, &cwd, &["lint", &a, "rbd-00000000"], "ada");
    assert_eq!(unknown.code, 3, "{}", unknown.error_message());

    // Set mode: open by default (the closed task is not checked), `--status all` reaches it.
    let open = passed(lint_json(&f, &cwd, &[]));
    assert_eq!(open.json()["data"]["checked"], 2);
    let all = passed(lint_json(&f, &cwd, &["--status", "all"]));
    assert_eq!(all.json()["data"]["checked"], 3);
    let only_bug = passed(lint_json(&f, &cwd, &["--type", "bug"]));
    assert_eq!(only_bug.json()["data"]["checked"], 0);

    // Bad flags are exit 2.
    assert_eq!(lint(&f, &cwd, &["--status", "nope"]).code, 2);
    assert_eq!(lint(&f, &cwd, &["--type", "widget"]).code, 2);
}

#[test]
fn lint_sections_config_reaches_lint_only_and_a_bad_key_is_exit_6_from_lint() {
    let (f, cwd) = store("lint-config");
    let id = create(&f, &cwd, &["has acceptance", "--acceptance", "done"]);

    // Write a valid additive lint rule into config.yaml.
    let config_path = f.path("ws/.rbd/config.yaml");
    let config = std::fs::read_to_string(&config_path).expect("read config.yaml");
    std::fs::write(
        &config_path,
        format!("{config}lint_sections_task: design\n"),
    )
    .expect("write config.yaml");

    // `lint` now finds the missing design section.
    let json_out = passed(lint_json(&f, &cwd, &[]));
    let json = json_out.json();
    assert_eq!(json["data"]["total"], 1);
    assert_eq!(json["data"]["results"][0]["id"], id.as_str());
    assert_eq!(
        json["data"]["results"][0]["missing"],
        serde_json::json!(["design"])
    );

    // A bad lint key: exit 6 from `lint` naming the key...
    std::fs::write(
        &config_path,
        format!("{config}\nlint_sections_task: summary\n"),
    )
    .expect("write config.yaml");
    let bad = lint(&f, &cwd, &[]);
    assert_eq!(bad.code, 6, "{}", bad.error_message());
    assert!(
        bad.error_message().contains("lint_sections_task"),
        "{}",
        bad.error_message()
    );

    // ...and every other command ignores it: list, ready and close still work.
    passed(run_as(&f, &cwd, &["list"], "ada"));
    passed(run_as(&f, &cwd, &["ready"], "ada"));
    passed(run_as(&f, &cwd, &["close", &id], "ada"));
}

#[test]
fn lint_id_mode_refuses_a_wisp_id_naming_it_and_treats_a_gate_id_as_unknown() {
    let (f, cwd) = store("lint-wisp-gate");
    let issue = create(&f, &cwd, &["a task"]);

    // A wisp id is exit 6 and the message names it.
    let wisp = passed(run_as(&f, &cwd, &["wisp", "create", "scratch"], "ada"));
    let wisp_id = wisp.stdout.trim().to_string();
    let refused = run_as(&f, &cwd, &["lint", &wisp_id], "ada");
    assert_eq!(refused.code, 6, "{}", refused.error_message());
    assert!(
        refused.error_message().contains(&wisp_id),
        "{}",
        refused.error_message()
    );

    // A gate id is not an issue id: exit 3 with the same message `show` gives.
    let gate = passed(run_as(&f, &cwd, &["gate", "add", &issue], "ada"));
    let gate_id = gate.stdout.trim().to_string();
    let lint_gate = run_as(&f, &cwd, &["lint", &gate_id], "ada");
    assert_eq!(lint_gate.code, 3, "{}", lint_gate.error_message());
    let show_gate = run_as(&f, &cwd, &["show", &gate_id], "ada");
    assert_eq!(show_gate.code, 3, "{}", show_gate.error_message());
    assert_eq!(lint_gate.error_message(), show_gate.error_message());
    assert!(
        lint_gate.error_message().contains(&gate_id),
        "{}",
        lint_gate.error_message()
    );
}
