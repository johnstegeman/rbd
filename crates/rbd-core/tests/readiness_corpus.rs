//! The readiness corpus (`tests/readiness/cases.yaml`) against a real store,
//! plus the digest checks for `blocked_by` and `parent`.

mod common;
use common::{build_graph, temp_data, Graph, NOW};
use rbd_core::{blocked_issues, ready_issues, with_store_read, with_store_write, ListFilter};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Gate {
    id: String,
    state: String,
    gates: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    name: String,
    #[serde(default)]
    #[allow(dead_code)]
    doc: Option<String>,
    #[serde(default)]
    issues: BTreeMap<String, String>,
    #[serde(default)]
    wisps: Vec<String>,
    #[serde(default)]
    parents: BTreeMap<String, String>,
    #[serde(default)]
    blocks: Vec<(String, String)>,
    #[serde(default)]
    waits_for: Vec<(String, String)>,
    #[serde(default)]
    related: Vec<(String, String)>,
    #[serde(default)]
    discovered_from: Vec<(String, String)>,
    #[serde(default)]
    gates: Vec<Gate>,
    #[serde(default)]
    ready: Vec<String>,
    #[serde(default)]
    blocked: BTreeMap<String, Vec<(String, String)>>,
}

fn cases() -> Vec<Case> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/readiness/cases.yaml");
    let raw = std::fs::read_to_string(&path).expect("read cases.yaml");
    serde_norway::from_str::<Vec<Case>>(&raw).expect("parse cases.yaml")
}

/// The one-query form of readiness.md 3.3, test code only.
fn ready_ids_one_query(data: &Path) -> Vec<String> {
    with_store_read(data, |conn| {
        let rows = conn
            .query("MATCH (i:Issue {status: 'open'}) WHERE NOT EXISTS { MATCH (b:Issue)-[:BLOCKS]->(i) WHERE b.status <> 'closed' } AND NOT EXISTS { MATCH (i)-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed' } AND NOT EXISTS { MATCH (g:Gate)-[:GATES]->(i) WHERE g.state <> 'passed' } AND NOT EXISTS { MATCH (p:Issue)-[:PARENT_OF*1..]->(i) WHERE p.status <> 'closed' AND ( EXISTS { MATCH (b:Issue)-[:BLOCKS]->(p) WHERE b.status <> 'closed' } OR EXISTS { MATCH (p)-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed' } OR EXISTS { MATCH (g:Gate)-[:GATES]->(p) WHERE g.state <> 'passed' } ) } AND NOT EXISTS { MATCH (:Issue {status: 'deferred'})-[:PARENT_OF*1..]->(i) } RETURN i.name")
            .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        let mut ids: Vec<String> = rows.rows.iter().filter_map(|row| match row.first() { Some(relate::Value::String(s)) => Some(s.to_string()), _ => None }).collect();
        ids.sort();
        Ok(ids)
    })
    .expect("run the 3.3 query")
}

/// Asserts one case against a live store and again after deleting `.relate/`.
fn check_case(case: &Case) {
    let data = temp_data(&format!("case-{}", case.name));
    let graph = Graph {
        issues: case
            .issues
            .iter()
            .map(|(id, s)| (id.clone(), s.clone()))
            .collect(),
        wisps: case.wisps.clone(),
        parents: case
            .parents
            .iter()
            .map(|(child, parent)| (parent.clone(), child.clone()))
            .collect(),
        extra_parents: Vec::new(),
        blocks: case.blocks.clone(),
        waits_for: case.waits_for.clone(),
        related: case.related.clone(),
        discovered_from: case.discovered_from.clone(),
        gates: case
            .gates
            .iter()
            .map(|g| (g.id.clone(), g.state.clone(), g.gates.clone()))
            .collect(),
    };
    build_graph(&data, &graph).expect("build the graph");
    assert_case(&data, case);
    std::fs::remove_dir_all(data.join(".relate"))
        .expect("delete .relate so the store rebuilds from the notes");
    // Relate's read-only open needs an existing WAL; one empty writable open
    // rebuilds `.relate/` from the notes.
    with_store_write(&data, |_| Ok(())).expect("rebuild the store from the notes");
    assert_case(&data, case);
    let _ = std::fs::remove_dir_all(&data);
}

fn assert_case(data: &Path, case: &Case) {
    let (ready, blocked) = with_store_read(data, |conn| {
        Ok((
            ready_issues(conn, &ListFilter::default())?,
            blocked_issues(conn)?,
        ))
    })
    .expect("read ready and blocked");
    let mut ready_ids: Vec<String> = ready.iter().map(|d| d.id.clone()).collect();
    ready_ids.sort();
    let mut want_ready = case.ready.clone();
    want_ready.sort();
    assert_eq!(ready_ids, want_ready, "ready for {}", case.name);
    let got_blocked: BTreeMap<String, Vec<(String, String)>> = blocked
        .iter()
        .map(|b| {
            let mut reasons: Vec<(String, String)> = b
                .reasons
                .iter()
                .map(|r| (r.kind.clone(), r.id.clone()))
                .collect();
            reasons.sort();
            (b.digest.id.clone(), reasons)
        })
        .collect();
    let mut want_blocked = case.blocked.clone();
    for reasons in want_blocked.values_mut() {
        reasons.sort();
    }
    assert_eq!(got_blocked, want_blocked, "blocked for {}", case.name);
    // The partition: open issues are exactly ready plus blocked, no overlap.
    let open: BTreeSet<String> = case
        .issues
        .iter()
        .filter(|(_, s)| s.as_str() == "open")
        .map(|(id, _)| id.clone())
        .collect();
    let ready_set: BTreeSet<String> = ready_ids.iter().cloned().collect();
    let blocked_set: BTreeSet<String> = got_blocked.keys().cloned().collect();
    assert!(
        ready_set.is_disjoint(&blocked_set),
        "overlap in {}",
        case.name
    );
    assert_eq!(
        ready_set
            .union(&blocked_set)
            .cloned()
            .collect::<BTreeSet<String>>(),
        open,
        "partition for {}",
        case.name
    );
    // 3.3 equals 3.1.
    assert_eq!(
        ready_ids_one_query(data),
        ready_ids,
        "3.3 cross-check for {}",
        case.name
    );
}

/// The three cases with a named test of their own; the all-cases loop skips
/// exactly these so every case runs once.
const NAMED_CASES: [&str; 3] = [
    "blocked_epic_with_children",
    "parent_of_parent",
    "deep_hierarchy",
];

#[test]
fn every_readiness_case_has_its_expected_answer() {
    let cases = cases();
    assert_eq!(cases.len(), 37, "the corpus must have 37 readiness cases");
    let mut ran = 0;
    for case in &cases {
        if NAMED_CASES.contains(&case.name.as_str()) {
            continue;
        }
        check_case(case);
        ran += 1;
    }
    assert_eq!(
        ran, 34,
        "the all-cases loop runs the 34 cases without a named test"
    );
    assert_eq!(ran + NAMED_CASES.len(), 37);
}

#[test]
fn blocked_epic_with_children() {
    run_named("blocked_epic_with_children");
}
#[test]
fn parent_of_parent() {
    run_named("parent_of_parent");
}
#[test]
fn deep_hierarchy() {
    run_named("deep_hierarchy");
}

fn run_named(name: &str) {
    let case = cases()
        .into_iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no case {name}"));
    check_case(&case);
}

#[test]
fn a_merged_cycle_still_answers() {
    // A cycle that arrives through a merge: ready/blocked must terminate and partition.
    let data = temp_data("merged-cycle");
    let graph = Graph {
        issues: vec![
            ("a".into(), "open".into()),
            ("b".into(), "open".into()),
            ("c".into(), "open".into()),
        ],
        blocks: vec![
            ("a".into(), "b".into()),
            ("b".into(), "c".into()),
            ("c".into(), "a".into()),
        ],
        ..Default::default()
    };
    build_graph(&data, &graph).expect("build");
    let (ready, blocked) = with_store_read(&data, |conn| {
        Ok((
            ready_issues(conn, &ListFilter::default())?,
            blocked_issues(conn)?,
        ))
    })
    .expect("read");
    assert!(ready.is_empty());
    assert_eq!(blocked.len(), 3);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_direct_and_an_inherited_reason_are_listed_once_and_direct_only_in_the_digest() {
    let data = temp_data("direct-and-inherited");
    // Two parent paths from the blocked epic to the child, so the ancestor
    // reason arrives twice and must be deduplicated; plus a direct blocker on
    // the child.
    let graph = Graph {
        issues: vec![
            ("epic".into(), "open".into()),
            ("left".into(), "open".into()),
            ("right".into(), "open".into()),
            ("child".into(), "open".into()),
            ("x".into(), "open".into()),
            ("y".into(), "open".into()),
        ],
        parents: vec![
            ("epic".into(), "left".into()),
            ("epic".into(), "right".into()),
            ("left".into(), "child".into()),
            ("right".into(), "child".into()),
        ],
        blocks: vec![("x".into(), "epic".into()), ("y".into(), "child".into())],
        ..Default::default()
    };
    build_graph(&data, &graph).expect("build");
    let blocked = with_store_read(&data, blocked_issues).expect("blocked");
    let child = blocked
        .iter()
        .find(|b| b.digest.id == "child")
        .expect("child is blocked");
    let reasons: Vec<(String, String)> = child
        .reasons
        .iter()
        .map(|r| (r.kind.clone(), r.id.clone()))
        .collect();
    let mut unique = reasons.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(reasons, unique, "reasons must not contain duplicates");
    assert_eq!(
        reasons,
        vec![
            ("ancestor".to_string(), "epic".to_string()),
            ("blocker".to_string(), "y".to_string())
        ]
    );
    assert_eq!(child.digest.blocked_by, vec!["y".to_string()]);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn ready_and_blocked_keep_list_order_and_the_ready_limit_applies_after_ordering() {
    let data = temp_data("ready-order-limit");
    let graph = Graph {
        issues: vec![
            ("d".into(), "open".into()),
            ("b".into(), "open".into()),
            ("a".into(), "open".into()),
            ("c".into(), "open".into()),
        ],
        blocks: vec![("a".into(), "b".into()), ("a".into(), "c".into())],
        ..Default::default()
    };
    build_graph(&data, &graph).expect("build");
    let (ready_all, ready_limited, blocked) = with_store_read(&data, |conn| {
        let ids = |digests: Vec<rbd_core::Digest>| -> Vec<String> {
            digests.into_iter().map(|digest| digest.id).collect()
        };
        Ok((
            ids(ready_issues(conn, &ListFilter::default())?),
            ids(ready_issues(
                conn,
                &ListFilter {
                    limit: Some(1),
                    ..ListFilter::default()
                },
            )?),
            blocked_issues(conn)?
                .into_iter()
                .map(|issue| issue.digest.id)
                .collect::<Vec<String>>(),
        ))
    })
    .expect("read");
    // All issues share priority and created_at, so list order is by id.
    assert_eq!(ready_all, vec!["a", "d"]);
    assert_eq!(ready_limited, vec!["a"]);
    assert_eq!(blocked, vec!["b", "c"]);
    let _ = std::fs::remove_dir_all(&data);
}

fn val(s: &str) -> relate::Value {
    relate::Value::String(s.into())
}

#[test]
fn blocked_by_and_parent_are_filled_in_every_digest_command() {
    let data = temp_data("digest-blocked-by");
    let now2 = "2026-12-22T17:52:02.000Z";
    let (a, b) = rbd_core::with_store_write(&data, |conn| {
        let mk = |conn: &mut relate::Connection, title: &str| {
            rbd_core::create_issue(
                conn,
                &rbd_core::NewIssue {
                    title: title.to_string(),
                    ..Default::default()
                },
                "rbd",
                "tester",
                NOW,
            )
            .map(|d| d.id)
        };
        Ok((mk(conn, "A")?, mk(conn, "B")?))
    })
    .expect("create a and b");
    rbd_core::with_store_write(&data, |conn| {
        conn.query_with_params("MATCH (a:Issue {name: $a}), (b:Issue {name: $b}) CREATE (a)-[:BLOCKS {created_at: $at, created_by: 'tester'}]->(b)", [("a".to_string(), val(&a)), ("b".to_string(), val(&b)), ("at".to_string(), val(NOW))].into_iter().collect())
            .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    }).expect("add the edge");
    let listed = rbd_core::with_store_read(&data, |conn| {
        rbd_core::list_issues(conn, &rbd_core::ListFilter::default())
    })
    .expect("list");
    assert_eq!(
        listed
            .iter()
            .find(|d| d.id == b)
            .expect("b listed")
            .blocked_by,
        vec![a.clone()]
    );
    let shown = rbd_core::with_store_read(&data, |conn| rbd_core::show_issue(conn, &b, false))
        .expect("show");
    assert_eq!(shown.blocked_by, vec![a.clone()]);
    let closed = rbd_core::with_store_write(&data, |conn| {
        rbd_core::close_issue_unchecked(conn, &b, None, now2)
    })
    .expect("close b");
    assert_eq!(closed.blocked_by, Vec::<String>::new());
    let updated = rbd_core::with_store_write(&data, |conn| {
        rbd_core::update_issue(
            conn,
            &rbd_core::IssueUpdate {
                id: a.clone(),
                notes: Some("n".into()),
                ..Default::default()
            },
            now2,
        )
    })
    .expect("update a");
    assert_eq!(updated.blocked_by, Vec::<String>::new());
    let reopened = rbd_core::with_store_write(&data, |conn| rbd_core::reopen_issue(conn, &b, now2))
        .expect("reopen b");
    assert_eq!(reopened.blocked_by, vec![a.clone()]);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn the_lowest_parent_id_wins_when_two_parents_exist() {
    let data = temp_data("two-parents-digest");
    let graph = Graph {
        issues: vec![("c".into(), "open".into())],
        parents: vec![("p2".into(), "c".into()), ("p1".into(), "c".into())],
        ..Default::default()
    };
    build_graph(&data, &graph).expect("build");
    let listed = rbd_core::with_store_read(&data, |conn| {
        rbd_core::list_issues(conn, &rbd_core::ListFilter::default())
    })
    .expect("list");
    assert_eq!(
        listed
            .iter()
            .find(|d| d.id == "c")
            .expect("c listed")
            .parent,
        Some("p1".to_string())
    );
    let shown = rbd_core::with_store_read(&data, |conn| rbd_core::show_issue(conn, "c", false))
        .expect("show");
    assert_eq!(shown.parent, Some("p1".to_string()));
    let _ = std::fs::remove_dir_all(&data);
}
