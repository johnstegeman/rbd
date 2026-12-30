//! CLI integration tests for the issue commands (step 3): create, show, list,
//! update, close and reopen, driven through the built `rbd` binary against a
//! temporary store.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

mod common;

use common::seed_scale_graph;

struct Project {
    root: PathBuf,
    dir: PathBuf,
}

impl Project {
    fn new(tag: &str) -> Project {
        Project::new_with_prefix(tag, "rbd")
    }

    fn new_with_prefix(tag: &str, prefix: &str) -> Project {
        let root =
            std::env::temp_dir().join(format!("rbd-cli-issues-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("project");
        std::fs::create_dir_all(&dir).expect("create the project dir");
        let project = Project { root, dir };
        let out = project.raw(&["init", "--local", "--prefix", prefix]);
        assert!(
            out.status.success(),
            "init failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        project
    }

    fn raw(&self, args: &[&str]) -> Output {
        self.raw_env(args, &[])
    }

    fn raw_env(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rbd"));
        command
            .args(args)
            .current_dir(&self.dir)
            .env_remove("RBD_DIR")
            .env_remove("RBD_ACTOR");
        for (key, value) in env {
            command.env(key, value);
        }
        command.output().expect("run rbd")
    }

    fn raw_with_stdin(&self, args: &[&str], input: &str) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rbd"));
        command
            .args(args)
            .current_dir(&self.dir)
            .env_remove("RBD_DIR")
            .env_remove("RBD_ACTOR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("run rbd");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("write stdin");
        child.wait_with_output().expect("wait rbd")
    }

    fn ok_json_env(&self, args: &[&str], env: &[(&str, &str)]) -> Value {
        let mut all: Vec<&str> = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.raw_env(&all, env);
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            out.status.success(),
            "rbd {args:?} failed ({:?}): stdout={stdout} stderr={stderr}",
            out.status.code()
        );
        serde_json::from_str(&stdout)
            .unwrap_or_else(|err| panic!("invalid JSON from rbd {args:?}: {err}: {stdout}"))
    }

    fn ok_json(&self, args: &[&str]) -> Value {
        self.ok_json_env(args, &[])
    }

    fn fail_json(&self, args: &[&str]) -> (i32, Value) {
        let mut all: Vec<&str> = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.raw(&all);
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let code = out.status.code().expect("exit code");
        let value: Value = serde_json::from_str(&stdout)
            .unwrap_or_else(|err| panic!("invalid JSON from rbd {args:?}: {err}: {stdout}"));
        assert_eq!(value["ok"], false, "{value}");
        (code, value)
    }

    /// Create an issue in text mode and return the id it printed.
    fn create(&self, title: &str) -> String {
        let out = self.raw(&["--actor", "tester", "create", title]);
        assert!(
            out.status.success(),
            "create failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.join(".rbd").join("data")
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn create_prints_the_id_and_writes_a_note() {
    let project = Project::new("create");
    let out = project.raw(&[
        "--actor",
        "tester",
        "create",
        "A first issue",
        "-t",
        "bug",
        "-p",
        "1",
        "-d",
        "Body text",
        "--design",
        "Design text",
        "--acceptance",
        "Acceptance text",
        "--notes",
        "Notes text",
        "--label",
        "alpha",
        "--label",
        "beta",
        "--external-ref",
        "gh-1",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert!(id.starts_with("rbd-"), "{id}");
    let hash = id.trim_start_matches("rbd-");
    assert_eq!(
        hash.len(),
        4,
        "an empty store uses 4-character hashes: {id}"
    );
    assert!(hash
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
    assert_eq!(
        out.stdout.iter().filter(|&&b| b == b'\n').count(),
        1,
        "one id line"
    );

    let note = std::fs::read_to_string(project.data_dir().join("Issue").join(format!("{id}.md")))
        .expect("the issue note exists");
    for expected in [
        "type: Issue\ntype_property: bug\n",
        &format!("name: {id}\n"),
        "title: A first issue\n",
        "status: open\n",
        "priority: 1\n",
        "created_by: tester\n",
        "external_ref: gh-1\n",
        "labels_property:\n  - alpha\n  - beta\n",
        "## design\n\nDesign text\n",
        "## acceptance\n\nAcceptance text\n",
        "## notes\n\nNotes text\n",
    ] {
        assert!(note.contains(expected), "missing {expected:?} in:\n{note}");
    }
    assert!(note.contains("Body text"), "{note}");
    assert!(
        note.contains("  - alpha") || note.contains("alpha"),
        "{note}"
    );
}

#[test]
fn create_json_returns_the_digest() {
    let project = Project::new("create-json");
    let value = project.ok_json(&["--actor", "tester", "create", "JSON issue"]);
    assert_eq!(value["ok"], true);
    let digest = &value["data"];
    let id = digest["id"].as_str().expect("id string");
    assert!(id.starts_with("rbd-"), "{id}");
    assert_eq!(digest["title"], "JSON issue");
    assert_eq!(digest["status"], "open");
    assert_eq!(digest["priority"], 2);
    assert_eq!(digest["type"], "task");
    assert_eq!(digest["assignee"], Value::Null);
    assert!(digest.as_object().unwrap().contains_key("parent"));
    assert_eq!(digest["parent"], Value::Null);
    assert_eq!(digest["blocked_by"], serde_json::json!([]));
    assert!(project
        .data_dir()
        .join("Issue")
        .join(format!("{id}.md"))
        .is_file());
}

#[test]
fn show_returns_the_full_issue_with_every_edge_type() {
    let project = Project::new("show");
    let id = project.create("An issue to show");
    let value = project.ok_json(&["show", &id]);
    let issue = &value["data"];
    assert_eq!(issue["id"], id.as_str());
    assert_eq!(issue["title"], "An issue to show");
    assert_eq!(issue["status"], "open");
    assert_eq!(issue["priority"], 2);
    assert_eq!(issue["type"], "task");
    assert_eq!(issue["created_by"], "tester");
    assert_eq!(issue["comment_count"], 0);
    assert_eq!(issue["blocked_by"], serde_json::json!([]));
    assert_eq!(issue["parent"], Value::Null);
    for property in [
        "assignee",
        "labels",
        "created_at",
        "updated_at",
        "closed_at",
        "close_reason",
        "description",
        "design",
        "acceptance",
        "notes",
        "external_ref",
        "claimed_by",
        "claimed_at",
    ] {
        assert!(
            issue.as_object().unwrap().contains_key(property),
            "show must carry {property}: {issue}"
        );
    }
    let edges = issue["edges"].as_object().expect("edges object");
    for edge_type in [
        "BLOCKS",
        "WAITS_FOR",
        "PARENT_OF",
        "RELATED",
        "DISCOVERED_FROM",
        "GATES",
        "ON",
    ] {
        let sides = edges
            .get(edge_type)
            .unwrap_or_else(|| panic!("missing edge type {edge_type}"));
        assert_eq!(sides["out"], serde_json::json!([]), "{edge_type}");
        assert_eq!(sides["in"], serde_json::json!([]), "{edge_type}");
    }
    assert_eq!(edges.len(), 7);

    // Timestamps are RFC 3339 UTC with millisecond precision, fixed width.
    for key in ["created_at", "updated_at"] {
        let stamp = issue[key].as_str().expect("timestamp");
        assert_eq!(stamp.len(), 24, "{stamp}");
        assert!(stamp.ends_with('Z'), "{stamp}");
    }
}

#[test]
fn not_found_is_exit_3_and_bad_id_is_exit_6() {
    let project = Project::new("errors");
    let (code, value) = project.fail_json(&["show", "rbd-zzzz"]);
    assert_eq!(code, 3, "{value}");
    assert_eq!(value["error"]["code"], "not_found");
    assert_eq!(value["error"]["retryable"], false);

    // Uppercase is lowered before matching, so a well-formed but unknown id is
    // not found (exit 3), not a validation error.
    let (code, value) = project.fail_json(&["show", "RBD-1234"]);
    assert_eq!(code, 3, "{value}");

    for bad in ["rbd/1234", ".rbd", "rbd 1234"] {
        let (code, value) = project.fail_json(&["show", bad]);
        assert_eq!(code, 6, "{bad}: {value}");
        assert_eq!(value["error"]["code"], "validation", "{bad}: {value}");
    }

    let (code, value) = project.fail_json(&[
        "--actor", "tester", "create", "Child", "--parent", "RBD/BAD",
    ]);
    assert_eq!(code, 6, "{value}");
    assert_eq!(value["error"]["code"], "validation");

    let (code, value) = project.fail_json(&[
        "--actor", "tester", "create", "Child", "--parent", "rbd-zzzz",
    ]);
    assert_eq!(code, 3, "{value}");
    assert_eq!(value["error"]["code"], "not_found");

    let (code, value) =
        project.fail_json(&["--actor", "tester", "create", "Bad type", "-t", "nonsense"]);
    assert_eq!(code, 2, "{value}");
    assert_eq!(value["error"]["code"], "usage");

    let (code, value) =
        project.fail_json(&["--actor", "tester", "create", "Bad priority", "-p", "9"]);
    assert_eq!(code, 2, "{value}");
    assert_eq!(value["error"]["code"], "usage");
}

/// Seed issues with controlled ids, for exercising id resolution.
fn seed_issues(data: &std::path::Path, ids: &[&str]) {
    rbd_core::with_store_write(data, |conn| {
        for id in ids {
            let mut params = std::collections::BTreeMap::new();
            params.insert("name".to_string(), relate::Value::String((*id).into()));
            params.insert(
                "title".to_string(),
                relate::Value::String(format!("Issue {id}").into()),
            );
            params.insert(
                "at".to_string(),
                relate::Value::String("2026-12-22T17:52:01.123Z".into()),
            );
            conn.query_with_params(
                "CREATE (:Issue {name: $name, title: $title, status: 'open', priority: 2, \
                 type: 'task', created_at: $at, updated_at: $at, created_by: 'seed'})",
                params,
            )
            .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        }
        Ok(())
    })
    .expect("seed issues");
}

#[test]
fn id_resolution_follows_the_read_and_write_rules() {
    let project = Project::new("resolve");
    seed_issues(
        &project.data_dir(),
        &["rbd-aa11", "rbd-bb22", "rbd-cc11", "rbd-cc22"],
    );

    // Reads: full id, bare hash without the prefix, a unique abbreviation, any case.
    for input in ["rbd-aa11", "aa11", "a", "AA11", "RBD-AA11"] {
        let value = project.ok_json(&["show", input]);
        assert_eq!(value["data"]["id"], "rbd-aa11", "{input}");
    }
    // A full-id-shaped argument never abbreviates.
    let (code, value) = project.fail_json(&["show", "rbd-aa"]);
    assert_eq!(code, 3, "{value}");
    // No match is exit 3.
    let (code, value) = project.fail_json(&["show", "zzzz"]);
    assert_eq!(code, 3, "{value}");
    // An ambiguous abbreviation is exit 6 naming the candidate ids.
    let (code, value) = project.fail_json(&["show", "cc"]);
    assert_eq!(code, 6, "{value}");
    assert_eq!(value["error"]["code"], "validation");
    let message = value["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("rbd-cc11") && message.contains("rbd-cc22"),
        "{message}"
    );

    // Writes: full id or an exact bare hash, in any case, but never an abbreviation.
    let value = project.ok_json(&["update", "RBD-AA11", "--priority", "1"]);
    assert_eq!(value["data"]["priority"], 1);
    let value = project.ok_json(&["update", "bb22", "--priority", "1"]);
    assert_eq!(value["data"]["id"], "rbd-bb22");
    let (code, value) = project.fail_json(&["update", "a", "--priority", "1"]);
    assert_eq!(code, 3, "{value}");
    let message = value["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("full id") && message.contains("rbd-aa11"),
        "{message}"
    );
    let (code, value) = project.fail_json(&["update", "cc", "--priority", "1"]);
    assert_eq!(code, 3, "{value}");
    assert!(value["error"]["message"]
        .as_str()
        .unwrap()
        .contains("full id"));

    // close and reopen follow the same write rule.
    let (code, value) = project.fail_json(&["close", "a"]);
    assert_eq!(code, 3, "{value}");
    assert!(value["error"]["message"]
        .as_str()
        .unwrap()
        .contains("full id"));
    let value = project.ok_json(&["close", "aa11"]);
    assert_eq!(value["data"]["closed"][0]["status"], "closed");
    let (code, value) = project.fail_json(&["reopen", "a"]);
    assert_eq!(code, 3, "{value}");
    assert!(value["error"]["message"]
        .as_str()
        .unwrap()
        .contains("full id"));
    let value = project.ok_json(&["reopen", "rbd-aa11"]);
    assert_eq!(value["data"]["reopened"][0]["status"], "open");

    // create --parent follows the write rule too.
    let value = project.ok_json(&[
        "--actor", "tester", "create", "Child", "--parent", "rbd-bb22",
    ]);
    assert_eq!(value["data"]["parent"], "rbd-bb22");
    let (code, value) =
        project.fail_json(&["--actor", "tester", "create", "Child", "--parent", "b"]);
    assert_eq!(code, 3, "{value}");
    assert!(value["error"]["message"]
        .as_str()
        .unwrap()
        .contains("full id"));
}

#[test]
fn list_orders_deterministically_and_filters_and_excludes_closed_by_default() {
    let project = Project::new("list");
    let low = project.create("Low priority");
    project.ok_json(&["update", &low, "--priority", "4"]);
    let high = project.create("High priority");
    project.ok_json(&[
        "update",
        &high,
        "--priority",
        "0",
        "--type",
        "bug",
        "--assignee",
        "ada",
    ]);
    let closed = project.create("Closed one");
    project.ok_json(&["update", &closed, "--add-label", "keep", "--priority", "1"]);
    project.ok_json(&["close", &closed, "--reason", "done"]);
    let deferred = project.create("Deferred one");
    project.ok_json(&[
        "update",
        &deferred,
        "--status",
        "deferred",
        "--priority",
        "1",
    ]);

    let list = project.ok_json(&["list"]);
    let ids: Vec<&str> = list["data"]
        .as_array()
        .expect("array of digests")
        .iter()
        .map(|digest| digest["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, vec![high.as_str(), deferred.as_str(), low.as_str()]);
    // The digest shape is forward compatible.
    let first = &list["data"][0];
    assert!(first.as_object().unwrap().contains_key("parent"));
    assert_eq!(first["assignee"], "ada");
    assert_eq!(first["type"], "bug");
    assert_eq!(first["blocked_by"], serde_json::json!([]));

    // Deterministic: the same list twice is byte-identical.
    let again = project.ok_json(&["list"]);
    assert_eq!(list, again);

    let all = project.ok_json(&["list", "--all"]);
    assert_eq!(all["data"].as_array().unwrap().len(), 4);
    let closed_only = project.ok_json(&["list", "--status", "closed"]);
    assert_eq!(closed_only["data"].as_array().unwrap().len(), 1);
    assert_eq!(closed_only["data"][0]["id"], closed.as_str());
    let bugs = project.ok_json(&["list", "--type", "bug"]);
    assert_eq!(bugs["data"].as_array().unwrap().len(), 1);
    let assigned = project.ok_json(&["list", "--assignee", "ada"]);
    assert_eq!(assigned["data"].as_array().unwrap().len(), 1);
    let labelled = project.ok_json(&["list", "--all", "--label", "keep"]);
    assert_eq!(labelled["data"].as_array().unwrap().len(), 1);
    assert_eq!(labelled["data"][0]["id"], closed.as_str());
    let priority = project.ok_json(&["list", "--priority", "1"]);
    assert_eq!(priority["data"].as_array().unwrap().len(), 1);
    assert_eq!(priority["data"][0]["id"], deferred.as_str());
    let limited = project.ok_json(&["list", "--limit", "1"]);
    assert_eq!(limited["data"].as_array().unwrap().len(), 1);
    assert_eq!(limited["data"][0]["id"], high.as_str());

    let (code, value) = project.fail_json(&["list", "--status", "nonsense"]);
    assert_eq!(code, 2, "{value}");
}

#[test]
fn update_changes_fields_labels_and_assignee() {
    let project = Project::new("update");
    let id = project.create("Original");
    let updated = project.ok_json(&[
        "update",
        &id,
        "--title",
        "Changed",
        "--description",
        "New body",
        "--design",
        "Design",
        "--acceptance",
        "Accept",
        "--notes",
        "Notes",
        "--priority",
        "3",
        "--type",
        "feature",
        "--assignee",
        "ada",
        "--external-ref",
        "GH-9",
        "--add-label",
        "one",
        "--add-label",
        "two",
    ]);
    assert_eq!(updated["data"]["title"], "Changed");
    assert_eq!(updated["data"]["priority"], 3);
    assert_eq!(updated["data"]["type"], "feature");
    assert_eq!(updated["data"]["assignee"], "ada");

    let shown = project.ok_json(&["show", &id]);
    let issue = &shown["data"];
    assert_eq!(issue["title"], "Changed");
    assert_eq!(issue["description"], "New body");
    assert_eq!(issue["design"], "Design");
    assert_eq!(issue["acceptance"], "Accept");
    assert_eq!(issue["notes"], "Notes");
    assert_eq!(issue["external_ref"], "GH-9");
    assert_eq!(issue["labels"], serde_json::json!(["one", "two"]));
    assert_eq!(issue["assignee"], "ada");
    assert_ne!(issue["updated_at"], issue["created_at"]);

    // Add and remove labels, clear the assignee with an empty value.
    project.ok_json(&[
        "update",
        &id,
        "--remove-label",
        "one",
        "--add-label",
        "three",
    ]);
    project.ok_json(&["update", &id, "--assignee", ""]);
    let shown = project.ok_json(&["show", &id]);
    assert_eq!(shown["data"]["labels"], serde_json::json!(["three", "two"]));
    assert_eq!(shown["data"]["assignee"], Value::Null);

    let (code, value) = project.fail_json(&["update", &id]);
    assert_eq!(code, 2, "{value}");
    let (code, value) = project.fail_json(&["update", "rbd-zzzz", "--title", "x"]);
    assert_eq!(code, 3, "{value}");
}

#[test]
fn status_transitions_follow_the_rules() {
    let project = Project::new("transitions");
    let id = project.create("Transitioning");

    // update may set open, in_progress and deferred, never closed.
    for status in ["in_progress", "deferred", "open"] {
        let value = project.ok_json(&["update", &id, "--status", status]);
        assert_eq!(value["data"]["status"], status);
    }
    let (code, value) = project.fail_json(&["update", &id, "--status", "closed"]);
    assert_eq!(code, 2, "{value}");
    assert_eq!(value["error"]["code"], "usage");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("rbd close"),
        "{value}"
    );
    let (code, value) = project.fail_json(&["update", &id, "--status", "blocked"]);
    assert_eq!(code, 2, "{value}");

    // Closing sets status, closed_at, close_reason and updated_at.
    let closed = project.ok_json(&["close", &id, "--reason", "finished"]);
    assert_eq!(closed["data"]["closed"][0]["status"], "closed");
    let after_close = project.ok_json(&["show", &id]);
    assert_eq!(after_close["data"]["status"], "closed");
    assert!(after_close["data"]["closed_at"].is_string());
    assert_eq!(after_close["data"]["close_reason"], "finished");
    let closed_at = after_close["data"]["updated_at"]
        .as_str()
        .expect("updated_at")
        .to_string();

    // Updating a closed issue needs reopen first.
    let (code, value) = project.fail_json(&["update", &id, "--title", "Nope"]);
    assert_eq!(code, 4, "{value}");
    assert_eq!(value["error"]["code"], "conflict");

    // Closing a closed issue is an idempotent no-op: updated_at untouched.
    let again = project.ok_json(&["close", &id, "--reason", "again"]);
    assert_eq!(again["data"]["closed"][0]["status"], "closed");
    let after_again = project.ok_json(&["show", &id]);
    assert_eq!(after_again["data"]["updated_at"], closed_at.as_str());
    assert_eq!(after_again["data"]["close_reason"], "finished");

    // Reopen clears closed_at, close_reason and the claim fields.
    // Seed a claim through the store, since `claim` arrives in a later step.
    let data = project.data_dir();
    rbd_core::with_store_write(&data, |conn| {
        let mut params = std::collections::BTreeMap::new();
        params.insert("id".to_string(), relate::Value::String(id.as_str().into()));
        params.insert("by".to_string(), relate::Value::String("ada".into()));
        conn.query_with_params(
            "MATCH (i:Issue {name: $id}) SET i.claimed_by = $by, \
             i.claimed_at = '2026-12-22T17:52:01.123Z'",
            params,
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("seed a claim");
    // Close leaves the claim fields; reopen clears them.
    let before_reopen = project.ok_json(&["show", &id]);
    assert_eq!(before_reopen["data"]["claimed_by"], "ada");
    let reopened = project.ok_json(&["reopen", &id]);
    assert_eq!(reopened["data"]["reopened"][0]["status"], "open");
    let after_reopen = project.ok_json(&["show", &id]);
    assert_eq!(after_reopen["data"]["status"], "open");
    assert_eq!(after_reopen["data"]["closed_at"], Value::Null);
    assert_eq!(after_reopen["data"]["close_reason"], Value::Null);
    assert_eq!(after_reopen["data"]["claimed_by"], Value::Null);
    assert_eq!(after_reopen["data"]["claimed_at"], Value::Null);

    // Reopening a non-closed issue is a conflict.
    let (code, value) = project.fail_json(&["reopen", &id]);
    assert_eq!(code, 4, "{value}");
    assert_eq!(value["error"]["code"], "conflict");
}

#[test]
fn children_number_up_and_carry_a_parent_edge() {
    let project = Project::new("children");
    let parent = project.create("The parent");
    let first = project.ok_json(&[
        "--actor",
        "tester",
        "create",
        "First child",
        "--parent",
        &parent,
    ]);
    let first_id = first["data"]["id"].as_str().expect("id").to_string();
    assert_eq!(first_id, format!("{parent}.1"));
    assert_eq!(first["data"]["parent"], parent.as_str());
    let second = project.create_child(&parent, "Second child");
    assert_eq!(second, format!("{parent}.2"));
    // A grandchild numbers under its own parent.
    let grandchild = project.ok_json(&[
        "--actor",
        "tester",
        "create",
        "Grandchild",
        "--parent",
        &first_id,
    ]);
    assert_eq!(grandchild["data"]["id"], format!("{parent}.1.1"));

    let shown_parent = project.ok_json(&["show", &parent]);
    let out = &shown_parent["data"]["edges"]["PARENT_OF"]["out"];
    let child_ids: Vec<&str> = out
        .as_array()
        .expect("children")
        .iter()
        .map(|edge| edge["id"].as_str().expect("child id"))
        .collect();
    assert_eq!(child_ids, vec![first_id.as_str(), second.as_str()]);
    assert_eq!(out[0]["created_by"], "tester");

    let shown_child = project.ok_json(&["show", &first_id]);
    assert_eq!(shown_child["data"]["parent"], parent.as_str());
    let incoming = &shown_child["data"]["edges"]["PARENT_OF"]["in"];
    assert_eq!(incoming[0]["id"], parent.as_str());

    // Children appear in list with their parent.
    let listed = project.ok_json(&["list", "--limit", "50"]);
    let child_digest = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|digest| digest["id"] == first_id.as_str())
        .expect("child in list");
    assert_eq!(child_digest["parent"], parent.as_str());
}

impl Project {
    fn create_child(&self, parent: &str, title: &str) -> String {
        let out = self.raw(&["--actor", "tester", "create", title, "--parent", parent]);
        assert!(
            out.status.success(),
            "create child failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }
}

#[test]
fn actor_prefers_flag_then_env_then_git_then_unknown() {
    let project = Project::new("actor");
    let fake_home = project.root.join("fakehome");
    std::fs::create_dir_all(&fake_home).expect("fake home");
    std::fs::write(fake_home.join(".gitconfig"), "[user]\n\tname = Git User\n").expect("gitconfig");
    let home = fake_home.to_string_lossy().to_string();
    let home_env: Vec<(&str, &str)> = vec![("HOME", home.as_str())];

    let by_flag = project.ok_json_env(&["--actor", "Flag Actor", "create", "From flag"], &home_env);
    let id = by_flag["data"]["id"].as_str().expect("id");
    let shown = project.ok_json(&["show", id]);
    assert_eq!(shown["data"]["created_by"], "Flag Actor");

    let by_env = project.ok_json_env(
        &["create", "From env"],
        &[("HOME", home.as_str()), ("RBD_ACTOR", "Env Actor")],
    );
    let id = by_env["data"]["id"].as_str().expect("id");
    let shown = project.ok_json(&["show", id]);
    assert_eq!(shown["data"]["created_by"], "Env Actor");

    // A flag still beats the environment variable.
    let both = project.ok_json_env(
        &["--actor", "Flag Actor", "create", "Both"],
        &[("HOME", home.as_str()), ("RBD_ACTOR", "Env Actor")],
    );
    let id = both["data"]["id"].as_str().expect("id");
    let shown = project.ok_json(&["show", id]);
    assert_eq!(shown["data"]["created_by"], "Flag Actor");

    // No environment: the git user name from the home directory's config.
    let by_git = project.ok_json_env(&["create", "From git"], &home_env);
    let id = by_git["data"]["id"].as_str().expect("id");
    let shown = project.ok_json(&["show", id]);
    assert_eq!(shown["data"]["created_by"], "Git User");

    // No git config and no environment: unknown.
    let empty_home = project.root.join("emptyhome");
    std::fs::create_dir_all(&empty_home).expect("empty home");
    let empty = empty_home.to_string_lossy().to_string();
    let by_none = project.ok_json_env(&["create", "From nowhere"], &[("HOME", empty.as_str())]);
    let id = by_none["data"]["id"].as_str().expect("id");
    let shown = project.ok_json(&["show", id]);
    assert_eq!(shown["data"]["created_by"], "unknown");
}

#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-issues`"]
fn perf_list_under_500ms_at_2000_issues() {
    let project = Project::new("perf");
    let data = project.data_dir();
    let now = "2026-12-22T17:52:01.123Z";
    // Build 2,000 issues in one transaction.
    rbd_core::with_store_write(&data, |conn| seed_scale_graph(conn, now))
        .expect("seed 2,000 issues and 2,500 edges");

    // Cold list through the built binary.
    let started = std::time::Instant::now();
    let out = project.raw(&["--json", "list"]);
    let elapsed = started.elapsed();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    let rows = value["data"].as_array().expect("rows");
    assert_eq!(rows.len(), 2_000);
    assert!(
        rows.iter()
            .any(|row| !row["blocked_by"].as_array().expect("blocked_by").is_empty()),
        "at least one row carries blocked_by"
    );
    eprintln!("list at 2,000 issues took {elapsed:?}");
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "list took {elapsed:?}, over the 500 ms budget"
    );

    // The same cold list with the molecule-step exclusion (ADR 0022): the
    // step-id query runs once per call, so this measures that one extra query.
    // It has no separate budget; it records the cost the README quotes.
    let started = std::time::Instant::now();
    let out = project.raw(&["--json", "list", "--exclude-molecule-steps"]);
    let flagged = started.elapsed();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(value["data"].as_array().expect("rows").len(), 2_000);
    eprintln!("list --exclude-molecule-steps at 2,000 issues took {flagged:?}");
    assert!(
        flagged < std::time::Duration::from_millis(500),
        "list --exclude-molecule-steps took {flagged:?}, over the 500 ms budget"
    );
}

/// Review note on rbd-wcly: `read_digest` rebuilds the parent and blocked-by
/// maps per call, so a close of N ids does N store-wide scans. This measures a
/// 20-id close at the 2,000-issue scale fixture; it has no budget, it records
/// the number AGENTS.md quotes.
#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-issues`"]
fn perf_close_20_ids_at_2000_issues() {
    let project = Project::new("perf-close");
    let data = project.data_dir();
    let now = "2026-12-22T17:52:01.123Z";
    rbd_core::with_store_write(&data, |conn| seed_scale_graph(conn, now))
        .expect("seed 2,000 issues and 2,500 edges");
    // The first twenty issues block others, wait for others and parent others:
    // none of them is blocked or gate-held, so all twenty close.
    let ids: Vec<String> = (0..20).map(|index| format!("rbd-{index:04x}")).collect();

    let started = std::time::Instant::now();
    let mut args: Vec<&str> = vec!["--json", "close"];
    args.extend(ids.iter().map(String::as_str));
    let out = project.raw(&args);
    let elapsed = started.elapsed();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(
        value["data"]["closed"].as_array().map(Vec::len),
        Some(20),
        "{value}"
    );
    assert_eq!(value["data"]["refused"], serde_json::json!([]), "{value}");
    eprintln!("close 20 ids at 2,000 issues took {elapsed:?}");
}

#[test]
fn create_reads_the_title_and_body_flags_from_stdin() {
    let project = Project::new("create-stdin");

    // `-` for the title reads stdin.
    let out = project.raw_with_stdin(
        &["--json", "--actor", "tester", "create", "-"],
        "Title from stdin\n",
    );
    assert!(
        out.status.success(),
        "create failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let created: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    let title_id = created["data"]["id"]
        .as_str()
        .expect("issue id")
        .to_string();
    let shown = project.ok_json(&["show", &title_id]);
    assert_eq!(shown["data"]["title"], "Title from stdin\n");

    // `-` for `--description` reads stdin too.
    let out = project.raw_with_stdin(
        &[
            "--json",
            "--actor",
            "tester",
            "create",
            "Has a stdin body",
            "--description",
            "-",
        ],
        "Body from stdin\n",
    );
    assert!(
        out.status.success(),
        "create failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let created: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    let body_id = created["data"]["id"]
        .as_str()
        .expect("issue id")
        .to_string();
    let shown = project.ok_json(&["show", &body_id]);
    assert_eq!(shown["data"]["description"], "Body from stdin\n");
}

#[test]
fn new_types_are_accepted_end_to_end() {
    let project = Project::new("new-types");

    // `create -t` takes a new type and the digest carries it.
    let created = project.ok_json(&[
        "--actor",
        "tester",
        "create",
        "A decision",
        "-t",
        "decision",
    ]);
    assert_eq!(created["data"]["type"], "decision", "{created}");
    let decision_id = created["data"]["id"].as_str().expect("id").to_string();

    // `update --type` retypes it to `story`.
    let updated = project.ok_json(&[
        "--actor",
        "tester",
        "update",
        &decision_id,
        "--type",
        "story",
    ]);
    assert_eq!(updated["data"]["type"], "story", "{updated}");

    // `list --type` filters on a new type.
    let spike = project.ok_json(&["--actor", "tester", "create", "A spike", "-t", "spike"]);
    let spike_id = spike["data"]["id"].as_str().expect("id").to_string();
    let listed = project.ok_json(&["list", "--type", "spike"]);
    let ids: Vec<&str> = listed["data"]
        .as_array()
        .expect("array of digests")
        .iter()
        .map(|digest| digest["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, vec![spike_id.as_str()], "{listed}");

    // `stats by_type` counts them.
    let stats = project.ok_json(&["stats"]);
    assert_eq!(stats["data"]["by_type"]["story"], 1, "{stats}");
    assert_eq!(stats["data"]["by_type"]["spike"], 1, "{stats}");

    // `export` carries the type as `issue_type`.
    let out = project.raw(&["export"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let line = text
        .lines()
        .find(|line| line.contains(&decision_id))
        .unwrap_or_else(|| panic!("no export line for {decision_id}:\n{text}"));
    let exported: Value = serde_json::from_str(line).expect("one JSON line");
    assert_eq!(exported["issue_type"], "story", "{exported}");

    // `wisp create -t` takes a new type too.
    let wisp = project.ok_json(&[
        "--actor",
        "tester",
        "wisp",
        "create",
        "A wisp decision",
        "-t",
        "decision",
    ]);
    assert_eq!(wisp["data"]["type"], "decision", "{wisp}");

    // `molecule` is a type too (ADR 0018): `create -t`, `update --type`,
    // `list --type` and `wisp create -t` all take it.
    let root = project.ok_json(&[
        "--actor",
        "tester",
        "create",
        "A molecule root",
        "-t",
        "molecule",
    ]);
    assert_eq!(root["data"]["type"], "molecule", "{root}");
    let root_id = root["data"]["id"].as_str().expect("id").to_string();
    let retyped = project.ok_json(&[
        "--actor", "tester", "update", &root_id, "--type", "molecule",
    ]);
    assert_eq!(retyped["data"]["type"], "molecule", "{retyped}");
    let roots = project.ok_json(&["list", "--type", "molecule"]);
    let root_ids: Vec<&str> = roots["data"]
        .as_array()
        .expect("array of digests")
        .iter()
        .map(|digest| digest["id"].as_str().expect("id"))
        .collect();
    assert_eq!(root_ids, vec![root_id.as_str()], "{roots}");
    let wisp_molecule = project.ok_json(&[
        "--actor",
        "tester",
        "wisp",
        "create",
        "A wisp molecule",
        "-t",
        "molecule",
    ]);
    assert_eq!(wisp_molecule["data"]["type"], "molecule", "{wisp_molecule}");

    // A type outside the list is still exit 2 on every path.
    for args in [
        vec!["--actor", "tester", "create", "Nope", "-t", "milestone"],
        vec![
            "--actor",
            "tester",
            "update",
            &root_id,
            "--type",
            "milestone",
        ],
        vec!["list", "--type", "milestone"],
        vec![
            "--actor",
            "tester",
            "wisp",
            "create",
            "Nope",
            "-t",
            "milestone",
        ],
    ] {
        let (code, value) = project.fail_json(&args);
        assert_eq!(code, 2, "rbd {args:?}: {value}");
        assert_eq!(value["error"]["code"], "usage", "rbd {args:?}: {value}");
    }
}

#[test]
fn dashed_prefix_issue_ids_resolve_following_the_read_and_write_rules() {
    let project = Project::new_with_prefix("dashed", "pi-rex");
    let id = project.create("A dashed-prefix issue");
    assert!(id.starts_with("pi-rex-"), "{id}");
    let hash = id.rsplit('-').next().expect("hash").to_string();
    for needle in [hash.clone(), hash[..2].to_string(), id.clone()] {
        let shown = project.ok_json(&["show", &needle]);
        assert_eq!(shown["data"]["id"], Value::String(id.clone()), "{needle}");
    }
    let abbreviated = format!("pi-rex-{}", &hash[..2]);
    let (code, body) = project.fail_json(&["show", &abbreviated]);
    assert_eq!(code, 3, "{body}");
    assert_eq!(body["error"]["code"], "not_found");
    let updated = project.ok_json(&["update", &hash, "--set-metadata", "k=v"]);
    assert_eq!(updated["ok"], true);
    let shown = project.ok_json(&["show", &hash]);
    assert_eq!(shown["data"]["metadata"]["k"], "v");
    let child = project.ok_json(&["--actor", "tester", "create", "Child", "--parent", &id]);
    let child_id = child["data"]["id"].as_str().expect("child id").to_string();
    assert!(child_id.starts_with(&format!("{id}.")), "{child_id}");
    assert_eq!(child["data"]["parent"], Value::String(id));
}

#[test]
fn a_prefix_ending_in_w_bar_does_not_read_as_a_wisp() {
    let project = Project::new_with_prefix("foo-w-bar", "foo-w-bar");
    let id = project.create("An issue whose prefix ends in bar");
    assert!(id.starts_with("foo-w-bar-"), "{id}");
    let updated = project.ok_json(&["update", &id, "--set-metadata", "k=v"]);
    assert_eq!(updated["ok"], true);
    let shown = project.ok_json(&["show", &id]);
    assert_eq!(shown["data"]["metadata"]["k"], "v");
    assert!(project
        .data_dir()
        .join("Issue")
        .join(format!("{id}.md"))
        .is_file());
}

#[test]
fn a_gate_x_prefix_issue_id_never_routes_as_a_gate() {
    let project = Project::new_with_prefix("gate-x", "gate-x");
    let id = project.create("An issue in a gate-x store");
    assert!(id.starts_with("gate-x-"), "{id}");
    let updated = project.ok_json(&["update", &id, "--set-metadata", "k=v"]);
    assert_eq!(updated["ok"], true);
    let shown = project.ok_json(&["show", &id]);
    assert_eq!(shown["data"]["id"], Value::String(id.clone()), "{shown}");
    assert_eq!(shown["data"]["metadata"]["k"], "v", "{shown}");
    assert!(project
        .data_dir()
        .join("Issue")
        .join(format!("{id}.md"))
        .is_file());
}
