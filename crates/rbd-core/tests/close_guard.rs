//! The close guard (ADR 0016): `close` refuses an issue with an open direct
//! `BLOCKS` blocker or a pending gate, unless `force` is given.

mod common;

use std::path::Path;

use common::{temp_data, NOW};
use rbd_core::{
    add_gate, close_issue, close_issue_unchecked, close_issues, conflicts_path, create_issue,
    dep_add, list_gates, reopen_issues, show_issue, update_issue, with_store_read,
    with_store_write, Error, IssueUpdate, NewIssue,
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
fn open_children_do_not_refuse_the_close() {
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
fn a_child_closed_in_the_same_batch_produces_no_warning() {
    let data = temp_data("close-guard-child-in-batch");
    let parent = seed(&data, "Parent", None);
    // A child id is `<parent>.<n>`, so the parent always walks first and the
    // warning recorded when it closes must be filtered by what the batch
    // closes.
    let child = seed(&data, "Child", Some(&parent));
    assert!(parent < child, "the parent walks before its child");

    let batch = with_store_write(&data, |conn| {
        close_issues(conn, &[parent.clone(), child.clone()], None, false, NOW2)
    })
    .expect("a parent and its child close in one batch");
    assert!(batch.refused.is_empty(), "{:?}", batch.refused);
    assert!(batch.warnings.is_empty(), "{:?}", batch.warnings);
    let closed: Vec<&str> = batch
        .closed
        .iter()
        .map(|digest| digest.id.as_str())
        .collect();
    assert_eq!(closed, vec![parent.as_str(), child.as_str()]);
    let shown = with_store_read(&data, |conn| show_issue(conn, &child, false)).expect("show");
    assert_eq!(shown.status, "closed", "the child closed in the same batch");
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
fn transitive_blockers_and_waiters_do_not_refuse() {
    let data = temp_data("close-guard-transitive");
    // A blocks B, B blocks C and X waits for B: C is transitively blocked by
    // A, and B has an incoming WAITS_FOR from X.
    let a = seed(&data, "A", None);
    let b = seed(&data, "B", None);
    let c = seed(&data, "C", None);
    let x = seed(&data, "X", None);
    with_store_write(&data, |conn| {
        dep_add(conn, &a, "blocks", &b, "tester", NOW)?;
        dep_add(conn, &b, "blocks", &c, "tester", NOW)?;
        dep_add(conn, &x, "waits_for", &b, "tester", NOW)
    })
    .expect("A blocks B, B blocks C and X waits for B");

    // Only a direct open BLOCKS blocker refuses: A's transitive dependent C
    // does not refuse A's close.
    let closed = with_store_write(&data, |conn| close_issue(conn, &a, None, false, NOW2))
        .expect("a transitive blocker closes");
    assert_eq!(closed.status, "closed");

    // B's blocker A is closed and X's incoming WAITS_FOR does not refuse.
    let closed = with_store_write(&data, |conn| close_issue(conn, &b, None, false, NOW2))
        .expect("an incoming WAITS_FOR does not refuse");
    assert_eq!(closed.status, "closed");
    let shown = with_store_read(&data, |conn| show_issue(conn, &c, false)).expect("show c");
    assert_eq!(shown.status, "open", "the dependent C is left open");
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

#[test]
fn close_order_is_independent() {
    let mut results = Vec::new();
    for order in ["a-then-b", "b-then-a"] {
        let data = temp_data(&format!("close-guard-order-{order}"));
        // Seed ids until the blocked id sorts before its blocker, so a plain
        // id-ordered walk cannot pass the order assertion below by accident.
        let (a, b) = loop {
            let a = seed(&data, "A", None);
            let b = seed(&data, "B", None);
            if b < a {
                break (a, b);
            }
        };
        with_store_write(&data, |conn| dep_add(conn, &a, "blocks", &b, "tester", NOW))
            .expect("add the blocking edge");
        let ids = if order == "a-then-b" {
            vec![a.clone(), b.clone()]
        } else {
            vec![b.clone(), a.clone()]
        };
        let batch = with_store_write(&data, |conn| close_issues(conn, &ids, None, false, NOW2))
            .expect("a closed blocker and its dependent both close");
        assert!(batch.refused.is_empty(), "{order}: {:?}", batch.refused);
        assert!(batch.warnings.is_empty(), "{order}: {:?}", batch.warnings);
        assert!(
            batch.closed.iter().all(|d| d.status == "closed"),
            "{order}: {:?}",
            batch.closed
        );
        let order_closed: Vec<&str> = batch
            .closed
            .iter()
            .map(|digest| {
                if digest.id == a {
                    "a"
                } else if digest.id == b {
                    "b"
                } else {
                    "?"
                }
            })
            .collect();
        assert_eq!(
            order_closed,
            vec!["a", "b"],
            "{order}: the blocker closes before its dependent"
        );
        results.push(order_closed);
        let _ = std::fs::remove_dir_all(&data);
    }
    assert_eq!(
        results[0], results[1],
        "the argument order does not change what closes"
    );
}

#[test]
fn a_refused_blocker_keeps_its_dependent_refused() {
    let data = temp_data("close-guard-refused-blocker");
    let z = seed(&data, "External Z", None);
    let a = seed(&data, "A", None);
    let b = seed(&data, "B", None);
    with_store_write(&data, |conn| {
        dep_add(conn, &z, "blocks", &a, "tester", NOW)?;
        dep_add(conn, &a, "blocks", &b, "tester", NOW)
    })
    .expect("Z blocks A and A blocks B");

    let batch = with_store_write(&data, |conn| {
        close_issues(conn, &[a.clone(), b.clone()], None, false, NOW2)
    })
    .expect("the batch reports its refusals");
    assert!(batch.closed.is_empty(), "{:?}", batch.closed);
    assert!(batch.warnings.is_empty(), "{:?}", batch.warnings);
    let refused: Vec<&str> = batch.refused.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(refused, vec![a.as_str(), b.as_str()]);
    assert_eq!(batch.refused[0].blockers, vec![z.clone()]);
    assert_eq!(batch.refused[1].blockers, vec![a.clone()]);
    assert!(batch
        .refused
        .iter()
        .all(|r| r.gates.is_empty() && r.error.is_none()));

    // The dependent is still open and the single close refuses with exit 4.
    let err = with_store_write(&data, |conn| close_issue(conn, &b, None, false, NOW2))
        .expect_err("b is still blocked by the refused a");
    assert_eq!(err.exit_code(), 4, "{err:?}");
    assert_eq!(err.code(), "blocked");
    assert_eq!(
        err.details(),
        Some(&json!({
            "closed": [],
            "refused": [{"id": b, "blockers": [a], "gates": []}]
        }))
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn already_closed_id_in_the_batch_counts_as_closed() {
    let data = temp_data("close-guard-batch-closed");
    let a = seed(&data, "A", None);
    let b = seed(&data, "B", None);
    with_store_write(&data, |conn| dep_add(conn, &a, "blocks", &b, "tester", NOW))
        .expect("add the blocking edge");
    let first = with_store_write(&data, |conn| close_issue(conn, &a, None, false, NOW2))
        .expect("close a before the batch");
    assert_eq!(first.updated_at, NOW2);

    let batch = with_store_write(&data, |conn| {
        close_issues(conn, &[a.clone(), b.clone()], None, false, NOW3)
    })
    .expect("a already closed counts as closed for b");
    assert!(batch.refused.is_empty(), "{:?}", batch.refused);
    assert!(batch.warnings.is_empty(), "{:?}", batch.warnings);
    let closed: Vec<String> = batch.closed.iter().map(|d| d.id.clone()).collect();
    assert_eq!(closed, vec![a.clone(), b.clone()]);
    let a_digest = batch
        .closed
        .iter()
        .find(|d| d.id == a)
        .expect("a appears in closed");
    assert_eq!(a_digest.updated_at, NOW2, "a was not rewritten");
    assert_eq!(a_digest.status, "closed");
    let shown_a = with_store_read(&data, |conn| show_issue(conn, &a, false)).expect("show a");
    assert_eq!(shown_a.updated_at, NOW2, "a's updated_at is untouched");
    let shown_b = with_store_read(&data, |conn| show_issue(conn, &b, false)).expect("show b");
    assert_eq!(shown_b.status, "closed");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn missing_id_fails_the_whole_batch() {
    let data = temp_data("close-guard-missing-id");
    let a = seed(&data, "A", None);
    let err = with_store_write(&data, |conn| {
        close_issues(
            conn,
            &[a.clone(), "rbd-ffff".to_string()],
            None,
            false,
            NOW2,
        )
    })
    .expect_err("a missing id fails the whole batch");
    assert_eq!(err.exit_code(), 3, "{err:?}");
    assert_eq!(err.code(), "not_found");
    let shown = with_store_read(&data, |conn| show_issue(conn, &a, false)).expect("show a");
    assert_eq!(shown.status, "open", "nothing was written");

    let err = with_store_write(&data, |conn| {
        close_issues(
            conn,
            &[a.clone(), "not a valid id".to_string()],
            None,
            false,
            NOW2,
        )
    })
    .expect_err("a malformed id fails the whole batch");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert_eq!(err.code(), "validation");
    let shown = with_store_read(&data, |conn| show_issue(conn, &a, false)).expect("show a");
    assert_eq!(shown.status, "open", "nothing was written");

    let err = with_store_write(&data, |conn| {
        reopen_issues(conn, &[a.clone(), "rbd-ffff".to_string()], NOW2)
    })
    .expect_err("a missing id fails the whole reopen batch");
    assert_eq!(err.exit_code(), 3, "{err:?}");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn reopen_issues_reopens_several_and_refuses_an_open_one() {
    let data = temp_data("close-guard-reopen-batch");
    let a = seed(&data, "A", None);
    let b = seed(&data, "B", None);
    with_store_write(&data, |conn| {
        close_issues(conn, &[a.clone(), b.clone()], None, false, NOW2)
    })
    .expect("close a and b");

    let batch = with_store_write(&data, |conn| {
        reopen_issues(conn, &[a.clone(), b.clone()], NOW3)
    })
    .expect("reopen a and b");
    assert!(batch.refused.is_empty(), "{:?}", batch.refused);
    let reopened: Vec<String> = batch.reopened.iter().map(|d| d.id.clone()).collect();
    assert_eq!(reopened, vec![a.clone(), b.clone()]);
    assert!(batch.reopened.iter().all(|d| d.status == "open"));
    let shown = with_store_read(&data, |conn| show_issue(conn, &a, false)).expect("show a");
    assert_eq!(shown.status, "open");

    // A batch with one closed and one open id reopens the closed one and
    // refuses the open one with `conflict`.
    let closed = seed(&data, "Closed", None);
    let open = seed(&data, "Open", None);
    with_store_write(&data, |conn| close_issue(conn, &closed, None, false, NOW2))
        .expect("close the closed id");
    let partial = with_store_write(&data, |conn| {
        reopen_issues(conn, &[closed.clone(), open.clone()], NOW3)
    })
    .expect("the batch reports its refusals");
    let reopened: Vec<String> = partial.reopened.iter().map(|d| d.id.clone()).collect();
    assert_eq!(reopened, vec![closed.clone()]);
    assert_eq!(partial.reopened[0].status, "open");
    assert_eq!(partial.refused.len(), 1);
    let refusal = &partial.refused[0];
    assert_eq!(refusal.id, open);
    assert!(refusal.blockers.is_empty());
    assert!(refusal.gates.is_empty());
    let error = refusal
        .error
        .as_ref()
        .expect("an error on a refused reopen");
    assert_eq!(error.code, "conflict");
    assert_eq!(error.message, format!("issue {open} is not closed"));
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn into_result_builds_the_failure_envelope() {
    let data = temp_data("close-guard-into-result");
    let z = seed(&data, "Z", None);
    let blocked = seed(&data, "Blocked", None);
    let free = seed(&data, "Free", None);
    let free2 = seed(&data, "Free2", None);
    let solo = seed(&data, "Solo", None);
    let open = seed(&data, "Open", None);
    with_store_write(&data, |conn| {
        dep_add(conn, &z, "blocks", &blocked, "tester", NOW)
    })
    .expect("add the blocking edge");

    // Nothing refused: `into_result` hands the batch back unchanged.
    let ok = with_store_write(&data, |conn| {
        close_issues(conn, std::slice::from_ref(&solo), None, false, NOW2)
    })
    .expect("close the free issue")
    .into_result()
    .expect("no refusal is Ok");
    assert_eq!(ok.closed.len(), 1);
    assert_eq!(ok.closed[0].id, solo);
    assert!(ok.refused.is_empty());
    assert!(ok.warnings.is_empty());

    // One refusal: the closed ids in `details` are sorted, the refusal carries
    // the guard's message and the exit is 4.
    let batch = with_store_write(&data, |conn| {
        close_issues(
            conn,
            &[blocked.clone(), free2.clone(), free.clone()],
            None,
            false,
            NOW2,
        )
    })
    .expect("the batch reports its refusal");
    let err = batch.into_result().expect_err("one id was refused");
    assert_eq!(err.exit_code(), 4, "{err:?}");
    assert_eq!(err.code(), "blocked");
    assert_eq!(
        err.message(),
        format!("cannot close blocked issue {blocked}: blocked by [{z}] (use --force to override)")
    );
    let mut closed_ids = vec![free.clone(), free2.clone()];
    closed_ids.sort();
    assert_eq!(
        err.details(),
        Some(&json!({
            "closed": closed_ids.clone(),
            "refused": [{"id": blocked, "blockers": [z], "gates": []}]
        }))
    );

    // Reopen: a non-closed id is a `conflict` carrying the per-id message and
    // the reopened ids sorted, whatever the argument order.
    let batch = with_store_write(&data, |conn| {
        reopen_issues(conn, &[free2.clone(), free.clone(), open.clone()], NOW3)
    })
    .expect("reopen the closed ids and report the open one");
    let err = batch.into_result().expect_err("one id was not closed");
    assert_eq!(err.exit_code(), 4, "{err:?}");
    assert_eq!(err.code(), "conflict");
    assert_eq!(err.message(), format!("issue {open} is not closed"));
    assert_eq!(
        err.details(),
        Some(&json!({
            "reopened": closed_ids,
            "refused": [{
                "id": open,
                "blockers": [],
                "gates": [],
                "error": {"code": "conflict", "message": format!("issue {open} is not closed")}
            }]
        }))
    );
    let _ = std::fs::remove_dir_all(&data);
}
