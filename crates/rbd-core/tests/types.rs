//! Issue types widened to the eight of ADR 0016: the one `TYPES` list, every
//! listed type accepted by `create`, and anything else refused as a usage
//! error (exit 2).

use std::path::PathBuf;

use rbd_core::{create_issue, update_issue, with_store_write, Error, IssueUpdate, NewIssue, TYPES};

/// The `data` directory of a fresh store directory, so the store's lock file
/// (`<root>/lock`) belongs to this test alone.
fn temp_data(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("rbd-types-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("create the temp vault");
    data
}

const AT: &str = "2026-12-29T12:00:00.000Z";

/// The eight types `TYPES` must name, in the documented order.
const EIGHT: &[&str] = &[
    "task", "bug", "feature", "epic", "chore", "decision", "spike", "story",
];

#[test]
fn all_eight_types_are_accepted() {
    assert_eq!(TYPES, EIGHT);
}

#[test]
fn create_accepts_every_listed_type() {
    let data = temp_data("create");
    with_store_write(&data, |conn| {
        for type_ in EIGHT {
            let new = NewIssue {
                title: format!("a {type_}"),
                type_: Some((*type_).to_string()),
                ..NewIssue::default()
            };
            let digest = create_issue(conn, &new, "rbd", "tester", AT)?;
            assert_eq!(digest.type_, *type_, "create -t {type_}");
        }
        Ok(())
    })
    .expect("create every listed type");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn update_accepts_every_listed_type() {
    let data = temp_data("update");
    with_store_write(&data, |conn| {
        let id = create_issue(
            conn,
            &NewIssue {
                title: "to retype".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            AT,
        )?
        .id;
        for type_ in EIGHT {
            let update = IssueUpdate {
                id: id.clone(),
                type_: Some((*type_).to_string()),
                ..IssueUpdate::default()
            };
            let digest = update_issue(conn, &update, AT)?;
            assert_eq!(digest.type_, *type_, "update --type {type_}");
        }
        Ok(())
    })
    .expect("update every listed type");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn unknown_type_is_usage_exit_2() {
    let data = temp_data("unknown");
    let err = with_store_write(&data, |conn| {
        let new = NewIssue {
            title: "T".to_string(),
            type_: Some("molecule".to_string()),
            ..NewIssue::default()
        };
        create_issue(conn, &new, "rbd", "tester", AT)
    })
    .expect_err("molecule is not a type yet");
    assert!(matches!(err, Error::Usage(_)), "{err:?}");
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message()
            .contains("task, bug, feature, epic, chore, decision, spike, story"),
        "the message names the eight types: {}",
        err.message()
    );
    let _ = std::fs::remove_dir_all(&data);
}
