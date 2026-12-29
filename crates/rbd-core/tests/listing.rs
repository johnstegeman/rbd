//! The listing surface (`docs/superpowers/specs/2026-12-29-listing-surface-design.md`):
//! every listing row is the digest plus `labels` (sorted) and `updated_at`, and
//! issue rows never carry the `wisp` marker.
mod common;

use common::{fresh, NOW};
use rbd_core::{
    blocked_issues, create_issue, create_wisp, dep_add, list_issues, ready_issues, with_store_read,
    with_store_write, Digest, ListFilter, NewIssue,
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

    let ready = with_store_read(&data, |conn| ready_issues(conn, None)).expect("ready");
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
    let (a, b, c, d) = with_store_write(&data, |conn| {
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
        Ok((
            seed("A", &["x", "y"])?,
            seed("B", &["x"])?,
            seed("C", &["y"])?,
            seed("D", &[])?,
        ))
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

    // No filter at all lists every open issue.
    assert_eq!(
        rows(&ListFilter::default()),
        expect(vec![a.clone(), b.clone(), c.clone(), d.clone()])
    );
    // labels: ["x"] -> A, B
    assert_eq!(rows(&labels(&["x"])), expect(vec![a.clone(), b.clone()]));
    // labels: ["x,y"] -> A (one value, the comma is AND shorthand)
    assert_eq!(rows(&labels(&["x,y"])), expect(vec![a.clone()]));
    // labels: ["x", "y"] -> A
    assert_eq!(rows(&labels(&["x", "y"])), expect(vec![a.clone()]));
    // label_any: ["x"] -> A, B
    assert_eq!(rows(&label_any(&["x"])), expect(vec![a.clone(), b.clone()]));
    // label_any: ["x,y"] -> A, B, C
    assert_eq!(
        rows(&label_any(&["x,y"])),
        expect(vec![a.clone(), b.clone(), c.clone()])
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
    // labels: ["x"], status: "closed" -> none (combine with status by AND)
    assert_eq!(
        rows(&ListFilter {
            status: Some("closed".to_string()),
            ..labels(&["x"])
        }),
        Vec::<String>::new()
    );
    // labels: ["x"], type_: "bug" -> none (combine with type by AND)
    assert_eq!(
        rows(&ListFilter {
            type_: Some("bug".to_string()),
            ..labels(&["x"])
        }),
        Vec::<String>::new()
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
