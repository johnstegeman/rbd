//! The listing surface (`docs/superpowers/specs/2026-12-29-listing-surface-design.md`):
//! every listing row is the digest plus `labels` (sorted) and `updated_at`, and
//! issue rows never carry the `wisp` marker.
mod common;

use common::{fresh, NOW};
use rbd_core::{
    blocked_issues, create_issue, create_wisp, dep_add, list_issues, ready_issues, with_store_read,
    with_store_write, ListFilter, NewIssue,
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
