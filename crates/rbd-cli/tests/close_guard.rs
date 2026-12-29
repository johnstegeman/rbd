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
    assert_eq!(value["data"]["status"], "closed", "{value}");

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
