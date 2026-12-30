//! The `--unique-label` pour guard (spec: molecules-and-formulas, "Pour →
//! `--unique-label L`", clarifications 1 and 2, and Review Focus 4): a second
//! unfinished molecule carrying the label is refused with exit 4
//! `molecule_exists`, details `{"existing": [{root, title, status, progress}]}`,
//! the flag implies `--label`, and a dry run runs the guard too.

mod common;

use std::path::{Path, PathBuf};

use common::fresh;
use rbd_core::{
    close_issue_unchecked, create_issue, list_issues, mol_pour, show_issue, with_store_read,
    with_store_write, FullIssue, ListFilter, NewIssue, PourOutcome, PourRequest, Result,
    MOLECULE_TYPE,
};

const AT: &str = "2026-12-30T09:00:00.000Z";
const ACTOR: &str = "tester";

/// The store directory (`.rbd`) of a test store: `common::fresh` returns its
/// `data` path, so the store is the parent.
fn store_dir(data: &Path) -> &Path {
    data.parent().expect("the data path has a parent")
}

/// Write `<name>.formula.toml` beside the store and return its path.
fn write_formula(data: &Path, name: &str, text: &str) -> PathBuf {
    let path = store_dir(data).join(format!("{name}.formula.toml"));
    std::fs::write(&path, text).expect("write the formula file");
    path
}

/// A two-step formula named `demo`.
fn demo() -> String {
    r#"
formula = "demo"

[[steps]]
id = "one"
title = "One"

[[steps]]
id = "two"
title = "Two"
"#
    .to_string()
}

fn request(name: &str, file: &Path) -> PourRequest {
    PourRequest {
        name: name.to_string(),
        file: Some(file.to_path_buf()),
        unique_label: None,
        ..PourRequest::default()
    }
}

fn pour_with(data: &Path, req: &PourRequest) -> Result<PourOutcome> {
    with_store_write(data, |conn| {
        mol_pour(conn, store_dir(data), req, "rbd", ACTOR, AT)
    })
}

fn pour(data: &Path, req: &PourRequest) -> PourOutcome {
    pour_with(data, req).expect("pour the formula")
}

fn shown(data: &Path, ids: &[String]) -> Vec<FullIssue> {
    with_store_read(data, |conn| {
        ids.iter()
            .map(|id| show_issue(conn, id, false))
            .collect::<Result<Vec<FullIssue>>>()
    })
    .expect("show the issues")
}

/// Every `Issue/<id>.md` note file in the store.
fn issue_notes(data: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(data.join("Issue")) else {
        return Vec::new();
    };
    let mut notes: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    notes.sort();
    notes
}

fn issue_count(data: &Path) -> usize {
    with_store_read(data, |conn| {
        list_issues(
            conn,
            &ListFilter {
                all: true,
                ..ListFilter::default()
            },
        )
    })
    .expect("list issues")
    .len()
}

fn step_ids(outcome: &PourOutcome) -> Vec<String> {
    outcome
        .steps
        .iter()
        .map(|step| step.id.clone().expect("a poured step has an id"))
        .collect()
}

#[test]
fn the_guard_refuses_a_second_pour() {
    let data = fresh("mol-guard-second");
    let path = write_formula(&data, "demo", &demo());
    let req = PourRequest {
        unique_label: Some("ws:k".to_string()),
        ..request("demo", &path)
    };
    let first = pour(&data, &req);
    let first_root = first.root.clone().expect("a first root id");

    let err = pour_with(&data, &req).expect_err("a second pour with the same label is refused");

    assert_eq!(err.exit_code(), 4, "got {err:?}");
    assert_eq!(err.code(), "molecule_exists");
    assert!(
        err.message().contains(&first_root),
        "message {:?} should name the existing root {first_root}",
        err.message()
    );
    let details = err.details().expect("the refusal carries details");
    let existing = details["existing"]
        .as_array()
        .expect("details.existing is an array");
    assert_eq!(existing.len(), 1);
    let entry = &existing[0];
    assert_eq!(entry["root"].as_str(), Some(first_root.as_str()));
    assert_eq!(entry["title"].as_str(), Some("demo"));
    assert_eq!(entry["status"].as_str(), Some("open"));
    assert_eq!(entry["progress"]["done"].as_u64(), Some(0));
    assert_eq!(entry["progress"]["total"].as_u64(), Some(2));
    assert_eq!(issue_count(&data), 3, "the refused pour wrote nothing");
}

#[test]
fn unique_label_alone_labels_the_new_molecule() {
    let data = fresh("mol-guard-labels");
    let path = write_formula(&data, "demo", &demo());
    let req = PourRequest {
        unique_label: Some("ws:k".to_string()),
        ..request("demo", &path)
    };
    let outcome = pour(&data, &req);
    let root = outcome.root.clone().expect("a root id");
    let mut all_ids = vec![root];
    all_ids.extend(step_ids(&outcome));
    let issues = shown(&data, &all_ids);
    let (root_issue, step_issues) = issues.split_first().expect("the root is shown");

    assert_eq!(root_issue.labels, vec!["ws:k"]);
    for (step, issue) in outcome.steps.iter().zip(step_issues) {
        let mut expected = vec!["ws:k".to_string(), format!("step:{}", step.key)];
        expected.sort();
        assert_eq!(issue.labels, expected);
    }

    let err = pour_with(&data, &req).expect_err("the label alone makes the next pour refuse");
    assert_eq!(err.exit_code(), 4, "got {err:?}");
    assert_eq!(err.code(), "molecule_exists");
}

#[test]
fn the_guard_ignores_a_closed_root() {
    let data = fresh("mol-guard-closed-root");
    let path = write_formula(&data, "demo", &demo());
    let req = PourRequest {
        unique_label: Some("ws:k".to_string()),
        ..request("demo", &path)
    };
    let first = pour(&data, &req);
    let first_root = first.root.clone().expect("a first root id");
    with_store_write(&data, |conn| {
        close_issue_unchecked(conn, &first_root, None, AT)
    })
    .expect("close the root");

    let second = pour(&data, &req);
    assert_ne!(second.root.as_deref(), Some(first_root.as_str()));
}

#[test]
fn the_guard_counts_a_root_with_all_steps_closed() {
    let data = fresh("mol-guard-steps-closed");
    let path = write_formula(&data, "demo", &demo());
    let req = PourRequest {
        unique_label: Some("ws:k".to_string()),
        ..request("demo", &path)
    };
    let first = pour(&data, &req);
    let first_root = first.root.clone().expect("a first root id");
    for id in step_ids(&first) {
        with_store_write(&data, |conn| close_issue_unchecked(conn, &id, None, AT))
            .expect("close the step");
    }

    let err = pour_with(&data, &req).expect_err("an open root with all steps closed still refuses");
    assert_eq!(err.exit_code(), 4, "got {err:?}");
    assert_eq!(err.code(), "molecule_exists");
    let details = err.details().expect("details");
    let entry = &details["existing"][0];
    assert_eq!(entry["root"].as_str(), Some(first_root.as_str()));
    assert_eq!(entry["status"].as_str(), Some("open"));
    assert_eq!(entry["progress"]["done"].as_u64(), Some(2));
    assert_eq!(entry["progress"]["total"].as_u64(), Some(2));
}

#[test]
fn a_different_label_does_not_refuse() {
    let data = fresh("mol-guard-other-label");
    let path = write_formula(&data, "demo", &demo());
    let first = PourRequest {
        unique_label: Some("ws:k".to_string()),
        ..request("demo", &path)
    };
    pour(&data, &first);
    let second = PourRequest {
        unique_label: Some("ws:other".to_string()),
        ..request("demo", &path)
    };
    let outcome = pour(&data, &second);
    assert!(outcome.root.is_some());
    assert_eq!(issue_count(&data), 6);
}

#[test]
fn two_pours_without_the_flag_both_succeed() {
    let data = fresh("mol-guard-no-flag");
    let path = write_formula(&data, "demo", &demo());
    let req = request("demo", &path);
    let first = pour(&data, &req);
    let second = pour(&data, &req);
    assert_ne!(first.root, second.root);
    assert_eq!(issue_count(&data), 6);
}

#[test]
fn dry_run_runs_the_guard() {
    let data = fresh("mol-guard-dry-run");
    let path = write_formula(&data, "demo", &demo());
    let req = PourRequest {
        unique_label: Some("ws:k".to_string()),
        ..request("demo", &path)
    };
    let first = pour(&data, &req);
    let first_root = first.root.clone().expect("a first root id");
    let count_before = issue_count(&data);
    let notes_before = issue_notes(&data);

    let dry = PourRequest {
        dry_run: true,
        ..req
    };
    let err = pour_with(&data, &dry).expect_err("a dry run runs the guard");
    assert_eq!(err.exit_code(), 4, "got {err:?}");
    assert_eq!(err.code(), "molecule_exists");
    let details = err.details().expect("details");
    assert_eq!(
        details["existing"][0]["root"].as_str(),
        Some(first_root.as_str())
    );
    assert_eq!(issue_count(&data), count_before);
    assert_eq!(issue_notes(&data), notes_before);
}

#[test]
fn the_guard_matches_the_root_label_only() {
    let data = fresh("mol-guard-root-label-only");
    let path = write_formula(&data, "demo", &demo());
    let root = with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "hand-made".to_string(),
                type_: Some(MOLECULE_TYPE.to_string()),
                ..NewIssue::default()
            },
            "rbd",
            ACTOR,
            AT,
        )
    })
    .expect("create the hand-made root")
    .id;
    with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "hand-made child".to_string(),
                parent: Some(root.clone()),
                labels: vec!["ws:k".to_string()],
                ..NewIssue::default()
            },
            "rbd",
            ACTOR,
            AT,
        )
    })
    .expect("create the hand-made child");

    let req = PourRequest {
        unique_label: Some("ws:k".to_string()),
        ..request("demo", &path)
    };
    let outcome =
        pour_with(&data, &req).expect("the root has no label, so the guard does not fire");
    assert!(outcome.root.is_some());
}
