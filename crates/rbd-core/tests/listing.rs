//! The listing surface (`docs/superpowers/specs/2026-12-29-listing-surface-design.md`):
//! every listing row is the digest plus `labels` (sorted) and `updated_at`, and
//! issue rows never carry the `wisp` marker.
mod common;

use common::{fresh, NOW};
use rbd_core::{
    add_gate, blocked_issues, close_issue, close_wisp, create_issue, create_wisp, dep_add,
    list_issues, ready_issues, with_store_read, with_store_write, Digest, ListFilter, NewIssue,
};

#[test]
fn listing_rows_are_the_digest_plus_labels_and_updated_at() {
    let data = fresh("listing-row-shape");
    let (parent, child, wisp) = with_store_write(&data, |conn| {
        let parent = create_issue(
            conn,
            &NewIssue {
                title: "Parent".to_string(),
                labels: vec!["zeta".to_string(), "alpha".to_string()],
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?;
        let child = create_issue(
            conn,
            &NewIssue {
                title: "Child".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?;
        dep_add(conn, &parent.id, "blocks", &child.id, "ada", NOW)?;
        let wisp = create_wisp(
            conn,
            &NewIssue {
                title: "Scratch".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?;
        Ok((parent.id, child.id, wisp.id))
    })
    .expect("seed");

    // The exact serialized row: field order, sorted labels, no body, no wisp.
    let list =
        with_store_read(&data, |conn| list_issues(conn, &ListFilter::default())).expect("list");
    assert_eq!(list.len(), 2, "the wisp is not in the default list");
    let row = list
        .iter()
        .find(|row| row.id == parent)
        .expect("parent row");
    let expected = format!(
        "{{\"id\":\"{parent}\",\"title\":\"Parent\",\"status\":\"open\",\"priority\":2,\"type\":\"task\",\"assignee\":null,\"parent\":null,\"blocked_by\":[],\"labels\":[\"alpha\",\"zeta\"],\"updated_at\":\"{NOW}\"}}"
    );
    assert_eq!(serde_json::to_string(row).expect("json"), expected);

    let ready =
        with_store_read(&data, |conn| ready_issues(conn, &ListFilter::default())).expect("ready");
    assert_eq!(ready.len(), 1);
    assert!(ready[0].labels == ["alpha", "zeta"] && ready[0].updated_at == NOW);

    let blocked = with_store_read(&data, blocked_issues).expect("blocked");
    assert_eq!(blocked.len(), 1);
    let expected = format!(
        "{{\"id\":\"{child}\",\"title\":\"Child\",\"status\":\"open\",\"priority\":2,\"type\":\"task\",\"assignee\":null,\"parent\":null,\"blocked_by\":[\"{parent}\"],\"labels\":[],\"updated_at\":\"{NOW}\"}}"
    );
    assert_eq!(
        serde_json::to_string(&blocked[0].digest).expect("json"),
        expected
    );
    assert!(!wisp.is_empty());
}

#[test]
fn stored_unsorted_labels_produce_a_sorted_row() {
    let data = fresh("listing-unsorted-labels");
    let id = with_store_write(&data, |conn| {
        let issue = create_issue(
            conn,
            &NewIssue {
                title: "Unsorted".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?;
        conn.query_with_params(
            "MATCH (i:Issue {name: $id}) SET i.labels = ['zeta', 'alpha']",
            common::params(&[("id", common::text(&issue.id))]),
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(issue.id)
    })
    .expect("seed");
    let rows =
        with_store_read(&data, |conn| list_issues(conn, &ListFilter::default())).expect("list");
    assert_eq!(
        rows.iter().find(|row| row.id == id).expect("row").labels,
        ["alpha", "zeta"]
    );
}

/// The sorted ids of a listing, so a truth-table row compares as a set.
fn sorted_ids(rows: Vec<Digest>) -> Vec<String> {
    let mut ids: Vec<String> = rows.into_iter().map(|row| row.id).collect();
    ids.sort();
    ids
}

/// The label filter grammar (`docs/superpowers/specs/2026-12-29-listing-surface-design.md`):
/// `labels` is AND, `label_any` is OR, a comma inside any value splits it in
/// both, every value is exact and case-sensitive and never trimmed, and an
/// empty or whitespace-only piece is a usage error.
#[test]
fn label_filter_truth_table() {
    let data = fresh("listing-label-filter");
    let (a, b, c, d, closed_x, bug_x) = with_store_write(&data, |conn| {
        let mut seed = |title: &str, labels: &[&str]| -> rbd_core::Result<String> {
            Ok(create_issue(
                conn,
                &NewIssue {
                    title: title.to_string(),
                    labels: labels.iter().map(|value| value.to_string()).collect(),
                    ..NewIssue::default()
                },
                "rbd",
                "ada",
                NOW,
            )?
            .id)
        };
        let a = seed("A", &["x", "y"])?;
        let b = seed("B", &["x"])?;
        let c = seed("C", &["y"])?;
        let d = seed("D", &[])?;
        // A closed x-labelled issue and a bug-typed x-labelled issue, so the
        // rows combining labels with status or type by AND have something to
        // return instead of only proving that nothing matches.
        let closed_x = seed("E", &["x"])?;
        close_issue(conn, &closed_x, Some("done"), false, NOW)?;
        let bug_x = create_issue(
            conn,
            &NewIssue {
                title: "F".to_string(),
                type_: Some("bug".to_string()),
                labels: vec!["x".to_string()],
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?
        .id;
        Ok((a, b, c, d, closed_x, bug_x))
    })
    .expect("seed");

    let rows = |filter: &ListFilter| -> Vec<String> {
        sorted_ids(with_store_read(&data, |conn| list_issues(conn, filter)).expect("list"))
    };
    let expect = |mut ids: Vec<String>| -> Vec<String> {
        ids.sort();
        ids
    };
    let labels = |values: &[&str]| -> ListFilter {
        ListFilter {
            labels: values.iter().map(|value| value.to_string()).collect(),
            ..ListFilter::default()
        }
    };
    let label_any = |values: &[&str]| -> ListFilter {
        ListFilter {
            label_any: values.iter().map(|value| value.to_string()).collect(),
            ..ListFilter::default()
        }
    };

    // No filter at all lists every open issue (the closed one stays out).
    assert_eq!(
        rows(&ListFilter::default()),
        expect(vec![
            a.clone(),
            b.clone(),
            c.clone(),
            d.clone(),
            bug_x.clone()
        ])
    );
    // labels: ["x"] -> A, B, the bug F (the closed x issue stays out)
    assert_eq!(
        rows(&labels(&["x"])),
        expect(vec![a.clone(), b.clone(), bug_x.clone()])
    );
    // labels: ["x,y"] -> A (one value, the comma is AND shorthand)
    assert_eq!(rows(&labels(&["x,y"])), expect(vec![a.clone()]));
    // labels: ["x", "y"] -> A
    assert_eq!(rows(&labels(&["x", "y"])), expect(vec![a.clone()]));
    // label_any: ["x"] -> A, B, the bug F
    assert_eq!(
        rows(&label_any(&["x"])),
        expect(vec![a.clone(), b.clone(), bug_x.clone()])
    );
    // label_any: ["x,y"] -> A, B, C, the bug F
    assert_eq!(
        rows(&label_any(&["x,y"])),
        expect(vec![a.clone(), b.clone(), c.clone(), bug_x.clone()])
    );
    // labels: ["x"], label_any: ["y"] -> A
    assert_eq!(
        rows(&ListFilter {
            labels: vec!["x".to_string()],
            label_any: vec!["y".to_string()],
            ..ListFilter::default()
        }),
        expect(vec![a.clone()])
    );
    // labels: ["X"] -> none (exact, case-sensitive)
    assert_eq!(rows(&labels(&["X"])), Vec::<String>::new());
    // labels: ["a, b"] -> none (" b" is literal, never trimmed)
    assert_eq!(rows(&labels(&["a, b"])), Vec::<String>::new());
    // labels: ["x"], status: "closed" -> the closed x issue alone (the open x
    // issues drop out: the two filters combine by AND)
    assert_eq!(
        rows(&ListFilter {
            status: Some("closed".to_string()),
            ..labels(&["x"])
        }),
        expect(vec![closed_x.clone()])
    );
    // labels: ["x"], type_: "bug" -> the bug x issue alone (combined by AND)
    assert_eq!(
        rows(&ListFilter {
            type_: Some("bug".to_string()),
            ..labels(&["x"])
        }),
        expect(vec![bug_x.clone()])
    );

    // An empty or whitespace-only piece is a usage error, in either field.
    let err = |filter: ListFilter| -> rbd_core::Error {
        with_store_read(&data, |conn| list_issues(conn, &filter)).expect_err("usage error")
    };
    for filter in [
        labels(&[""]),
        labels(&["a,,b"]),
        labels(&[" "]),
        label_any(&["a,"]),
    ] {
        let error = err(filter.clone());
        assert_eq!(error.code(), "usage", "{filter:?}");
        assert_eq!(error.message(), "label must not be empty", "{filter:?}");
    }
}

/// Wisps join the merged listing behind `include_wisps`
/// (`docs/superpowers/specs/2026-12-29-listing-surface-design.md`): the default
/// output is unchanged, a wisp row merges into the issue sort order carrying
/// `wisp: true`, `parent: null` and `blocked_by: []`, and every `ListFilter`
/// field applies to it.
#[test]
fn wisp_rows_merge_into_the_listing_behind_include_wisps() {
    let data = fresh("listing-include-wisps");
    let (issue, open_wisp, closed_wisp) = with_store_write(&data, |conn| {
        let issue = create_issue(
            conn,
            &NewIssue {
                title: "Work".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?
        .id;
        let open_wisp = create_wisp(
            conn,
            &NewIssue {
                title: "Scratch".to_string(),
                priority: Some(1),
                labels: vec!["x".to_string()],
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?
        .id;
        let closed_wisp = create_wisp(
            conn,
            &NewIssue {
                title: "Old scratch".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?
        .id;
        close_wisp(conn, &closed_wisp, "rbd", Some("done"), NOW)?;
        Ok((issue, open_wisp, closed_wisp))
    })
    .expect("seed");

    let list = |filter: &ListFilter| -> Vec<Digest> {
        with_store_read(&data, |conn| list_issues(conn, filter)).expect("list")
    };
    let ids = |filter: &ListFilter| -> Vec<String> {
        list(filter).into_iter().map(|row| row.id).collect()
    };
    let include = ListFilter {
        include_wisps: true,
        ..ListFilter::default()
    };

    // Default output is unchanged: wisps stay out of `list`.
    assert_eq!(ids(&ListFilter::default()), vec![issue.clone()]);

    // With include_wisps the open wisp merges in ahead of the priority-2 issue
    // (priority 1 sorts first), the closed wisp stays out, and the wisp row is
    // the listing shape followed by `wisp: true`.
    let rows = list(&include);
    assert_eq!(
        rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>(),
        vec![open_wisp.clone(), issue.clone()]
    );
    let expected = format!(
        "{{\"id\":\"{open_wisp}\",\"title\":\"Scratch\",\"status\":\"open\",\"priority\":1,\"type\":\"task\",\"assignee\":null,\"parent\":null,\"blocked_by\":[],\"labels\":[\"x\"],\"updated_at\":\"{NOW}\",\"wisp\":true}}"
    );
    assert_eq!(serde_json::to_string(&rows[0]).expect("json"), expected);
    // The issue row carries no `wisp` field at all.
    assert!(serde_json::to_value(&rows[1])
        .expect("json")
        .get("wisp")
        .is_none());

    // Every filter field applies to wisp rows too, combining by AND.
    // labels: ["x"] -> the open wisp only
    assert_eq!(
        ids(&ListFilter {
            labels: vec!["x".to_string()],
            ..include.clone()
        }),
        vec![open_wisp.clone()]
    );
    // label_any: ["x"] with status open -> the open wisp only: neither issue
    // carries x, and the closed wisp is out
    assert_eq!(
        ids(&ListFilter {
            label_any: vec!["x".to_string()],
            status: Some("open".to_string()),
            ..include.clone()
        }),
        vec![open_wisp.clone()]
    );
    // label_any: ["zz"] -> nothing: the label_any filter applies to wisp rows
    // too (no seeded row carries zz)
    assert_eq!(
        ids(&ListFilter {
            label_any: vec!["zz".to_string()],
            ..include.clone()
        }),
        Vec::<String>::new()
    );
    // type_: "bug" -> nothing: every row is a task, wisp rows included
    assert_eq!(
        ids(&ListFilter {
            type_: Some("bug".to_string()),
            ..include.clone()
        }),
        Vec::<String>::new()
    );
    // status: "closed" -> the closed wisp only
    assert_eq!(
        ids(&ListFilter {
            status: Some("closed".to_string()),
            ..include.clone()
        }),
        vec![closed_wisp.clone()]
    );
    // labels and status combine by AND over the merged rows
    assert_eq!(
        ids(&ListFilter {
            labels: vec!["x".to_string()],
            status: Some("closed".to_string()),
            ..include.clone()
        }),
        Vec::<String>::new()
    );
    // priority applies to wisps as well
    assert_eq!(
        ids(&ListFilter {
            priority: Some(1),
            ..include.clone()
        }),
        vec![open_wisp.clone()]
    );
    // assignee applies to wisps as well: none of the seeded rows is assigned,
    // so the wisp rows are filtered out with the issue
    assert_eq!(
        ids(&ListFilter {
            assignee: Some("ada".to_string()),
            ..include.clone()
        }),
        Vec::<String>::new()
    );
    // all: true brings the closed wisp in alongside the issue
    let mut want = vec![issue.clone(), open_wisp.clone(), closed_wisp.clone()];
    want.sort();
    assert_eq!(
        sorted_ids(list(&ListFilter {
            all: true,
            ..include.clone()
        })),
        want
    );
}

/// `ready` takes a `ListFilter`: the default filter is the old `ready` (open
/// issues with no reason), `include_wisps` adds open wisps only (a closed wisp
/// stays out, exactly as a closed issue does, and a blocked issue stays out),
/// label filters apply, and `limit` truncates after the blocked rows are
/// dropped.
#[test]
fn ready_takes_a_list_filter_and_can_include_wisps() {
    let data = fresh("listing-ready-filter");
    let (ready_issue, other_ready, open_wisp, closed_wisp) = with_store_write(&data, |conn| {
        let ready_issue = create_issue(
            conn,
            &NewIssue {
                title: "Ready work".to_string(),
                labels: vec!["ship".to_string()],
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?
        .id;
        // A second ready issue under a different label, so the label filter
        // below has a row it must exclude.
        let other_ready = create_issue(
            conn,
            &NewIssue {
                title: "Other ready work".to_string(),
                labels: vec!["other".to_string()],
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?
        .id;
        // A pending human gate is a `gate` reason: the issue is blocked and
        // its absence from `ready` is the blocked-row check. Priority 1 sorts
        // it ahead of every ready row, so a truncate-before-retain bug cannot
        // survive the `limit: Some(1)` assertion below.
        let blocked_issue = create_issue(
            conn,
            &NewIssue {
                title: "Blocked work".to_string(),
                priority: Some(1),
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?
        .id;
        add_gate(conn, &blocked_issue, Some("waiting"), "human", "ada", NOW)?;
        let open_wisp = create_wisp(
            conn,
            &NewIssue {
                title: "Scratch".to_string(),
                labels: vec!["ship".to_string()],
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?
        .id;
        let closed_wisp = create_wisp(
            conn,
            &NewIssue {
                title: "Old scratch".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "ada",
            NOW,
        )?
        .id;
        close_wisp(conn, &closed_wisp, "rbd", Some("done"), NOW)?;
        Ok((ready_issue, other_ready, open_wisp, closed_wisp))
    })
    .expect("seed");

    let ready = |filter: &ListFilter| -> Vec<String> {
        with_store_read(&data, |conn| ready_issues(conn, filter))
            .expect("ready")
            .into_iter()
            .map(|row| row.id)
            .collect()
    };
    let sorted = |mut ids: Vec<String>| -> Vec<String> {
        ids.sort();
        ids
    };

    // The default filter is the old `ready`: the two open issues with no
    // reason; no wisp, no blocked issue.
    assert_eq!(
        ready(&ListFilter::default()),
        sorted(vec![ready_issue.clone(), other_ready.clone()])
    );

    // With include_wisps: the open wisp joins, the blocked issue and the
    // closed wisp stay out.
    let with_wisps = sorted(ready(&ListFilter {
        include_wisps: true,
        ..ListFilter::default()
    }));
    assert_eq!(
        with_wisps,
        sorted(vec![
            ready_issue.clone(),
            other_ready.clone(),
            open_wisp.clone()
        ])
    );
    assert!(!with_wisps.contains(&closed_wisp));

    // Label filters apply to the ready listing, wisp rows included: `ship`
    // keeps the ship-labelled ready issue and the wisp, and drops the issue
    // labelled `other`.
    assert_eq!(
        sorted(ready(&ListFilter {
            labels: vec!["ship".to_string()],
            include_wisps: true,
            ..ListFilter::default()
        })),
        sorted(vec![ready_issue.clone(), open_wisp.clone()])
    );

    // limit truncates after the blocked rows are dropped: the blocked issue
    // sorts first (priority 1), so truncating before the drop would leave
    // nothing. Every ready row shares priority 2 and `created_at` `NOW`, so
    // the one that survives is the lowest id of the ready set.
    let limited = ready(&ListFilter {
        limit: Some(1),
        include_wisps: true,
        ..ListFilter::default()
    });
    assert_eq!(limited, vec![with_wisps[0].clone()]);
}
