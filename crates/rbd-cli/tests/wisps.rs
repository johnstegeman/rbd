//! CLI integration tests for wisps (step 7a, task 8):
//! `docs/design/remaining-commands.md` section 4 — `wisp create`, `wisp list`,
//! `wisp show`, `wisp close`, `wisp promote`, `wisp delete` and `wisp gc`,
//! driven through the built `rbd` binary against a temporary store.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread::sleep;
use std::time::Duration;

mod common;

use common::{create_issue, list_all, run_as, Fixture, Run};

/// A fresh store in `ws/` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

/// A fresh store in `ws/` with an explicit prefix, initialised as `ada`.
fn store_with_prefix(tag: &str, prefix: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", prefix], "ada").ok();
    (f, cwd)
}

fn data_dir(cwd: &Path) -> PathBuf {
    cwd.join(".rbd").join("data")
}

fn wisp_note(cwd: &Path, id: &str) -> PathBuf {
    data_dir(cwd).join("Wisp").join(format!("{id}.md"))
}

fn issue_note(cwd: &Path, id: &str) -> PathBuf {
    data_dir(cwd).join("Issue").join(format!("{id}.md"))
}

/// Run `rbd` as `actor` with `input` on stdin.
fn run_with_stdin(f: &Fixture, cwd: &Path, args: &[&str], actor: &str, input: &str) -> Run {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let env = [("RBD_ACTOR".to_string(), actor.to_string())];
    let mut child = f
        .rbd_command(&args, cwd, &f.home, &env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rbd");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    Run::from_output(child.wait_with_output().expect("wait rbd"))
}

/// Create a wisp through the CLI (`--json`) and return its digest data.
fn create_wisp_json(f: &Fixture, cwd: &Path, args: &[&str], actor: &str) -> serde_json::Value {
    let mut full = vec!["--json", "wisp", "create"];
    full.extend_from_slice(args);
    let run = run_as(f, cwd, &full, actor);
    run.ok();
    run.json()["data"].clone()
}

/// Create a wisp through the CLI and return its id.
fn create_wisp(f: &Fixture, cwd: &Path, title: &str, actor: &str) -> String {
    let data = create_wisp_json(f, cwd, &[title], actor);
    data["id"].as_str().expect("wisp id").to_string()
}

/// The full wisp object of `rbd --json wisp show <id>`. The id goes after
/// `--` because the `-w-<hash>` abbreviation form would otherwise read as a
/// flag to clap.
fn show_wisp(f: &Fixture, cwd: &Path, id: &str, actor: &str) -> serde_json::Value {
    let run = run_as(f, cwd, &["--json", "wisp", "show", "--", id], actor);
    run.ok();
    run.json()["data"].clone()
}

/// The wisp ids of `rbd --json wisp list <extra...>`, in order.
fn wisp_ids(f: &Fixture, cwd: &Path, extra: &[&str], actor: &str) -> Vec<String> {
    let mut args = vec!["--json", "wisp", "list"];
    args.extend_from_slice(extra);
    let run = run_as(f, cwd, &args, actor);
    run.ok();
    run.json()["data"]
        .as_array()
        .expect("array")
        .iter()
        .map(|wisp| wisp["id"].as_str().expect("id").to_string())
        .collect()
}

/// True when a digest array holds this id.
fn has_id(data: &serde_json::Value, id: &str) -> bool {
    data.as_array()
        .expect("array")
        .iter()
        .any(|entry| entry["id"] == id)
}

/// Seed a Wisp node directly in the store with fixed timestamps, for the id
/// resolution and gc tests.
fn seed_wisp(
    data: &Path,
    id: &str,
    status: &str,
    created_at: &str,
    updated_at: &str,
    closed_at: Option<&str>,
) {
    rbd_core::with_store_write(data, |conn| {
        let mut props = String::from(
            "name: $name, title: $title, status: $status, priority: 2, type: 'task', \
             created_at: $created_at, updated_at: $updated_at, created_by: 'ada'",
        );
        let mut params = BTreeMap::new();
        params.insert("name".to_string(), relate::Value::String(id.into()));
        params.insert(
            "title".to_string(),
            relate::Value::String(format!("Scratch {id}").as_str().into()),
        );
        params.insert("status".to_string(), relate::Value::String(status.into()));
        params.insert(
            "created_at".to_string(),
            relate::Value::String(created_at.into()),
        );
        params.insert(
            "updated_at".to_string(),
            relate::Value::String(updated_at.into()),
        );
        if let Some(closed_at) = closed_at {
            props.push_str(", closed_at: $closed_at");
            params.insert(
                "closed_at".to_string(),
                relate::Value::String(closed_at.into()),
            );
        }
        conn.query_with_params(&format!("CREATE (:Wisp {{{props}}})"), params)
            .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("seed a wisp");
}

#[test]
fn wisp_create_list_show_and_invisibility() {
    let (f, cwd) = store("wisp-create");
    let issue = create_issue(&f, &cwd, "Durable work", "ada");

    // `--json wisp create` returns the digest; the id is `<prefix>-w-<hash>`.
    let data = create_wisp_json(
        &f,
        &cwd,
        &[
            "Scratch idea",
            "-t",
            "bug",
            "-p",
            "1",
            "-d",
            "body text",
            "--design",
            "design text",
            "--acceptance",
            "the criteria",
            "--notes",
            "notes text",
            "--label",
            "beta",
            "--label",
            "alpha",
        ],
        "ada",
    );
    let id = data["id"].as_str().expect("id").to_string();
    assert!(id.starts_with("rbd-w-"), "{id}");
    assert_eq!(id.len(), "rbd-w-".len() + 4, "{id}");
    assert_eq!(data["title"], "Scratch idea");
    assert_eq!(data["status"], "open");
    assert_eq!(data["priority"], 1);
    assert_eq!(data["type"], "bug");
    assert!(data["assignee"].is_null(), "{data}");
    assert!(data["parent"].is_null(), "{data}");
    assert_eq!(data["blocked_by"], serde_json::json!([]));

    // The note lives in the gitignored `Wisp/` folder with every field.
    let note = std::fs::read_to_string(wisp_note(&cwd, &id))
        .unwrap_or_else(|err| panic!("cannot read wisp note: {err}"));
    for expected in [
        "type: Wisp".to_string(),
        format!("name: {id}"),
        "Scratch idea".to_string(),
        "body text".to_string(),
        "design text".to_string(),
        "the criteria".to_string(),
        "notes text".to_string(),
        "alpha".to_string(),
        "beta".to_string(),
    ] {
        assert!(note.contains(&expected), "missing {expected:?} in:\n{note}");
    }

    // `wisp show --json` carries every property and no edges.
    let shown = show_wisp(&f, &cwd, &id, "ada");
    assert_eq!(shown["id"], id.as_str());
    assert_eq!(shown["title"], "Scratch idea");
    assert_eq!(shown["status"], "open");
    assert_eq!(shown["priority"], 1);
    assert_eq!(shown["type"], "bug");
    assert!(shown["assignee"].is_null(), "{shown}");
    assert_eq!(shown["labels"], serde_json::json!(["alpha", "beta"]));
    assert_eq!(shown["created_by"], "ada");
    let created_at = shown["created_at"].as_str().expect("created_at");
    assert_eq!(created_at.len(), 24, "{created_at}");
    assert!(created_at.ends_with('Z'), "{created_at}");
    assert_eq!(shown["updated_at"], created_at);
    assert!(shown["closed_at"].is_null(), "{shown}");
    assert!(shown["close_reason"].is_null(), "{shown}");
    assert_eq!(shown["description"], "body text");
    assert_eq!(shown["design"], "design text");
    assert_eq!(shown["acceptance"], "the criteria");
    assert_eq!(shown["notes"], "notes text");
    assert!(shown["external_ref"].is_null(), "{shown}");
    assert!(
        shown.get("edges").is_none(),
        "a wisp has no edges object: {shown}"
    );

    // `wisp list` lists the wisp; the text form is the digest line.
    assert_eq!(wisp_ids(&f, &cwd, &[], "ada"), vec![id.clone()]);
    assert_eq!(wisp_ids(&f, &cwd, &["--all"], "ada"), vec![id.clone()]);
    let run = run_as(&f, &cwd, &["wisp", "list"], "ada");
    run.ok();
    assert_eq!(
        run.stdout.trim(),
        format!("{id} open p1 bug Scratch idea"),
        "{:?}",
        run.stdout
    );

    // A wisp never appears in `list` (even `--all`), `ready` or `blocked`.
    let list = list_all(&f, &cwd);
    assert!(!has_id(&list, &id), "{list}");
    assert!(has_id(&list, &issue), "{list}");
    let run = run_as(&f, &cwd, &["--json", "list"], "ada");
    run.ok();
    assert!(!has_id(&run.json()["data"], &id));
    let run = run_as(&f, &cwd, &["--json", "ready"], "ada");
    run.ok();
    assert!(!has_id(&run.json()["data"], &id));
    let run = run_as(&f, &cwd, &["--json", "blocked"], "ada");
    run.ok();
    assert!(!has_id(&run.json()["data"], &id));

    // `dep` and `comment` refuse a wisp endpoint with exit 6.
    let run = run_as(&f, &cwd, &["dep", "add", &id, "blocks", &issue], "ada");
    run.failed(6);
    assert!(run.error_message().contains("is a wisp"), "{}", run.stderr);
    let run = run_as(&f, &cwd, &["dep", "add", &issue, "blocks", &id], "ada");
    run.failed(6);
    assert!(run.error_message().contains("is a wisp"), "{}", run.stderr);
    let run = run_as(&f, &cwd, &["dep", "list", &id], "ada");
    run.failed(6);
    let run = run_as(&f, &cwd, &["comment", "add", &id, "hello"], "ada");
    run.failed(6);
    assert_eq!(run.error_message(), "comments are for issues");
}

#[test]
fn wisp_create_text_output_stdin_and_validation() {
    let (f, cwd) = store("wisp-create-text");

    // The text form prints the new wisp id.
    let run = run_as(&f, &cwd, &["wisp", "create", "Plain scratch"], "ada");
    run.ok();
    let id = run.stdout.trim().to_string();
    assert!(id.starts_with("rbd-w-"), "{id}");

    // `-d -` reads the description from stdin, keeping the trailing newline.
    let run = run_with_stdin(
        &f,
        &cwd,
        &["--json", "wisp", "create", "From stdin", "-d", "-"],
        "ada",
        "line one\nline two\n",
    );
    run.ok();
    let second = run.json()["data"]["id"]
        .as_str()
        .expect("wisp id")
        .to_string();
    assert_eq!(
        show_wisp(&f, &cwd, &second, "ada")["description"],
        "line one\nline two\n"
    );

    // `-` for the title reads it from stdin too.
    let run = run_with_stdin(
        &f,
        &cwd,
        &["--json", "wisp", "create", "-"],
        "ada",
        "Title from stdin\n",
    );
    run.ok();
    let third = run.json()["data"]["id"]
        .as_str()
        .expect("wisp id")
        .to_string();
    assert_eq!(
        show_wisp(&f, &cwd, &third, "ada")["title"],
        "Title from stdin\n"
    );

    // Same validation as `create`: empty title is exit 6, bad type and
    // priority are exit 2.
    let run = run_as(&f, &cwd, &["wisp", "create", "  "], "ada");
    run.failed(6);
    let run = run_as(&f, &cwd, &["wisp", "create", "Bad", "-t", "nope"], "ada");
    run.failed(2);
    let run = run_as(&f, &cwd, &["wisp", "create", "Bad", "-p", "9"], "ada");
    run.failed(2);
    let run = run_as(&f, &cwd, &["wisp", "create", "Bad", "--label", " "], "ada");
    run.failed(6);
}

#[test]
fn wisp_show_id_resolution_rules() {
    let (f, cwd) = store("wisp-resolve");
    let data = data_dir(&cwd);
    let at = "2026-12-23T10:00:00.000Z";
    seed_wisp(&data, "rbd-w-abcd1", "open", at, at, None);
    seed_wisp(&data, "rbd-w-abcd2", "open", at, at, None);

    // Full id, and a suffix that carries the `w-` marker with the hash.
    assert_eq!(
        show_wisp(&f, &cwd, "rbd-w-abcd1", "ada")["id"],
        "rbd-w-abcd1"
    );
    assert_eq!(show_wisp(&f, &cwd, "w-abcd1", "ada")["id"], "rbd-w-abcd1");
    assert_eq!(show_wisp(&f, &cwd, "W-ABCD1", "ada")["id"], "rbd-w-abcd1");

    // A suffix shorter than 4 characters after `w-` is exit 6.
    let run = run_as(&f, &cwd, &["wisp", "show", "w-abc"], "ada");
    run.failed(6);
    // A bare hash is not valid for a wisp: exit 6, not a lookup.
    for bare in ["abcd1", "abcd"] {
        let run = run_as(&f, &cwd, &["--json", "wisp", "show", bare], "ada");
        run.failed(6);
        assert_eq!(run.json()["error"]["code"], "validation");
    }
    // Several matches is exit 6 with the candidates.
    let run = run_as(&f, &cwd, &["wisp", "show", "w-abcd"], "ada");
    run.failed(6);
    let message = run.error_message();
    assert!(message.contains("rbd-w-abcd1"), "{message}");
    assert!(message.contains("rbd-w-abcd2"), "{message}");
    // A full-id-shaped argument never abbreviates; no match is exit 3.
    let run = run_as(&f, &cwd, &["wisp", "show", "rbd-w-abcd"], "ada");
    run.failed(3);
    let run = run_as(&f, &cwd, &["wisp", "show", "rbd-w-zzzz"], "ada");
    run.failed(3);
    let run = run_as(&f, &cwd, &["wisp", "show", "w-zzzz"], "ada");
    run.failed(3);

    // The other wisp commands resolve the same way.
    let run = run_as(&f, &cwd, &["wisp", "close", "w-abcd1"], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), "closed rbd-w-abcd1");
}

#[test]
fn wisp_close_sets_fields_and_is_a_no_op_when_already_closed() {
    let (f, cwd) = store("wisp-close");
    let id = create_wisp(&f, &cwd, "To close", "ada");
    sleep(Duration::from_millis(5));

    let run = run_as(
        &f,
        &cwd,
        &["--json", "wisp", "close", &id, "--reason", "done with it"],
        "ada",
    );
    run.ok();
    let digest = run.json()["data"].clone();
    assert_eq!(digest["id"], id.as_str());
    assert_eq!(digest["status"], "closed");

    let closed = show_wisp(&f, &cwd, &id, "ada");
    assert_eq!(closed["status"], "closed");
    let closed_at = closed["closed_at"].as_str().expect("closed_at").to_string();
    assert_eq!(closed_at.len(), 24, "{closed_at}");
    assert!(closed_at.ends_with('Z'), "{closed_at}");
    assert_eq!(closed["close_reason"], "done with it");
    assert_eq!(closed["updated_at"], closed_at.as_str());

    // Closing a closed wisp changes nothing, even with a new reason.
    sleep(Duration::from_millis(5));
    let run = run_as(
        &f,
        &cwd,
        &["--json", "wisp", "close", &id, "--reason", "second reason"],
        "ada",
    );
    run.ok();
    let again = show_wisp(&f, &cwd, &id, "ada");
    assert_eq!(again["closed_at"], closed_at.as_str());
    assert_eq!(again["updated_at"], closed_at.as_str());
    assert_eq!(again["close_reason"], "done with it");

    // A closed wisp is left out of `wisp list` unless `--all`.
    assert!(wisp_ids(&f, &cwd, &[], "ada").is_empty());
    assert_eq!(wisp_ids(&f, &cwd, &["--all"], "ada"), vec![id.clone()]);
    let run = run_as(&f, &cwd, &["--json", "wisp", "list", "--all"], "ada");
    run.ok();
    assert_eq!(run.json()["data"][0]["status"], "closed");

    // The text form says `closed <id>`; a missing wisp is exit 3.
    let second = create_wisp(&f, &cwd, "Another", "ada");
    let run = run_as(&f, &cwd, &["wisp", "close", &second], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), format!("closed {second}"));
    let run = run_as(&f, &cwd, &["wisp", "close", "rbd-w-zzzz"], "ada");
    run.failed(3);
}

#[test]
fn wisp_close_reason_reads_stdin_with_a_dash() {
    let (f, cwd) = store("wisp-close-stdin");
    let id = create_wisp(&f, &cwd, "Stdin close", "ada");
    let run = run_with_stdin(
        &f,
        &cwd,
        &["--json", "wisp", "close", &id, "--reason", "-"],
        "ada",
        "from stdin\n",
    );
    run.ok();
    let shown = show_wisp(&f, &cwd, &id, "ada");
    assert_eq!(shown["close_reason"], "from stdin\n");
}

#[test]
fn wisp_promote_copies_everything_and_removes_the_wisp() {
    let (f, cwd) = store("wisp-promote");
    // An existing issue makes the store's issue count non-zero.
    let _existing = create_issue(&f, &cwd, "Already here", "ada");
    let wisp = create_wisp_json(
        &f,
        &cwd,
        &[
            "Promote me",
            "-t",
            "feature",
            "-p",
            "0",
            "-d",
            "the description",
            "--design",
            "the design",
            "--acceptance",
            "the acceptance",
            "--notes",
            "the notes",
            "--label",
            "one",
            "--label",
            "two",
        ],
        "ada",
    );
    let wisp_id = wisp["id"].as_str().expect("wisp id").to_string();
    let before = show_wisp(&f, &cwd, &wisp_id, "ada");
    let created_at = before["created_at"]
        .as_str()
        .expect("created_at")
        .to_string();
    sleep(Duration::from_millis(5));

    let run = run_as(&f, &cwd, &["--json", "wisp", "promote", &wisp_id], "grace");
    run.ok();
    let outcome = run.json()["data"].clone();
    assert_eq!(outcome["wisp"], wisp_id.as_str());
    let issue_id = outcome["issue"].as_str().expect("issue id").to_string();
    assert!(issue_id.starts_with("rbd-"), "{issue_id}");
    assert!(!issue_id.starts_with("rbd-w-"), "{issue_id}");
    assert_eq!(issue_id.len(), "rbd-".len() + 4, "{issue_id}");
    assert_eq!(
        outcome.as_object().expect("object").len(),
        2,
        "promote --json data is {{wisp, issue}}: {outcome}"
    );

    // The promoted issue carries every property and body section, keeps
    // `created_at` and `created_by`, and has a new `updated_at`.
    let issue = common::show(&f, &cwd, &issue_id);
    assert_eq!(issue["title"], "Promote me");
    assert_eq!(issue["status"], "open");
    assert_eq!(issue["priority"], 0);
    assert_eq!(issue["type"], "feature");
    assert_eq!(issue["labels"], serde_json::json!(["one", "two"]));
    assert_eq!(issue["description"], "the description");
    assert_eq!(issue["design"], "the design");
    assert_eq!(issue["acceptance"], "the acceptance");
    assert_eq!(issue["notes"], "the notes");
    assert_eq!(issue["created_at"], created_at.as_str());
    assert_eq!(issue["created_by"], "ada");
    assert_ne!(issue["updated_at"], created_at.as_str());
    assert!(issue["closed_at"].is_null(), "{issue}");
    assert!(issue["close_reason"].is_null(), "{issue}");

    // The wisp node and its note are gone; the issue note is on disk.
    assert!(!wisp_note(&cwd, &wisp_id).exists());
    assert!(issue_note(&cwd, &issue_id).is_file());
    let run = run_as(&f, &cwd, &["wisp", "show", &wisp_id], "ada");
    run.failed(3);
    assert!(wisp_ids(&f, &cwd, &["--all"], "ada").is_empty());
    let list = list_all(&f, &cwd);
    assert!(has_id(&list, &issue_id), "{list}");
    assert!(!has_id(&list, &wisp_id), "{list}");

    // The text form is `<wisp> -> <issue>`.
    let second = create_wisp(&f, &cwd, "Second promote", "ada");
    let run = run_as(&f, &cwd, &["wisp", "promote", &second], "ada");
    run.ok();
    let text = run.stdout.trim();
    let (from, to) = text.split_once(" -> ").expect("`<wisp> -> <issue>`");
    assert_eq!(from, second);
    assert!(
        to.starts_with("rbd-") && !to.starts_with("rbd-w-"),
        "{text}"
    );

    // Promoting a missing wisp is exit 3.
    let run = run_as(&f, &cwd, &["wisp", "promote", "rbd-w-zzzz"], "ada");
    run.failed(3);
}

#[test]
fn a_closed_wisp_promotes_as_a_closed_issue() {
    let (f, cwd) = store("wisp-promote-closed");
    let id = create_wisp(&f, &cwd, "Closed scratch", "ada");
    sleep(Duration::from_millis(5));
    run_as(
        &f,
        &cwd,
        &["wisp", "close", &id, "--reason", "settled"],
        "ada",
    )
    .ok();
    let closed = show_wisp(&f, &cwd, &id, "ada");
    let closed_at = closed["closed_at"].as_str().expect("closed_at").to_string();
    sleep(Duration::from_millis(5));

    let run = run_as(&f, &cwd, &["--json", "wisp", "promote", &id], "ada");
    run.ok();
    let issue_id = run.json()["data"]["issue"]
        .as_str()
        .expect("issue id")
        .to_string();
    let issue = common::show(&f, &cwd, &issue_id);
    assert_eq!(issue["status"], "closed");
    assert_eq!(issue["closed_at"], closed_at.as_str());
    assert_eq!(issue["close_reason"], "settled");
    assert_eq!(issue["created_at"], closed["created_at"].as_str().unwrap());
    assert_eq!(issue["created_by"], "ada");
    assert_ne!(issue["updated_at"], closed_at.as_str());
    assert!(!wisp_note(&cwd, &id).exists());
}

#[test]
fn wisp_delete_needs_yes_and_removes_the_note_and_node() {
    let (f, cwd) = store("wisp-delete");
    let id = create_wisp(&f, &cwd, "Delete me", "ada");
    let note = wisp_note(&cwd, &id);
    assert!(note.is_file(), "the wisp note is on disk");

    // Without --yes: exit 2, and the note stays.
    let run = run_as(&f, &cwd, &["wisp", "delete", &id], "ada");
    run.failed(2);
    let run = run_as(&f, &cwd, &["--json", "wisp", "delete", &id], "ada");
    run.failed(2);
    assert_eq!(run.json()["error"]["code"], "usage");
    assert!(note.is_file(), "the note must stay without --yes");
    assert_eq!(show_wisp(&f, &cwd, &id, "ada")["id"], id.as_str());

    // With --yes: the note and node are gone.
    let run = run_as(&f, &cwd, &["wisp", "delete", &id, "--yes"], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), format!("deleted {id}"));
    assert!(!note.exists(), "the wisp note is removed");
    let run = run_as(&f, &cwd, &["wisp", "show", &id], "ada");
    run.failed(3);
    assert!(wisp_ids(&f, &cwd, &["--all"], "ada").is_empty());
    // Deleting again: the wisp is not found.
    let run = run_as(&f, &cwd, &["wisp", "delete", &id, "--yes"], "ada");
    run.failed(3);
}

#[test]
fn wisp_gc_follows_the_candidate_table() {
    let (f, cwd) = store("wisp-gc");
    let data = data_dir(&cwd);
    let old = "2000-01-01T00:00:00.000Z";
    let future = "9999-01-01T00:00:00.000Z";
    seed_wisp(&data, "rbd-w-clos", "closed", old, old, Some(old));
    seed_wisp(&data, "rbd-w-cnew", "closed", old, old, Some(future));
    seed_wisp(&data, "rbd-w-open", "open", old, old, None);
    seed_wisp(&data, "rbd-w-onrw", "open", old, future, None);
    seed_wisp(&data, "rbd-w-prog", "in_progress", old, old, None);
    seed_wisp(&data, "rbd-w-defr", "deferred", old, old, None);
    for id in [
        "rbd-w-clos",
        "rbd-w-cnew",
        "rbd-w-open",
        "rbd-w-onrw",
        "rbd-w-prog",
        "rbd-w-defr",
    ] {
        assert!(wisp_note(&cwd, id).is_file(), "seeded note {id} is on disk");
    }

    // Dry run: candidates only, nothing deleted, age echoed.
    let run = run_as(&f, &cwd, &["--json", "wisp", "gc"], "ada");
    run.ok();
    let gc = run.json()["data"].clone();
    assert_eq!(gc["dry_run"], true);
    assert_eq!(gc["age"], "24h");
    assert_eq!(gc["candidates"], serde_json::json!(["rbd-w-clos"]));
    assert_eq!(gc["deleted"], serde_json::json!([]));
    assert!(
        wisp_note(&cwd, "rbd-w-clos").is_file(),
        "dry run deletes nothing"
    );

    // `--abandoned` adds old open wisps; in_progress/deferred are never
    // candidates, and a recent closed wisp is not either.
    let run = run_as(&f, &cwd, &["--json", "wisp", "gc", "--abandoned"], "ada");
    run.ok();
    let gc = run.json()["data"].clone();
    assert_eq!(gc["dry_run"], true);
    assert_eq!(
        gc["candidates"],
        serde_json::json!(["rbd-w-clos", "rbd-w-open"])
    );
    assert_eq!(gc["deleted"], serde_json::json!([]));

    // Other accepted ages parse and are echoed.
    for age in ["30m", "2d"] {
        let run = run_as(&f, &cwd, &["--json", "wisp", "gc", "--age", age], "ada");
        run.ok();
        assert_eq!(run.json()["data"]["age"], age);
        assert_eq!(
            run.json()["data"]["candidates"],
            serde_json::json!(["rbd-w-clos"])
        );
    }

    // `--force` deletes the candidates and their notes.
    let run = run_as(&f, &cwd, &["--json", "wisp", "gc", "--force"], "ada");
    run.ok();
    let gc = run.json()["data"].clone();
    assert_eq!(gc["dry_run"], false);
    assert_eq!(gc["candidates"], serde_json::json!(["rbd-w-clos"]));
    assert_eq!(gc["deleted"], serde_json::json!(["rbd-w-clos"]));
    assert!(!wisp_note(&cwd, "rbd-w-clos").exists());
    let remaining = wisp_ids(&f, &cwd, &["--all"], "ada");
    assert!(
        !remaining.contains(&"rbd-w-clos".to_string()),
        "{remaining:?}"
    );
    assert!(
        remaining.contains(&"rbd-w-cnew".to_string()),
        "{remaining:?}"
    );
    assert!(
        remaining.contains(&"rbd-w-open".to_string()),
        "{remaining:?}"
    );

    // `--abandoned --force` deletes the old open wisp; in_progress, deferred
    // and the recent closed wisp stay.
    let run = run_as(
        &f,
        &cwd,
        &["--json", "wisp", "gc", "--abandoned", "--force"],
        "ada",
    );
    run.ok();
    let gc = run.json()["data"].clone();
    assert_eq!(gc["candidates"], serde_json::json!(["rbd-w-open"]));
    assert_eq!(gc["deleted"], serde_json::json!(["rbd-w-open"]));
    assert!(!wisp_note(&cwd, "rbd-w-open").exists());
    let mut remaining = wisp_ids(&f, &cwd, &["--all"], "ada");
    remaining.sort();
    assert_eq!(
        remaining,
        vec!["rbd-w-cnew", "rbd-w-defr", "rbd-w-onrw", "rbd-w-prog"]
    );
    for id in ["rbd-w-cnew", "rbd-w-defr", "rbd-w-onrw", "rbd-w-prog"] {
        assert!(wisp_note(&cwd, id).is_file(), "{id} note must stay");
    }

    // No candidates left: empty arrays on a dry run.
    let run = run_as(&f, &cwd, &["--json", "wisp", "gc", "--abandoned"], "ada");
    run.ok();
    assert_eq!(run.json()["data"]["candidates"], serde_json::json!([]));
}

#[test]
fn wisp_gc_rejects_a_bad_age_with_exit_2() {
    let (f, cwd) = store("wisp-gc-age");
    for bad in ["24", "h", "1w", "1.5h", "abc", ""] {
        let run = run_as(&f, &cwd, &["--json", "wisp", "gc", "--age", bad], "ada");
        run.failed(2);
        let envelope = run.json();
        assert_eq!(envelope["error"]["code"], "usage", "bad age {bad:?}");
        let message = envelope["error"]["message"].as_str().expect("message");
        assert_eq!(
            message,
            format!("invalid age {bad:?}; expected <n>m, <n>h or <n>d"),
            "bad age {bad:?}"
        );
    }
    // A negative age reaches our parser through `--age=`.
    let run = run_as(&f, &cwd, &["--json", "wisp", "gc", "--age=-1h"], "ada");
    run.failed(2);
    let message = run.json()["error"]["message"]
        .as_str()
        .expect("message")
        .to_string();
    assert_eq!(message, "invalid age \"-1h\"; expected <n>m, <n>h or <n>d");
}

#[test]
fn wisp_list_orders_by_priority_then_created_at_then_id() {
    let (f, cwd) = store("wisp-order");
    let p2_first = create_wisp_json(&f, &cwd, &["First two", "-p", "2"], "ada")["id"]
        .as_str()
        .expect("wisp id")
        .to_string();
    sleep(Duration::from_millis(5));
    let p1 = create_wisp_json(&f, &cwd, &["Later one", "-p", "1"], "ada")["id"]
        .as_str()
        .expect("wisp id")
        .to_string();
    sleep(Duration::from_millis(5));
    let p2_second = create_wisp_json(&f, &cwd, &["Second two", "-p", "2"], "ada")["id"]
        .as_str()
        .expect("wisp id")
        .to_string();

    // Priority first, then `created_at`, then id: the P1 wisp leads, and the
    // two P2 wisps keep their creation order.
    assert_eq!(
        wisp_ids(&f, &cwd, &[], "ada"),
        vec![p1.clone(), p2_first.clone(), p2_second.clone()]
    );

    // Two wisps with the same priority and `created_at` order by id.
    let data = data_dir(&cwd);
    let seeded = rbd_core::with_store_write(&data, |conn| {
        let mut ids = Vec::new();
        for title in ["Tie one", "Tie two"] {
            let digest = rbd_core::create_wisp(
                conn,
                &rbd_core::NewIssue {
                    title: title.to_string(),
                    priority: Some(0),
                    ..rbd_core::NewIssue::default()
                },
                "rbd",
                "ada",
                "2000-01-01T00:00:00.000Z",
            )?;
            ids.push(digest.id);
        }
        Ok(ids)
    })
    .expect("seed tie-break wisps");
    let mut expected = seeded;
    expected.sort();
    expected.extend([p1, p2_first, p2_second]);
    assert_eq!(wisp_ids(&f, &cwd, &[], "ada"), expected);
}

#[test]
fn wisp_create_accepts_each_of_the_eight_types() {
    let (f, cwd) = store("wisp-types");
    for type_ in [
        "task", "bug", "feature", "epic", "chore", "decision", "spike", "story",
    ] {
        let digest = create_wisp_json(&f, &cwd, &[&format!("A {type_} wisp"), "-t", type_], "ada");
        assert_eq!(digest["type"], type_, "{digest}");
        let id = digest["id"].as_str().expect("wisp id");
        assert_eq!(show_wisp(&f, &cwd, id, "ada")["type"], type_);
    }

    // `molecule` is not a type on this path either: exit 2.
    let run = run_as(
        &f,
        &cwd,
        &["--json", "wisp", "create", "Nope", "-t", "molecule"],
        "ada",
    );
    run.failed(2);
    let value = run.json();
    assert_eq!(value["error"]["code"], "usage", "{value}");
}

#[test]
fn dashed_prefix_wisp_ids_mint_and_resolve() {
    let (f, cwd) = store_with_prefix("dashed-wisp", "pi-rex");
    let issue = create_issue(&f, &cwd, "An issue", "ada");
    assert!(issue.starts_with("pi-rex-"), "{issue}");
    let wisp = create_wisp(&f, &cwd, "A wisp", "ada");
    assert!(wisp.starts_with("pi-rex-w-"), "{wisp}");
    let hash = wisp.rsplit('-').next().expect("hash");
    for needle in [
        wisp.clone(),
        format!("rex-w-{hash}"),
        format!("-w-{hash}"),
        format!("w-{hash}"),
    ] {
        let shown = show_wisp(&f, &cwd, &needle, "ada");
        assert_eq!(shown["id"], wisp.as_str(), "{needle}");
    }
    let refused = run_as(&f, &cwd, &["update", &wisp, "--set-metadata", "k=v"], "ada");
    refused.failed(2);
    assert!(refused.error_message().contains("wisps have no metadata"));
}
