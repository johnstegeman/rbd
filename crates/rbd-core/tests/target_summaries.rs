//! The batch edge-target read `show`'s text mode uses (Task 5): one read for
//! every id an issue's edges point at.

use std::path::PathBuf;

use rbd_core::{
    add_gate, create_issue, dep_add, resolve_gate, target_summaries, with_store_read,
    with_store_write, NewIssue, TargetKind,
};

fn fresh(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("rbd-targets-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("create the temp vault");
    data
}

#[test]
fn reads_issue_and_gate_targets_in_one_call() {
    let data = fresh("mixed");
    let now = "2026-12-31T09:15:00.000Z";
    let (blocker, child, gate) = with_store_write(&data, |conn| {
        let blocker = create_issue(
            conn,
            &NewIssue {
                title: "the blocker".into(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            now,
        )?;
        let child = create_issue(
            conn,
            &NewIssue {
                title: "the child".into(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            now,
        )?;
        dep_add(conn, &blocker.id, "blocks", &child.id, "tester", now)?;
        let gate = add_gate(conn, &child.id, Some("review"), "human", "tester", now)?;
        Ok((blocker.id, child.id, gate.id))
    })
    .expect("seed");
    let passed_gate = with_store_write(&data, |conn| resolve_gate(conn, &gate, now))
        .expect("pass the gate")
        .gate
        .id;

    let ids = vec![
        blocker.clone(),
        child.clone(),
        gate.clone(),
        "rbd-zzzz".to_string(),
    ];
    let map = with_store_read(&data, |conn| target_summaries(conn, &ids)).expect("read");

    let issue = map.get(&blocker).expect("blocker");
    assert_eq!(issue.kind, TargetKind::Issue);
    assert_eq!(issue.state, "open");
    assert_eq!(issue.title, "the blocker");
    let gate_summary = map.get(&passed_gate).expect("gate");
    assert_eq!(gate_summary.kind, TargetKind::Gate);
    assert_eq!(gate_summary.state, "passed");
    assert_eq!(gate_summary.title, "");
    assert!(!map.contains_key("rbd-zzzz"), "{map:?}");

    let empty = with_store_read(&data, |conn| target_summaries(conn, &[])).expect("empty");
    assert!(empty.is_empty());
}
