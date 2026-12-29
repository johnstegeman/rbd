//! The close guard (ADR 0016): `close` refuses an issue with an open direct
//! `BLOCKS` blocker or a pending gate, unless `force` is given.

mod common;

use std::path::Path;

use common::{temp_data, NOW};
use rbd_core::{
    add_gate, close_issue, close_issue_unchecked, conflicts_path, create_issue, dep_add,
    list_gates, show_issue, update_issue, with_store_read, with_store_write, Error, IssueUpdate,
    NewIssue,
};
use serde_json::json;

const NOW2: &str = "2026-12-22T17:52:02.000Z";
const NOW3: &str = "2026-12-22T17:52:03.000Z";

/// Create one issue at `NOW` and return its id.
fn seed(data: &Path, title: &str, parent: Option<&str>) -> String {
    with_store_write(data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: title.to_string(),
                parent: parent.map(str::to_string),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            NOW,
        )
    })
    .expect("create an issue")
    .id
}

#[test]
fn closing_with_an_open_blocker_is_blocked() {
    let data = temp_data("close-guard-blocker");
    let b = seed(&data, "Blocker", None);
    let a = seed(&data, "Blocked", None);
    with_store_write(&data, |conn| dep_add(conn, &b, "blocks", &a, "tester", NOW))
        .expect("add the blocking edge");

    let err = with_store_write(&data, |conn| close_issue(conn, &a, None, false, NOW2))
        .expect_err("a blocked issue cannot be closed");
    assert_eq!(err.exit_code(), 4, "{err:?}");
    assert_eq!(err.code(), "blocked");
    assert!(
        matches!(&err, Error::Detailed { error, .. } if matches!(**error, Error::Blocked(_))),
        "the refusal is Error::Blocked carrying details: {err:?}"
    );
    assert!(!err.retryable());
    assert_eq!(
        err.message(),
        format!("cannot close blocked issue {a}: blocked by [{b}] (use --force to override)")
    );
    assert_eq!(
        err.details(),
        Some(&json!({
            "closed": [],
            "refused": [{"id": a, "blockers": [b], "gates": []}]
        }))
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn closing_with_a_pending_gate_is_blocked() {
    let data = temp_data("close-guard-gate");
    let a = seed(&data, "Gated", None);
    let gate = with_store_write(&data, |conn| {
        add_gate(conn, &a, None, "human", "tester", NOW)
    })
    .expect("add a gate");

    let err = with_store_write(&data, |conn| close_issue(conn, &a, None, false, NOW2))
        .expect_err("a gated issue cannot be closed");
    assert_eq!(err.exit_code(), 4, "{err:?}");
    assert_eq!(err.code(), "blocked");
    assert_eq!(
        err.message(),
        format!(
            "cannot close blocked issue {a}: held by gate [{}] (use --force to override)",
            gate.id
        )
    );
    assert_eq!(
        err.details(),
        Some(&json!({
            "closed": [],
            "refused": [{
                "id": a,
                "blockers": [],
                "gates": [{"id": gate.id, "type": "human", "reason": null}]
            }]
        }))
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn the_message_names_blockers_and_gates() {
    let data = temp_data("close-guard-message");
    let y = seed(&data, "Y", None);
    let z = seed(&data, "Z", None);
    let a = seed(&data, "A", None);
    let gate = with_store_write(&data, |conn| {
        dep_add(conn, &y, "blocks", &a, "tester", NOW)?;
        dep_add(conn, &z, "blocks", &a, "tester", NOW)?;
        add_gate(conn, &a, Some("owner review"), "human", "tester", NOW)
    })
    .expect("blockers and a gate");

    let err = with_store_write(&data, |conn| close_issue(conn, &a, None, false, NOW2))
        .expect_err("a blocked, gated issue cannot be closed");
    let mut blockers = vec![y.clone(), z.clone()];
    blockers.sort();
    assert_eq!(
        err.message(),
        format!(
            "cannot close blocked issue {a}: blocked by [{}], held by gate [{}] \
             (use --force to override)",
            blockers.join(" "),
            gate.id
        )
    );
    assert_eq!(
        err.details(),
        Some(&json!({
            "closed": [],
            "refused": [{
                "id": a,
                "blockers": blockers,
                "gates": [{"id": gate.id, "type": "human", "reason": "owner review"}]
            }]
        }))
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn force_closes_a_gated_issue_and_leaves_the_gate_pending() {
    let data = temp_data("close-guard-force");
    let a = seed(&data, "Gated", None);
    let gate = with_store_write(&data, |conn| {
        add_gate(conn, &a, None, "human", "tester", NOW)
    })
    .expect("add a gate");

    let digest = with_store_write(&data, |conn| close_issue(conn, &a, None, true, NOW2))
        .expect("--force closes a gated issue");
    assert_eq!(digest.status, "closed");
    let gates = with_store_read(&data, |conn| list_gates(conn, None, true)).expect("list gates");
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0].id, gate.id);
    assert_eq!(gates[0].state, "pending", "the gate is left untouched");
    assert!(
        !conflicts_path(&data).exists(),
        "a forced close records nothing in conflicts.jsonl"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn open_children_close_with_a_warning() {
    let data = temp_data("close-guard-children");
    let parent = seed(&data, "Parent", None);
    let child = seed(&data, "Child", Some(&parent));

    let digest = with_store_write(&data, |conn| close_issue(conn, &parent, None, false, NOW2))
        .expect("an issue with open children closes");
    assert_eq!(digest.status, "closed");
    let shown = with_store_read(&data, |conn| show_issue(conn, &child, false)).expect("show");
    assert_eq!(shown.status, "open", "the child is only warned about");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn waits_for_and_ancestors_do_not_refuse() {
    let data = temp_data("close-guard-waits");
    let awaited = seed(&data, "Awaited", None);
    let waiter = seed(&data, "Waiting", None);
    with_store_write(&data, |conn| {
        dep_add(conn, &waiter, "waits_for", &awaited, "tester", NOW)
    })
    .expect("add the waits_for edge");

    let closed = with_store_write(&data, |conn| close_issue(conn, &waiter, None, false, NOW2))
        .expect("WAITS_FOR does not refuse");
    assert_eq!(closed.status, "closed");

    let ancestor = seed(&data, "Ancestor", None);
    let descendant = seed(&data, "Descendant", Some(&ancestor));
    let closed = with_store_write(&data, |conn| {
        close_issue(conn, &descendant, None, false, NOW3)
    })
    .expect("an open ancestor does not refuse");
    assert_eq!(closed.status, "closed");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn closing_a_closed_issue_is_a_no_op() {
    let data = temp_data("close-guard-noop");
    let a = seed(&data, "Done", None);
    with_store_write(&data, |conn| close_issue(conn, &a, None, false, NOW)).expect("close");
    let before = with_store_read(&data, |conn| show_issue(conn, &a, false)).expect("show");

    let again = with_store_write(&data, |conn| close_issue(conn, &a, None, false, NOW2))
        .expect("closing a closed issue is a no-op success");
    assert_eq!(again.status, "closed");
    assert_eq!(before.updated_at, NOW);
    assert_eq!(again.updated_at, NOW, "updated_at is untouched");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn unchecked_close_ignores_the_guard() {
    let data = temp_data("close-guard-unchecked");
    let b = seed(&data, "Blocker", None);
    let a = seed(&data, "Held", None);
    with_store_write(&data, |conn| {
        dep_add(conn, &b, "blocks", &a, "tester", NOW)?;
        add_gate(conn, &a, None, "human", "tester", NOW)?;
        Ok::<(), Error>(())
    })
    .expect("a blocker and a gate");

    let digest = with_store_write(&data, |conn| close_issue_unchecked(conn, &a, None, NOW2))
        .expect("the unchecked close ignores the guard");
    assert_eq!(digest.status, "closed");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn the_guard_sees_in_progress_and_deferred_issues() {
    let data = temp_data("close-guard-statuses");
    let blocker = seed(&data, "Blocker", None);
    for status in ["in_progress", "deferred"] {
        let id = seed(&data, status, None);
        with_store_write(&data, |conn| {
            update_issue(
                conn,
                &IssueUpdate {
                    id: id.clone(),
                    status: Some(status.to_string()),
                    ..IssueUpdate::default()
                },
                NOW,
            )?;
            dep_add(conn, &blocker, "blocks", &id, "tester", NOW)
        })
        .expect("set the status and the blocker");

        let err = with_store_write(&data, |conn| close_issue(conn, &id, None, false, NOW2))
            .expect_err("a blocked issue is refused in any non-closed status");
        assert_eq!(err.code(), "blocked", "{status}: {err:?}");
        assert_eq!(err.exit_code(), 4, "{status}: {err:?}");
    }
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_blocker_closed_before_the_call_does_not_refuse() {
    let data = temp_data("close-guard-closed-blocker");
    let b = seed(&data, "Blocker", None);
    let a = seed(&data, "Blocked", None);
    with_store_write(&data, |conn| dep_add(conn, &b, "blocks", &a, "tester", NOW))
        .expect("add the blocking edge");

    with_store_write(&data, |conn| close_issue(conn, &b, None, false, NOW2))
        .expect("close the blocker");
    let closed = with_store_write(&data, |conn| close_issue(conn, &a, None, false, NOW3))
        .expect("a closed blocker no longer refuses");
    assert_eq!(closed.status, "closed");
    let _ = std::fs::remove_dir_all(&data);
}
