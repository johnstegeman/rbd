//! The `molecule` issue type and the container rules (spec: molecules and
//! formulas, "Data model"): a root is a container — never in `ready`, never in
//! `blocked`, never claimable — while a step (an Issue whose parent is a
//! molecule root) is ordinary work.
mod common;

use std::path::{Path, PathBuf};

use common::fresh;
use rbd_core::{
    add_gate, blocked_issues, claim_issue, close_issues, create_issue, dep_add, list_issues,
    ready_issues, with_store_read, with_store_write, Error, ListFilter, NewIssue, MOLECULE_TYPE,
};

const AT: &str = "2026-12-30T09:00:00.000Z";
const LATER: &str = "2026-12-30T09:10:00.000Z";

/// Create one issue in its own write and return its id.
fn seed(data: &Path, new: NewIssue) -> String {
    with_store_write(data, |conn| create_issue(conn, &new, "rbd", "tester", AT))
        .expect("create an issue")
        .id
}

/// A molecule root: the type under test, nothing else set.
fn seed_root(data: &Path, title: &str) -> String {
    seed(
        data,
        NewIssue {
            title: title.to_string(),
            type_: Some(MOLECULE_TYPE.to_string()),
            ..NewIssue::default()
        },
    )
}

/// A plain issue, parent and type unset.
fn seed_plain(data: &Path, title: &str) -> String {
    seed(
        data,
        NewIssue {
            title: title.to_string(),
            ..NewIssue::default()
        },
    )
}

/// A child of `parent` with its default (`task`) type.
fn seed_child(data: &Path, parent: &str, title: &str) -> String {
    seed(
        data,
        NewIssue {
            title: title.to_string(),
            parent: Some(parent.to_string()),
            ..NewIssue::default()
        },
    )
}

fn ready_ids(data: &Path) -> Vec<String> {
    with_store_read(data, |conn| ready_issues(conn, &ListFilter::default()))
        .expect("ready")
        .into_iter()
        .map(|digest| digest.id)
        .collect()
}

fn blocked_ids(data: &Path) -> Vec<String> {
    with_store_read(data, blocked_issues)
        .expect("blocked")
        .into_iter()
        .map(|blocked| blocked.digest.id)
        .collect()
}

fn cleanup(data: PathBuf) {
    let _ = std::fs::remove_dir_all(data);
}

#[test]
fn create_a_molecule_and_list_it_by_type() {
    let data = fresh("molecule-create");
    let root = with_store_write(&data, |conn| {
        let digest = create_issue(
            conn,
            &NewIssue {
                title: "superpowers-workflow".to_string(),
                type_: Some("molecule".to_string()),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            AT,
        )?;
        assert_eq!(digest.type_, MOLECULE_TYPE, "{digest:?}");
        Ok(digest.id)
    })
    .expect("create -t molecule succeeds");
    let plain = seed_plain(&data, "An ordinary issue");

    let roots: Vec<String> = with_store_read(&data, |conn| {
        list_issues(
            conn,
            &ListFilter {
                type_: Some("molecule".to_string()),
                ..ListFilter::default()
            },
        )
    })
    .expect("list --type molecule")
    .into_iter()
    .map(|digest| digest.id)
    .collect();
    assert_eq!(roots, vec![root.clone()], "only the root carries the type");
    assert!(!roots.contains(&plain));

    cleanup(data);
}

#[test]
fn a_molecule_root_is_never_ready() {
    let data = fresh("molecule-ready");
    let root = seed_root(&data, "superpowers-workflow");
    let plain = seed_plain(&data, "An ordinary issue");

    let ready = ready_ids(&data);
    assert!(
        !ready.contains(&root),
        "an open root with no blockers is not ready: {ready:?}"
    );
    assert!(
        ready.contains(&plain),
        "a plain open issue in the same store is ready: {ready:?}"
    );

    cleanup(data);
}

#[test]
fn a_molecule_root_is_never_blocked() {
    let data = fresh("molecule-blocked");
    let root = seed_root(&data, "superpowers-workflow");
    let blocker = seed_plain(&data, "A blocker");
    let blocked_plain = seed_plain(&data, "A plain blocked issue");
    let gated_plain = seed_plain(&data, "A plain gated issue");
    with_store_write(&data, |conn| {
        dep_add(conn, &blocker, "blocks", &root, "tester", AT)?;
        add_gate(conn, &root, None, "human", "tester", AT)?;
        dep_add(conn, &blocker, "blocks", &blocked_plain, "tester", AT)?;
        add_gate(conn, &gated_plain, None, "human", "tester", AT)?;
        Ok(())
    })
    .expect("block and gate the root, block a plain issue and gate another");

    let blocked = blocked_ids(&data);
    assert!(
        !blocked.contains(&root),
        "a blocked and gated root is still not in blocked: {blocked:?}"
    );
    assert!(
        blocked.contains(&blocked_plain),
        "a plain blocked issue is still returned: {blocked:?}"
    );
    assert!(
        blocked.contains(&gated_plain),
        "a plain gated issue is still returned (the gate half has its own \
         positive control): {blocked:?}"
    );

    cleanup(data);
}

#[test]
fn claim_refuses_a_molecule_root() {
    let data = fresh("molecule-claim");
    let root = seed_root(&data, "superpowers-workflow");
    let plain = seed_plain(&data, "An ordinary issue");

    let err = with_store_write(&data, |conn| claim_issue(conn, &root, "tester", AT))
        .expect_err("a molecule root cannot be claimed");
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert!(
        err.message().contains("molecule root"),
        "the message says it is a molecule root: {}",
        err.message()
    );

    let claimed = with_store_write(&data, |conn| claim_issue(conn, &plain, "tester", AT))
        .expect("a plain open issue is still claimable");
    assert_eq!(claimed.digest.status, "in_progress", "{claimed:?}");

    cleanup(data);
}

#[test]
fn a_step_is_ordinary_work() {
    let data = fresh("molecule-step");
    let root = seed_root(&data, "superpowers-workflow");
    let step = seed_child(&data, &root, "Step A");
    assert!(
        step.starts_with(&root),
        "a step is a child of the root: {step}"
    );

    let ready = ready_ids(&data);
    assert!(
        ready.contains(&step),
        "an unblocked step is ready: {ready:?}"
    );
    assert!(!ready.contains(&root), "the root is not: {ready:?}");

    let claimed = with_store_write(&data, |conn| claim_issue(conn, &step, "tester", AT))
        .expect("a step is claimable");
    assert_eq!(claimed.digest.status, "in_progress", "{claimed:?}");

    let blocked_step = seed_child(&data, &root, "Step B");
    let blocker = seed_plain(&data, "A blocker");
    with_store_write(&data, |conn| {
        dep_add(conn, &blocker, "blocks", &blocked_step, "tester", LATER)
    })
    .expect("block the second step");

    let blocked = blocked_ids(&data);
    assert!(
        blocked.contains(&blocked_step),
        "a blocked step is in blocked: {blocked:?}"
    );
    assert!(!blocked.contains(&root), "the root is not: {blocked:?}");
    assert!(
        !ready_ids(&data).contains(&blocked_step),
        "a blocked step is not ready"
    );

    cleanup(data);
}

#[test]
fn closing_a_root_with_open_steps_warns_and_closes() {
    let data = fresh("molecule-close");
    let root = seed_root(&data, "superpowers-workflow");
    let step = seed_child(&data, &root, "Step A");

    let batch = with_store_write(&data, |conn| {
        close_issues(conn, std::slice::from_ref(&root), None, false, LATER)
    })
    .expect("closing a root with an open step is a warning, not a refusal");
    assert!(batch.refused.is_empty(), "{batch:?}");
    assert_eq!(
        batch
            .closed
            .iter()
            .map(|d| d.id.as_str())
            .collect::<Vec<_>>(),
        vec![root.as_str()]
    );
    assert_eq!(batch.closed[0].status, "closed", "{batch:?}");
    assert_eq!(
        batch.warnings.len(),
        1,
        "one warning names the open step: {batch:?}"
    );
    assert_eq!(batch.warnings[0].id, root, "{batch:?}");
    assert_eq!(batch.warnings[0].children, vec![step.clone()], "{batch:?}");

    cleanup(data);
}
