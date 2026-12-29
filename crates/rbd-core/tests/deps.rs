//! The `dep add` / `dep rm` / `dep list` semantics against a real store.

mod common;
use common::{build_graph, temp_data, Graph};
use rbd_core::{
    close_issue, close_issue_unchecked, create_issue, dep_add, dep_list, dep_remove, parent_edges,
    show_issue, with_store_read, with_store_write, DepEdge, EdgeRef, NewIssue,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const NOW: &str = "2026-12-22T17:52:01.123Z";
const NOW2: &str = "2026-12-22T17:52:02.000Z";
const NOW3: &str = "2026-12-22T17:52:03.000Z";

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

fn empty_graph() -> Graph {
    Graph::default()
}

/// Create two issues (titles A and B) in one transaction.
fn create_two(data: &Path, now: &str) -> (String, String) {
    with_store_write(data, |conn| {
        let a = create_issue(
            conn,
            &NewIssue {
                title: "A".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            now,
        )?
        .id;
        let b = create_issue(
            conn,
            &NewIssue {
                title: "B".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            now,
        )?
        .id;
        Ok((a, b))
    })
    .expect("create a and b")
}

fn graph_data(tag: &str, graph: &Graph) -> PathBuf {
    let data = temp_data(tag);
    build_graph(&data, graph).expect("build the graph");
    data
}

#[test]
fn dep_add_reports_changed_false_for_an_existing_edge() {
    let data = temp_data("dep-add-existing");
    let (a, b) = create_two(&data, NOW);

    let added = with_store_write(&data, |conn| dep_add(conn, &a, "blocks", &b, "tester", NOW))
        .expect("add the edge");
    assert_eq!(
        added,
        DepEdge {
            from: a.clone(),
            type_: "blocks".to_string(),
            to: b.clone(),
            changed: true,
        }
    );
    let shown = with_store_read(&data, |conn| show_issue(conn, &a, false)).expect("show a");
    assert_eq!(shown.updated_at, NOW);

    let again = with_store_write(&data, |conn| {
        dep_add(conn, &a, "blocks", &b, "tester", NOW2)
    })
    .expect("re-adding is a no-op success");
    assert_eq!(
        again,
        DepEdge {
            from: a.clone(),
            type_: "blocks".to_string(),
            to: b.clone(),
            changed: false,
        }
    );
    let shown = with_store_read(&data, |conn| show_issue(conn, &a, false)).expect("show a");
    assert_eq!(shown.updated_at, NOW, "the no-op must not touch updated_at");

    let shown_b = with_store_read(&data, |conn| show_issue(conn, &b, false)).expect("show b");
    assert_eq!(
        shown_b.edges.blocks.inbound,
        vec![EdgeRef {
            id: a.clone(),
            created_at: Some(NOW.to_string()),
            created_by: Some("tester".to_string()),
            metadata: None,
        }]
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn dep_add_and_dep_rm_work_on_closed_issues() {
    let data = temp_data("dep-closed");
    let (a, b) = create_two(&data, NOW);
    with_store_write(&data, |conn| close_issue_unchecked(conn, &b, None, NOW)).expect("close b");

    let added = with_store_write(&data, |conn| {
        dep_add(conn, &a, "blocks", &b, "tester", NOW2)
    })
    .expect("adding a blocker of a closed issue is allowed");
    assert!(added.changed);
    let shown_b = with_store_read(&data, |conn| show_issue(conn, &b, false)).expect("show b");
    assert_eq!(shown_b.updated_at, NOW, "the closed target is untouched");
    let shown_a = with_store_read(&data, |conn| show_issue(conn, &a, false)).expect("show a");
    assert_eq!(shown_a.updated_at, NOW2, "the source's updated_at moves");

    let removed = with_store_write(&data, |conn| dep_remove(conn, &a, "blocks", &b, NOW3))
        .expect("removing an edge from a closed-adjacent pair is allowed");
    assert_eq!(
        removed,
        DepEdge {
            from: a.clone(),
            type_: "blocks".to_string(),
            to: b.clone(),
            changed: true,
        }
    );
    let shown_a = with_store_read(&data, |conn| show_issue(conn, &a, false)).expect("show a");
    assert_eq!(shown_a.updated_at, NOW3);
    let shown_b = with_store_read(&data, |conn| show_issue(conn, &b, false)).expect("show b");
    assert_eq!(
        shown_b.updated_at, NOW,
        "the closed target is still untouched after the removal"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_second_add_of_an_existing_edge_on_a_closed_issue_is_a_noop() {
    let data = temp_data("dep-closed-noop");
    let (a, b) = create_two(&data, NOW);
    with_store_write(&data, |conn| close_issue(conn, &a, None, false, NOW)).expect("close a");

    let first = with_store_write(&data, |conn| {
        dep_add(conn, &a, "blocks", &b, "tester", NOW2)
    })
    .expect("first add");
    assert!(first.changed);

    let second = with_store_write(&data, |conn| {
        dep_add(conn, &a, "blocks", &b, "tester", NOW3)
    })
    .expect("second add");
    assert_eq!(
        second,
        DepEdge {
            from: a.clone(),
            type_: "blocks".to_string(),
            to: b.clone(),
            changed: false,
        }
    );
    let shown = with_store_read(&data, |conn| show_issue(conn, &a, false)).expect("show a");
    assert_eq!(shown.updated_at, NOW2);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_wisp_endpoint_is_validation_in_every_position() {
    let mut graph = empty_graph();
    graph.issues.push(pair("a", "open"));
    graph.wisps.push("w".to_string());
    let data = graph_data("dep-wisp", &graph);

    let message = "w is a wisp; dependency commands apply to issues only";
    let errors = [
        with_store_write(&data, |conn| {
            dep_add(conn, "w", "blocks", "a", "tester", NOW)
        })
        .expect_err("a wisp from"),
        with_store_write(&data, |conn| {
            dep_add(conn, "a", "blocks", "w", "tester", NOW)
        })
        .expect_err("a wisp to"),
        with_store_write(&data, |conn| dep_remove(conn, "w", "blocks", "a", NOW))
            .expect_err("a wisp from on rm"),
        with_store_write(&data, |conn| dep_remove(conn, "a", "blocks", "w", NOW))
            .expect_err("a wisp to on rm"),
        with_store_read(&data, |conn| dep_list(conn, "w")).expect_err("a wisp listed"),
    ];
    for err in &errors {
        assert_eq!(err.exit_code(), 6, "{err:?}");
        assert_eq!(err.message(), message, "{err:?}");
    }
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_gate_or_unknown_id_is_not_found() {
    let mut graph = empty_graph();
    graph.issues.push(pair("a", "open"));
    graph
        .gates
        .push(("g".to_string(), "pending".to_string(), "a".to_string()));
    let data = graph_data("dep-gate", &graph);

    let gate = with_store_write(&data, |conn| {
        dep_add(conn, "g", "blocks", "a", "tester", NOW)
    })
    .expect_err("a gate is not an endpoint");
    assert_eq!(gate.exit_code(), 3, "{gate:?}");

    let unknown = with_store_write(&data, |conn| {
        dep_add(conn, "a", "blocks", "zz", "tester", NOW)
    })
    .expect_err("an unknown id is not found");
    assert_eq!(unknown.exit_code(), 3, "{unknown:?}");
    assert_eq!(unknown.message(), "issue zz not found");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_second_parent_is_refused_with_the_existing_parent() {
    let data = temp_data("dep-second-parent");
    let (p1, p2, c) = with_store_write(&data, |conn| {
        let mut ids = Vec::new();
        for title in ["P1", "P2", "C"] {
            ids.push(
                create_issue(
                    conn,
                    &NewIssue {
                        title: title.to_string(),
                        ..NewIssue::default()
                    },
                    "rbd",
                    "tester",
                    NOW,
                )?
                .id,
            );
        }
        Ok((ids[0].clone(), ids[1].clone(), ids[2].clone()))
    })
    .expect("create p1, p2 and c");

    let added = with_store_write(&data, |conn| {
        dep_add(conn, &p1, "parent_of", &c, "tester", NOW)
    })
    .expect("the first parent is accepted");
    assert!(added.changed);

    let err = with_store_write(&data, |conn| {
        dep_add(conn, &p2, "parent_of", &c, "tester", NOW)
    })
    .expect_err("a second parent is refused");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert_eq!(err.message(), format!("{c} already has parent {p1}"));
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_dotted_id_child_must_come_from_its_immediate_dotted_parent() {
    let mut graph = empty_graph();
    graph.issues.push(pair("e", "open"));
    graph.issues.push(pair("e.1", "open"));
    graph.issues.push(pair("x", "open"));
    let data = graph_data("dep-dotted", &graph);

    let added = with_store_write(&data, |conn| {
        dep_add(conn, "e", "parent_of", "e.1", "tester", NOW)
    })
    .expect("the immediate dotted parent is accepted");
    assert_eq!(
        added,
        DepEdge {
            from: "e".to_string(),
            type_: "parent_of".to_string(),
            to: "e.1".to_string(),
            changed: true,
        }
    );

    let wrong = with_store_write(&data, |conn| {
        dep_add(conn, "x", "parent_of", "e.1", "tester", NOW)
    })
    .expect_err("another parent for a dotted id is refused");
    assert_eq!(wrong.exit_code(), 6, "{wrong:?}");
    assert_eq!(
        wrong.message(),
        "issue e.1 has a dotted id; its parent must be e"
    );

    let removed = with_store_write(&data, |conn| {
        dep_remove(conn, "e", "parent_of", "e.1", NOW2)
    })
    .expect_err("a dotted child's parent edge cannot be removed");
    assert_eq!(removed.exit_code(), 6, "{removed:?}");
    assert_eq!(
        removed.message(),
        "issue e.1 has a dotted id; its parent edge cannot be removed"
    );

    // The existence check runs before the dotted-id rule: a missing parent
    // edge on a dotted child is exit 3, not exit 6.
    let missing = with_store_write(&data, |conn| {
        dep_remove(conn, "x", "parent_of", "e.1", NOW2)
    })
    .expect_err("a missing edge is not found even on a dotted child");
    assert_eq!(missing.exit_code(), 3, "{missing:?}");
    assert_eq!(missing.message(), "edge x parent_of e.1 not found");

    let blocks = with_store_write(&data, |conn| {
        dep_add(conn, "e.1", "blocks", "x", "tester", NOW2)
    })
    .expect("a blocks edge touching a dotted id is allowed");
    assert!(blocks.changed);
    let unblocks = with_store_write(&data, |conn| dep_remove(conn, "e.1", "blocks", "x", NOW3))
        .expect("that blocks edge can be removed");
    assert!(unblocks.changed);
    let _ = std::fs::remove_dir_all(&data);
}

/// A merge can leave a dotted child with two parents. The edge the id depends
/// on cannot be removed, but the wrong parent edge can, so the merge is
/// repairable.
#[test]
fn removing_the_wrong_parent_of_a_dotted_child_succeeds() {
    let mut graph = empty_graph();
    graph.issues.push(pair("e", "open"));
    graph.issues.push(pair("e.1", "open"));
    graph.issues.push(pair("x", "open"));
    graph.parents.push(pair("e", "e.1"));
    graph.extra_parents.push(pair("x", "e.1"));
    let data = graph_data("dep-dotted-wrong-parent", &graph);

    let wrong = with_store_write(&data, |conn| {
        dep_remove(conn, "x", "parent_of", "e.1", NOW2)
    })
    .expect("the wrong parent edge can be removed");
    assert_eq!(
        wrong,
        DepEdge {
            from: "x".to_string(),
            type_: "parent_of".to_string(),
            to: "e.1".to_string(),
            changed: true,
        }
    );
    let parents = with_store_read(&data, parent_edges).expect("the remaining parents");
    assert_eq!(parents, vec![pair("e", "e.1")]);

    let kept = with_store_write(&data, |conn| {
        dep_remove(conn, "e", "parent_of", "e.1", NOW3)
    })
    .expect_err("the dotted parent edge cannot be removed");
    assert_eq!(kept.exit_code(), 6, "{kept:?}");
    assert_eq!(
        kept.message(),
        "issue e.1 has a dotted id; its parent edge cannot be removed"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn self_edges_are_refused_only_for_related_and_discovered_from() {
    let mut graph = empty_graph();
    graph.issues.push(pair("a", "open"));
    let data = graph_data("dep-self", &graph);

    for type_ in ["related", "discovered_from"] {
        let err = with_store_write(&data, |conn| dep_add(conn, "a", type_, "a", "tester", NOW))
            .expect_err("a self edge is refused");
        assert_eq!(err.exit_code(), 6, "{type_}: {err:?}");
        assert_eq!(
            err.message(),
            format!("cannot link a to itself with {type_}")
        );
    }

    let cycle = with_store_write(&data, |conn| {
        dep_add(conn, "a", "blocks", "a", "tester", NOW)
    })
    .expect_err("a self blocks edge is a self cycle");
    assert_eq!(cycle.exit_code(), 6, "{cycle:?}");
    assert_eq!(cycle.message(), "dependency cycle: a -> a");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_missing_edge_cannot_be_removed() {
    let data = temp_data("dep-missing-edge");
    let (a, b) = create_two(&data, NOW);

    let err = with_store_write(&data, |conn| dep_remove(conn, &a, "blocks", &b, NOW2))
        .expect_err("a missing edge is not found");
    assert_eq!(err.exit_code(), 3, "{err:?}");
    assert_eq!(err.message(), format!("edge {a} blocks {b} not found"));
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn dep_list_returns_the_edges_object_and_show_carries_them() {
    let mut graph = empty_graph();
    graph.issues.push(pair("a", "open"));
    graph.issues.push(pair("b", "open"));
    graph
        .gates
        .push(("g".to_string(), "pending".to_string(), "a".to_string()));
    let data = graph_data("dep-list", &graph);

    // A raw ON edge with no properties, from a Comment note to the issue.
    with_store_write(&data, |conn| {
        conn.query_with_params(
            "CREATE (c:Comment {name: 'note-1'}) WITH c MATCH (i:Issue {name: 'a'}) \
             CREATE (c)-[:ON]->(i)",
            BTreeMap::new(),
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("add the ON edge");

    let added = with_store_write(&data, |conn| {
        dep_add(conn, "a", "blocks", "b", "tester", NOW)
    })
    .expect("add a blocks edge");
    assert!(added.changed);

    let (listed, shown) = with_store_read(&data, |conn| {
        Ok((dep_list(conn, "a")?, show_issue(conn, "a", false)?))
    })
    .expect("dep list and show");
    assert_eq!(listed, shown.edges);
    assert_eq!(
        listed.blocks.outbound,
        vec![EdgeRef {
            id: "b".to_string(),
            created_at: Some(NOW.to_string()),
            created_by: Some("tester".to_string()),
            metadata: None,
        }]
    );

    let b_edges = with_store_read(&data, |conn| dep_list(conn, "b")).expect("dep list b");
    assert_eq!(
        b_edges.blocks.inbound,
        vec![EdgeRef {
            id: "a".to_string(),
            created_at: Some(NOW.to_string()),
            created_by: Some("tester".to_string()),
            metadata: None,
        }]
    );

    // GATES and ON store no properties: every property is null.
    assert_eq!(
        listed.gates.inbound,
        vec![EdgeRef {
            id: "g".to_string(),
            created_at: None,
            created_by: None,
            metadata: None,
        }]
    );
    assert_eq!(
        listed.on.inbound,
        vec![EdgeRef {
            id: "note-1".to_string(),
            created_at: None,
            created_by: None,
            metadata: None,
        }]
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn an_unknown_type_is_a_usage_error() {
    let data = temp_data("dep-unknown-type");
    let (a, b) = create_two(&data, NOW);

    for type_ in ["gate", "BLOCKS"] {
        let err = with_store_write(&data, |conn| dep_add(conn, &a, type_, &b, "tester", NOW))
            .expect_err("an unknown edge type is a usage error");
        assert_eq!(err.exit_code(), 2, "{type_}: {err:?}");
        assert_eq!(
            err.message(),
            format!(
                "unknown edge type {type_:?}; expected one of blocks, waits_for, parent_of, related, discovered_from"
            )
        );
        let err = with_store_write(&data, |conn| dep_remove(conn, &a, type_, &b, NOW))
            .expect_err("an unknown edge type is a usage error on rm too");
        assert_eq!(err.exit_code(), 2, "{type_}: {err:?}");
    }
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_hash_prefix_abbreviation_is_ambiguous_for_reads_and_refused_for_writes() {
    let mut graph = empty_graph();
    graph.issues.push(pair("ab", "open"));
    graph.issues.push(pair("ac", "open"));
    let data = graph_data("dep-abbreviation", &graph);

    for err in [
        with_store_write(&data, |conn| {
            dep_add(conn, "a", "blocks", "zz", "tester", NOW)
        })
        .expect_err("a write abbreviation is refused"),
        with_store_write(&data, |conn| dep_remove(conn, "a", "blocks", "zz", NOW))
            .expect_err("a write abbreviation is refused on rm too"),
    ] {
        assert_eq!(err.exit_code(), 3, "{err:?}");
        assert_eq!(
            err.message(),
            "no issue has id a; write commands need the full id (ab, ac)"
        );
    }

    let ambiguous = with_store_read(&data, |conn| dep_list(conn, "a"))
        .expect_err("a read abbreviation shared by two issues is ambiguous");
    assert_eq!(ambiguous.exit_code(), 6, "{ambiguous:?}");
    assert_eq!(
        ambiguous.message(),
        "id \"a\" is ambiguous; it matches ab, ac"
    );

    let listed = with_store_read(&data, |conn| dep_list(conn, "ab")).expect("dep list ab");
    assert!(listed.blocks.outbound.is_empty());
    let _ = std::fs::remove_dir_all(&data);
}
