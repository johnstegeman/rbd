//! The `--unique-label` pour guard (spec: molecules-and-formulas, "Pour →
//! `--unique-label L`", clarifications 1 and 2, and Review Focus 4): a second
//! unfinished molecule carrying the label is refused with exit 4
//! `molecule_exists`, details `{"existing": [{root, title, status, progress}]}`,
//! the flag implies `--label`, and a dry run runs the guard too.

mod common;

use std::path::Path;

use common::{
    demo_formula, fresh, issue_count, issue_notes, shown, step_ids, store_dir, write_formula,
    ACTOR, AT,
};
use rbd_core::{
    close_issue_unchecked, create_issue, mol_pour, with_store_write, NewIssue, PourOutcome,
    PourRequest, Result, MOLECULE_TYPE,
};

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

#[test]
fn the_guard_refuses_a_second_pour() {
    let data = fresh("mol-guard-second");
    let path = write_formula(&data, "demo", &demo_formula());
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
    let path = write_formula(&data, "demo", &demo_formula());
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
    let path = write_formula(&data, "demo", &demo_formula());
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
    let path = write_formula(&data, "demo", &demo_formula());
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
    let path = write_formula(&data, "demo", &demo_formula());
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
    let path = write_formula(&data, "demo", &demo_formula());
    let req = request("demo", &path);
    let first = pour(&data, &req);
    let second = pour(&data, &req);
    assert_ne!(first.root, second.root);
    assert_eq!(issue_count(&data), 6);
}

#[test]
fn dry_run_runs_the_guard() {
    let data = fresh("mol-guard-dry-run");
    let path = write_formula(&data, "demo", &demo_formula());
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
    let path = write_formula(&data, "demo", &demo_formula());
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

#[test]
fn the_guard_lists_every_matching_molecule_sorted_by_root() {
    let data = fresh("mol-guard-many");
    let path = write_formula(&data, "demo", &demo_formula());
    // Two unfinished molecules carry the label, neither poured with the guard.
    let labelled = PourRequest {
        labels: vec!["ws:k".to_string()],
        ..request("demo", &path)
    };
    let first = pour(&data, &labelled);
    let second = pour(&data, &labelled);
    let mut roots = vec![
        first.root.clone().expect("a first root id"),
        second.root.clone().expect("a second root id"),
    ];
    roots.sort();

    let err = pour_with(
        &data,
        &PourRequest {
            unique_label: Some("ws:k".to_string()),
            ..request("demo", &path)
        },
    )
    .expect_err("two unfinished molecules carry the label, so the guard refuses");

    assert_eq!(err.exit_code(), 4, "got {err:?}");
    assert_eq!(err.code(), "molecule_exists");
    let details = err.details().expect("the refusal carries details");
    let existing = details["existing"]
        .as_array()
        .expect("details.existing is an array");
    let listed: Vec<&str> = existing
        .iter()
        .map(|entry| entry["root"].as_str().expect("a root id"))
        .collect();
    let expected: Vec<&str> = roots.iter().map(String::as_str).collect();
    assert_eq!(
        listed, expected,
        "both matches are listed, sorted by root id: {details}"
    );
    for root in &roots {
        assert!(
            err.message().contains(root),
            "message {:?} should name the existing root {root}",
            err.message()
        );
    }
    assert_eq!(issue_count(&data), 6, "the refused pour wrote nothing");
}

#[test]
fn the_guard_ignores_a_plain_issue_carrying_the_label() {
    let data = fresh("mol-guard-plain-label");
    let path = write_formula(&data, "demo", &demo_formula());
    with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "hand-made".to_string(),
                labels: vec!["ws:k".to_string()],
                ..NewIssue::default()
            },
            "rbd",
            ACTOR,
            AT,
        )
    })
    .expect("create a plain labelled issue");

    let req = PourRequest {
        unique_label: Some("ws:k".to_string()),
        ..request("demo", &path)
    };
    let outcome = pour_with(&data, &req)
        .expect("a plain task with the label is not a molecule, so the guard does not fire");
    assert!(outcome.root.is_some());
}
