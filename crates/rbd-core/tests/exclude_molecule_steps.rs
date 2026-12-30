//! The molecule-step exclusion on `list` and `ready` (ADR 0022): a step is an
//! issue with any `PARENT_OF` parent of type `molecule`, the filter runs in the
//! core filter before `limit`, it is display-only (an excluded step still
//! blocks) and `ready --mol` with the flag is a usage error.
mod common;

use std::path::{Path, PathBuf};

use common::{fresh, AT};
use rbd_core::{
    blocked_issues, create_issue, create_wisp, dep_add, list_issues, mol_ready, ready_issues,
    with_store_read, with_store_write, Digest, Error, ListFilter, NewIssue, MOLECULE_TYPE,
};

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

fn sorted_ids(rows: Vec<Digest>) -> Vec<String> {
    let mut ids: Vec<String> = rows.into_iter().map(|digest| digest.id).collect();
    ids.sort();
    ids
}

fn sorted(ids: Vec<String>) -> Vec<String> {
    let mut ids = ids;
    ids.sort();
    ids
}

fn list(data: &Path, filter: &ListFilter) -> Vec<Digest> {
    with_store_read(data, |conn| list_issues(conn, filter)).expect("list")
}

fn ready(data: &Path, filter: &ListFilter) -> Vec<Digest> {
    with_store_read(data, |conn| ready_issues(conn, filter)).expect("ready")
}

fn cleanup(data: PathBuf) {
    let _ = std::fs::remove_dir_all(data);
}

/// A step is excluded; a child of an epic is kept, a child of a step is kept
/// (one hop only) and the root is kept. Without the flag nothing changes.
#[test]
fn only_direct_children_of_a_molecule_root_are_excluded() {
    let data = fresh("exclude-steps-basic");
    let root = seed_root(&data, "superpowers-workflow");
    let step = seed_child(&data, &root, "Step one");
    let nested = seed_child(&data, &step, "Child of a step");
    let epic = seed_plain(&data, "An epic");
    let epic_child = seed_child(&data, &epic, "Child of an epic");

    let without = ListFilter::default();
    let with = ListFilter {
        exclude_molecule_steps: true,
        ..ListFilter::default()
    };

    // Without the flag the listing is unchanged: the root, the step, its child
    // and the epic with its child.
    assert_eq!(
        sorted_ids(list(&data, &without)),
        sorted(vec![
            root.clone(),
            step.clone(),
            nested.clone(),
            epic.clone(),
            epic_child.clone(),
        ])
    );

    // With the flag the step is gone; its own child, the epic's child and the
    // root stay.
    assert_eq!(
        sorted_ids(list(&data, &with)),
        sorted(vec![
            root.clone(),
            nested.clone(),
            epic.clone(),
            epic_child.clone(),
        ])
    );

    // `ready` inherits the filter through the same core filter: the step is
    // ready work without the flag and gone with it. The root is never ready.
    assert_eq!(
        sorted_ids(ready(&data, &without)),
        sorted(vec![
            step.clone(),
            nested.clone(),
            epic.clone(),
            epic_child.clone(),
        ])
    );
    assert_eq!(
        sorted_ids(ready(&data, &with)),
        sorted(vec![nested.clone(), epic.clone(), epic_child.clone()])
    );

    cleanup(data);
}

/// The root carries the `molecule` type, so it is listed under
/// `list --type molecule` with or without the flag.
#[test]
fn the_root_stays_in_a_type_molecule_listing() {
    let data = fresh("exclude-steps-root");
    let root = seed_root(&data, "superpowers-workflow");
    let _step = seed_child(&data, &root, "Step one");
    let with = ListFilter {
        type_: Some(MOLECULE_TYPE.to_string()),
        exclude_molecule_steps: true,
        ..ListFilter::default()
    };
    assert_eq!(sorted_ids(list(&data, &with)), vec![root.clone()]);
    cleanup(data);
}

/// A wisp has no parent, so `--include-wisps` with the flag keeps the wisp
/// rows while the step drops out.
#[test]
fn wisps_stay_in_a_listing_with_the_flag() {
    let data = fresh("exclude-steps-wisps");
    let root = seed_root(&data, "superpowers-workflow");
    let step = seed_child(&data, &root, "Step one");
    let plain = seed_plain(&data, "Work");
    let wisp = with_store_write(&data, |conn| {
        create_wisp(
            conn,
            &NewIssue {
                title: "Scratch".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            AT,
        )
    })
    .expect("create a wisp")
    .id;

    let with = ListFilter {
        include_wisps: true,
        exclude_molecule_steps: true,
        ..ListFilter::default()
    };
    assert_eq!(
        sorted_ids(list(&data, &with)),
        sorted(vec![root.clone(), plain.clone(), wisp.clone()])
    );
    assert!(!sorted_ids(list(&data, &with)).contains(&step));

    let ready_with = ListFilter {
        include_wisps: true,
        exclude_molecule_steps: true,
        ..ListFilter::default()
    };
    assert_eq!(
        sorted_ids(ready(&data, &ready_with)),
        sorted(vec![plain.clone(), wisp.clone()])
    );

    cleanup(data);
}

/// The exclusion runs in the core filter before `limit`, so the limit counts
/// the rows that remain.
#[test]
fn the_limit_counts_the_rows_left() {
    let data = fresh("exclude-steps-limit");
    let root = seed_root(&data, "superpowers-workflow");
    // The step sorts first (priority 0), so it is inside any limit of four
    // unless the exclusion removes it before the limit is applied.
    let step = seed(
        &data,
        NewIssue {
            title: "Step one".to_string(),
            parent: Some(root.clone()),
            priority: Some(0),
            ..NewIssue::default()
        },
    );
    let plain: Vec<String> = (0..3)
        .map(|n| seed_plain(&data, &format!("Work {n}")))
        .collect();

    let filter = ListFilter {
        exclude_molecule_steps: true,
        limit: Some(4),
        ..ListFilter::default()
    };
    let rows = list(&data, &filter);
    // The root and the three plain issues fill all four slots: the exclusion
    // happened before the limit, so the step never consumed one.
    assert_eq!(rows.len(), 4, "the limit counts the rows left");
    for row in &rows {
        assert!(
            row.id == root || plain.contains(&row.id),
            "unexpected row {row:?}"
        );
        assert_ne!(row.id, step);
    }

    // Without the flag the same limit is filled by the step (priority 0, so
    // it sorts first), the root and two plain issues.
    let unfiltered = ListFilter {
        limit: Some(4),
        ..ListFilter::default()
    };
    let all = list(&data, &unfiltered);
    assert_eq!(all.len(), 4);
    assert!(all.iter().any(|row| row.id == step), "{all:?}");
    cleanup(data);
}

/// The flag is a display filter only: an excluded step still blocks, so an
/// ordinary issue behind a step stays out of `ready` and `blocked` names the
/// step as its blocker.
#[test]
fn an_excluded_step_still_blocks() {
    let data = fresh("exclude-steps-blocking");
    let root = seed_root(&data, "superpowers-workflow");
    let step = seed_child(&data, &root, "Step one");
    let plain = seed_plain(&data, "Blocked by a step");
    with_store_write(&data, |conn| {
        dep_add(conn, &step, "blocks", &plain, "tester", AT)
    })
    .expect("add the blocks edge");

    let with = ListFilter {
        exclude_molecule_steps: true,
        ..ListFilter::default()
    };

    // The blocked issue is not ready with the flag either.
    let ready_ids = sorted_ids(ready(&data, &with));
    assert!(!ready_ids.contains(&plain), "a blocked issue stays out");
    assert!(!ready_ids.contains(&step), "the step is excluded");

    // `blocked` is unchanged: the plain issue is blocked and names the step.
    let blocked = with_store_read(&data, blocked_issues).expect("blocked");
    let entry = blocked
        .iter()
        .find(|blocked| blocked.digest.id == plain)
        .expect("the plain issue is blocked");
    assert_eq!(entry.digest.blocked_by, vec![step.clone()]);

    cleanup(data);
}

/// A child a merge left with two `PARENT_OF` parents is a step when either
/// parent is a molecule: the set is read over every parent edge, not the
/// digest's single `parent` field.
#[test]
fn a_child_with_two_parents_is_a_step_when_either_is_a_molecule() {
    let data = fresh("exclude-steps-two-parents");
    let root = seed_root(&data, "superpowers-workflow");
    let step = seed_child(&data, &root, "Step one");
    let plain = seed_plain(&data, "A second parent");

    // A second PARENT_OF parent that is an ordinary issue: the digest's single
    // `parent` field may name this one now, but the exclusion reads every edge.
    with_store_write(&data, |conn| {
        conn.query_with_params(
            "MATCH (p:Issue {name: $p}), (c:Issue {name: $c}) \
             CREATE (p)-[:PARENT_OF {created_at: $at, created_by: 'tester'}]->(c)",
            common::params(&[
                ("p", common::text(&plain)),
                ("c", common::text(&step)),
                ("at", common::text(AT)),
            ]),
        )
        .map_err(|err| Error::Unexpected(err.to_string()))?;
        Ok::<(), Error>(())
    })
    .expect("add the second parent edge");

    let with = ListFilter {
        exclude_molecule_steps: true,
        ..ListFilter::default()
    };
    let ids = sorted_ids(list(&data, &with));
    assert!(!ids.contains(&step), "the step is excluded");
    assert!(ids.contains(&plain), "the plain issue stays");
    assert!(ids.contains(&root), "the root stays");

    cleanup(data);
}

/// `ready --mol` together with `--exclude-molecule-steps` is a usage error
/// (exit 2; `usage` over MCP) because the combination selects steps and
/// excludes them.
#[test]
fn ready_mol_with_the_flag_is_a_usage_error() {
    let data = fresh("exclude-steps-mol");
    let root = seed_root(&data, "superpowers-workflow");
    let _step = seed_child(&data, &root, "Step one");

    let filter = ListFilter {
        exclude_molecule_steps: true,
        ..ListFilter::default()
    };
    for target in [root.as_str(), "wrong"] {
        let err = with_store_read(&data, |conn| mol_ready(conn, target, &filter))
            .expect_err("--mol with the flag is a usage error");
        assert_eq!(err.code(), "usage", "{target}");
        assert_eq!(
            err.message(),
            "--exclude-molecule-steps cannot be combined with --mol"
        );
    }

    // Without the flag the same call works.
    let ok = with_store_read(&data, |conn| mol_ready(conn, &root, &ListFilter::default()))
        .expect("mol_ready without the flag");
    assert_eq!(ok.ready_steps, 1);

    cleanup(data);
}
