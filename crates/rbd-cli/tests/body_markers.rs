//! ADR 0023: a body value relate refuses (a NUL byte) is `Error::Validation`
//! (exit 6) and the JSON envelope's error code is `validation`, driven through
//! the built `rbd` binary against a temporary store.
//!
//! A NUL byte cannot travel through argv (it terminates every C string), so
//! the description is fed through stdin with `--description -`, the documented
//! way a body text reaches `create` without the command-line limit.

mod common;

use std::path::PathBuf;

use common::{run_as, run_with_stdin, Fixture};
/// A fresh store in `ws/` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

#[test]
fn a_nul_byte_in_a_body_property_is_exit_6_with_validation_code() {
    let (f, cwd) = store("nul-body");
    let run = run_with_stdin(
        &f,
        &cwd,
        &[
            "--json",
            "create",
            "nul",
            "--description",
            "-",
            "--acceptance",
            "acc",
        ],
        "ada",
        "a\0b",
    );
    run.failed(6);
    let envelope = run.json();
    assert_eq!(envelope["ok"], false, "{envelope}");
    assert_eq!(envelope["error"]["code"], "validation", "{envelope}");
    let message = envelope["error"]["message"].as_str().expect("message");
    assert!(message.contains("body: NUL byte in body text"), "{message}");
    assert!(message.contains("Issue/"), "the record is named: {message}");
    assert!(
        message.contains("description") && message.contains("acceptance"),
        "{message}"
    );

    // The store stays usable after the refusal: a later create succeeds and
    // the refused one is absent.
    let run = run_as(&f, &cwd, &["--json", "create", "after"], "ada");
    run.ok();
    let run = run_as(&f, &cwd, &["--json", "list"], "ada");
    run.ok();
    let listed = run.json()["data"].as_array().expect("array").clone();
    let titles: Vec<&str> = listed
        .iter()
        .map(|issue| issue["title"].as_str().expect("title"))
        .collect();
    assert_eq!(titles, vec!["after"]);
}
