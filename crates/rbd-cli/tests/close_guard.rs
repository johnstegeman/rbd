//! The close guard through the CLI (ADR 0016): `rbd close` refuses an issue
//! with an open `BLOCKS` blocker or a pending gate with exit 4 and the refusal
//! envelope, and `--force` overrides the guard.

mod common;

use std::path::PathBuf;

use common::{create_issue, run_as, Fixture};
use serde_json::json;

/// A fresh store in `ws/` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

#[test]
fn close_refuses_a_blocked_issue_with_exit_4() {
    let (f, cwd) = store("close-guard-blocked");
    let blocker = create_issue(&f, &cwd, "Blocker", "ada");
    let blocked = create_issue(&f, &cwd, "Blocked", "ada");
    run_as(
        &f,
        &cwd,
        &["dep", "add", &blocker, "blocks", &blocked],
        "ada",
    )
    .ok();

    let message = format!(
        "cannot close blocked issue {blocked}: blocked by [{blocker}] (use --force to override)"
    );

    let run = run_as(&f, &cwd, &["--json", "close", &blocked], "ada");
    run.failed(4);
    let value = run.json();
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["code"], "blocked", "{value}");
    assert_eq!(value["error"]["message"], message.as_str(), "{value}");
    assert_eq!(value["error"]["retryable"], false, "{value}");
    assert_eq!(
        value["error"]["details"],
        json!({
            "closed": [],
            "refused": [{"id": blocked, "blockers": [blocker], "gates": []}]
        }),
        "{value}"
    );

    // Text mode prints the message line and exits 4.
    let text = run_as(&f, &cwd, &["close", &blocked], "ada");
    text.failed(4);
    assert_eq!(text.error_message(), message);
    assert!(text.stdout.trim().is_empty(), "{:?}", text.stdout);

    // The refused issue is still open.
    let shown = common::show(&f, &cwd, &blocked);
    assert_eq!(shown["status"], "open", "{shown}");
}

#[test]
fn close_force_succeeds_on_a_blocked_issue() {
    let (f, cwd) = store("close-guard-force");
    let blocker = create_issue(&f, &cwd, "Blocker", "ada");
    let blocked = create_issue(&f, &cwd, "Blocked", "ada");
    run_as(
        &f,
        &cwd,
        &["dep", "add", &blocker, "blocks", &blocked],
        "ada",
    )
    .ok();

    let run = run_as(&f, &cwd, &["--json", "close", &blocked, "--force"], "ada");
    run.ok();
    let value = run.json();
    assert_eq!(value["data"]["closed"][0]["status"], "closed", "{value}");
    assert_eq!(value["data"]["refused"], json!([]), "{value}");

    // The blocker is untouched and the forced close records nothing.
    let shown = common::show(&f, &cwd, &blocker);
    assert_eq!(shown["status"], "open", "{shown}");
    // `rbd init` writes an empty conflicts.jsonl; a forced close appends
    // nothing to it.
    let conflicts = std::fs::read_to_string(cwd.join(".rbd").join("conflicts.jsonl"))
        .expect("read conflicts.jsonl");
    assert!(
        conflicts.is_empty(),
        "a forced close records nothing: {conflicts}"
    );
}

#[test]
fn close_force_succeeds_on_a_gated_issue() {
    let (f, cwd) = store("close-guard-force-gate");
    let gated = create_issue(&f, &cwd, "Gated", "ada");
    let added = run_as(&f, &cwd, &["--json", "gate", "add", &gated], "ada");
    added.ok();
    let gate_id = added.json()["data"]["id"]
        .as_str()
        .expect("the gate id")
        .to_string();

    let run = run_as(&f, &cwd, &["--json", "close", &gated, "--force"], "ada");
    run.ok();
    let value = run.json();
    assert_eq!(value["data"]["closed"][0]["id"], json!(gated), "{value}");
    assert_eq!(value["data"]["refused"], json!([]), "{value}");

    // The gate stays pending (it is still listed by `gate list --all` on the
    // now closed issue) and nothing is appended to conflicts.jsonl. `rbd init`
    // writes the file empty, so "no record" is an empty file.
    let gates = common::gate_list(&f, &cwd, &["--all"]);
    assert_eq!(gates.len(), 1, "{gates:?}");
    assert_eq!(gates[0]["id"], json!(gate_id), "{gates:?}");
    assert_eq!(gates[0]["state"], json!("pending"), "{gates:?}");
    let conflicts = cwd.join(".rbd").join("conflicts.jsonl");
    let bytes = std::fs::read(&conflicts).unwrap_or_default();
    assert!(
        bytes.is_empty(),
        "a forced close records nothing: {:?}",
        String::from_utf8_lossy(&bytes)
    );
}

#[test]
fn close_closes_several_ids_in_either_order() {
    for (tag, reverse) in [
        ("close-guard-several-ab", false),
        ("close-guard-several-ba", true),
    ] {
        let (f, cwd) = store(tag);
        let a = create_issue(&f, &cwd, "A", "ada");
        let b = create_issue(&f, &cwd, "B", "ada");
        run_as(&f, &cwd, &["dep", "add", &a, "blocks", &b], "ada").ok();
        let args: Vec<&str> = if reverse {
            vec!["--json", "close", &b, &a]
        } else {
            vec!["--json", "close", &a, &b]
        };
        let run = run_as(&f, &cwd, &args, "ada");
        run.ok();
        let value = run.json();
        assert_eq!(value["ok"], true, "{tag}: {value}");
        let closed = value["data"]["closed"]
            .as_array()
            .unwrap_or_else(|| panic!("{tag}: closed is not an array: {value}"));
        assert_eq!(closed.len(), 2, "{tag}: {value}");
        let mut ids: Vec<&str> = closed
            .iter()
            .map(|digest| digest["id"].as_str().expect("a closed digest id"))
            .collect();
        ids.sort();
        let mut expected = vec![a.as_str(), b.as_str()];
        expected.sort();
        assert_eq!(ids, expected, "{tag}: {value}");
        assert!(
            closed.iter().all(|digest| digest["status"] == "closed"),
            "{tag}: {value}"
        );
        assert_eq!(value["data"]["refused"], json!([]), "{tag}: {value}");
        assert_eq!(value["data"]["warnings"], json!([]), "{tag}: {value}");
    }
}

#[test]
fn close_reports_partial_failure_with_exit_4() {
    let (f, cwd) = store("close-guard-partial");
    let blocker = create_issue(&f, &cwd, "Blocker", "ada");
    let held = create_issue(&f, &cwd, "Held", "ada");
    let free = create_issue(&f, &cwd, "Free", "ada");
    run_as(&f, &cwd, &["dep", "add", &blocker, "blocks", &held], "ada").ok();

    let run = run_as(&f, &cwd, &["--json", "close", &free, &held], "ada");
    run.failed(4);
    let value = run.json();
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["code"], "blocked", "{value}");
    assert_eq!(
        value["error"]["details"]["closed"],
        json!([free]),
        "{value}"
    );
    assert_eq!(
        value["error"]["details"]["refused"],
        json!([{"id": held, "blockers": [blocker], "gates": []}]),
        "{value}"
    );
    assert_eq!(common::show(&f, &cwd, &free)["status"], "closed");
    assert_eq!(common::show(&f, &cwd, &held)["status"], "open");

    // Text mode prints the closed line, then the refusal on stderr, and exits 4.
    let text = run_as(&f, &cwd, &["close", &free, &held], "ada");
    text.failed(4);
    assert_eq!(text.stdout.trim(), format!("closed {free}"));
    assert!(
        text.error_message()
            .starts_with(&format!("cannot close blocked issue {held}")),
        "{:?}",
        text.stderr
    );
}

#[test]
fn reopen_takes_several_ids() {
    let (f, cwd) = store("close-guard-reopen");
    let a = create_issue(&f, &cwd, "A", "ada");
    let b = create_issue(&f, &cwd, "B", "ada");
    run_as(&f, &cwd, &["close", &a, &b], "ada").ok();

    let run = run_as(&f, &cwd, &["--json", "reopen", &a, &b], "ada");
    run.ok();
    let value = run.json();
    assert_eq!(value["ok"], true, "{value}");
    let reopened = value["data"]["reopened"]
        .as_array()
        .unwrap_or_else(|| panic!("reopened is not an array: {value}"));
    assert_eq!(reopened.len(), 2, "{value}");
    let mut ids: Vec<&str> = reopened
        .iter()
        .map(|digest| digest["id"].as_str().expect("a reopened digest id"))
        .collect();
    ids.sort();
    let mut expected = vec![a.as_str(), b.as_str()];
    expected.sort();
    assert_eq!(ids, expected, "{value}");
    assert!(
        reopened.iter().all(|digest| digest["status"] == "open"),
        "{value}"
    );
    assert_eq!(value["data"]["refused"], json!([]), "{value}");

    // A non-closed id in the batch is refused with `conflict` and exit 4.
    let open = create_issue(&f, &cwd, "Open", "ada");
    run_as(&f, &cwd, &["close", &a], "ada").ok();
    let run = run_as(&f, &cwd, &["--json", "reopen", &a, &open], "ada");
    run.failed(4);
    let value = run.json();
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["code"], "conflict", "{value}");
    assert_eq!(value["error"]["details"]["reopened"], json!([a]), "{value}");
    assert_eq!(
        value["error"]["details"]["refused"],
        json!([{
            "id": open,
            "blockers": [],
            "gates": [],
            "error": {"code": "conflict", "message": format!("issue {open} is not closed")}
        }]),
        "{value}"
    );
    assert_eq!(common::show(&f, &cwd, &a)["status"], "open");
    assert_eq!(common::show(&f, &cwd, &open)["status"], "open");
}

#[test]
fn close_warns_on_stderr_about_the_open_children_it_left() {
    let (f, cwd) = store("close-guard-warning-text");
    let parent = create_issue(&f, &cwd, "Parent", "ada");
    let mut children = Vec::new();
    for title in ["First child", "Second child"] {
        let created = run_as(&f, &cwd, &["create", title, "--parent", &parent], "ada");
        created.ok();
        children.push(created.stdout.trim().to_string());
    }
    children.sort();

    // `--json` keeps the same warning in `data.warnings` and says nothing on
    // stderr.
    let run = run_as(&f, &cwd, &["--json", "close", &parent], "ada");
    run.ok();
    let value = run.json();
    assert_eq!(value["data"]["closed"][0]["id"], json!(parent), "{value}");
    assert_eq!(
        value["data"]["warnings"],
        json!([{"id": parent, "children": children}]),
        "{value}"
    );
    assert!(run.stderr.trim().is_empty(), "{:?}", run.stderr);

    // The text form prints `closed <id>` on stdout and the warning on stderr;
    // the children stay open.
    let other = create_issue(&f, &cwd, "Other parent", "ada");
    let created = run_as(
        &f,
        &cwd,
        &["create", "Third child", "--parent", &other],
        "ada",
    );
    created.ok();
    let other_child = created.stdout.trim().to_string();
    let text = run_as(&f, &cwd, &["close", &other], "ada");
    text.ok();
    assert_eq!(text.stdout.trim(), format!("closed {other}"));
    assert_eq!(
        text.stderr.trim(),
        format!("warning: {other} has open children: [{other_child}]"),
        "{:?}",
        text.stderr
    );
    let shown = common::show(&f, &cwd, &other_child);
    assert_eq!(shown["status"], json!("open"), "{shown}");
}
