//! CLI integration tests for dependencies and readiness (step 4): dep add, dep
//! rm, dep list, ready and blocked, driven through the built `rbd` binary
//! against a temporary store.

use std::path::PathBuf;
use std::process::{Command, Output};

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
        let root = std::env::temp_dir().join(format!("rbd-cli-deps-{tag}-{}", std::process::id()));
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_rbd"));
        command
            .args(args)
            .current_dir(&self.dir)
            .env_remove("RBD_DIR")
            .env_remove("RBD_ACTOR");
        command.output().expect("run rbd")
    }

    fn ok_json(&self, args: &[&str]) -> Value {
        let mut all: Vec<&str> = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.raw(&all);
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

    /// Run a command in text mode and return its stdout.
    fn text(&self, args: &[&str]) -> String {
        let out = self.raw(args);
        assert!(
            out.status.success(),
            "rbd {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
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

    fn close(&self, id: &str) {
        let out = self.raw(&["--actor", "tester", "close", id]);
        assert!(
            out.status.success(),
            "close failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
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

/// The bare hash of an issue id, through the shared id splitter.
fn bare_hash(id: &str) -> &str {
    rbd_core::hash_part(id)
}

/// The ids of an array of digests in a JSON envelope's `data`.
fn ids_of(value: &Value) -> Vec<&str> {
    value["data"]
        .as_array()
        .expect("array of digests")
        .iter()
        .map(|entry| entry["id"].as_str().expect("digest id"))
        .collect()
}

/// Seed a Wisp directly in the store, since `wisp create` arrives later.
fn seed_wisp(data: &std::path::Path, id: &str, title: &str) {
    rbd_core::with_store_write(data, |conn| {
        let mut params = std::collections::BTreeMap::new();
        params.insert("name".to_string(), relate::Value::String(id.into()));
        params.insert("title".to_string(), relate::Value::String(title.into()));
        conn.query_with_params(
            "CREATE (:Wisp {name: $name, status: 'open', title: $title})",
            params,
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("seed a wisp");
}

/// Seed a second `PARENT_OF` edge directly in the store, as a merge can leave.
fn seed_parent_edge(data: &std::path::Path, parent: &str, child: &str) {
    rbd_core::with_store_write(data, |conn| {
        let mut params = std::collections::BTreeMap::new();
        params.insert("p".to_string(), relate::Value::String(parent.into()));
        params.insert("c".to_string(), relate::Value::String(child.into()));
        conn.query_with_params(
            "MATCH (p:Issue {name: $p}), (c:Issue {name: $c}) \
             CREATE (p)-[:PARENT_OF {created_at: '2026-12-22T17:52:01.123Z', created_by: 'merge'}]->(c)",
            params,
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("seed a parent edge");
}

#[test]
fn dep_add_prints_added_then_exists_and_returns_the_record() {
    let project = Project::new("dep-add");
    let a = project.create("Alpha");
    let b = project.create("Beta");

    let added = project.ok_json(&["--actor", "tester", "dep", "add", &a, "blocks", &b]);
    assert_eq!(added["ok"], true);
    assert_eq!(
        added["data"],
        serde_json::json!({"from": a, "type": "blocks", "to": b, "changed": true})
    );
    let again = project.ok_json(&["--actor", "tester", "dep", "add", &a, "blocks", &b]);
    assert_eq!(
        again["data"],
        serde_json::json!({"from": a, "type": "blocks", "to": b, "changed": false})
    );

    // The text forms: `added` for a new edge, `exists` for the no-op.
    project.ok_json(&["--actor", "tester", "dep", "rm", &a, "blocks", &b]);
    assert_eq!(
        project.text(&["--actor", "tester", "dep", "add", &a, "blocks", &b]),
        format!("added {a} blocks {b}\n")
    );
    assert_eq!(
        project.text(&["--actor", "tester", "dep", "add", &a, "blocks", &b]),
        format!("exists {a} blocks {b}\n")
    );

    // A bare hash is accepted for an endpoint; the record carries the full id.
    let record = project.ok_json(&[
        "--actor",
        "tester",
        "dep",
        "add",
        &a,
        "related",
        bare_hash(&b),
    ]);
    assert_eq!(
        record["data"],
        serde_json::json!({"from": a, "type": "related", "to": b, "changed": true})
    );
}

#[test]
fn dep_rm_prints_removed_and_a_missing_edge_is_exit_3() {
    let project = Project::new("dep-rm");
    let a = project.create("Alpha");
    let b = project.create("Beta");
    project.ok_json(&["--actor", "tester", "dep", "add", &a, "blocks", &b]);

    let removed = project.ok_json(&["--actor", "tester", "dep", "rm", &a, "blocks", &b]);
    assert_eq!(
        removed["data"],
        serde_json::json!({"from": a, "type": "blocks", "to": b, "changed": true})
    );
    project.ok_json(&["--actor", "tester", "dep", "add", &a, "blocks", &b]);
    assert_eq!(
        project.text(&["--actor", "tester", "dep", "rm", &a, "blocks", &b]),
        format!("removed {a} blocks {b}\n")
    );

    let (code, value) = project.fail_json(&["--actor", "tester", "dep", "rm", &a, "blocks", &b]);
    assert_eq!(code, 3, "{value}");
    assert_eq!(value["error"]["code"], "not_found");
}

/// A merge can leave a dotted child with a second, wrong parent. `dep rm`
/// removes that edge and still refuses the edge the id depends on.
#[test]
fn dep_rm_removes_a_wrong_parent_of_a_dotted_child() {
    let project = Project::new("dep-rm-dotted");
    let parent = project.create("Parent");
    let child = project.ok_json(&["--actor", "tester", "create", "Child", "--parent", &parent])
        ["data"]["id"]
        .as_str()
        .expect("child id")
        .to_string();
    let other = project.create("Other");
    seed_parent_edge(&project.data_dir(), &other, &child);

    assert_eq!(
        project.text(&[
            "--actor",
            "tester",
            "dep",
            "rm",
            &other,
            "parent_of",
            &child
        ]),
        format!("removed {other} parent_of {child}\n")
    );
    let (code, value) = project.fail_json(&[
        "--actor",
        "tester",
        "dep",
        "rm",
        &parent,
        "parent_of",
        &child,
    ]);
    assert_eq!(code, 6, "{value}");
    assert_eq!(
        value["error"]["message"].as_str().expect("message"),
        format!("issue {child} has a dotted id; its parent edge cannot be removed")
    );
}

#[test]
fn unknown_dep_type_is_exit_2() {
    let project = Project::new("dep-type");
    let a = project.create("Alpha");
    let b = project.create("Beta");

    let (code, value) = project.fail_json(&["--actor", "tester", "dep", "add", &a, "gate", &b]);
    assert_eq!(code, 2, "{value}");
    assert_eq!(value["error"]["code"], "usage");
}

#[test]
fn dep_list_prints_edge_lines_and_json_edges() {
    let project = Project::new("dep-list");
    let a = project.create("Alpha");
    let b = project.create("Beta");
    project.ok_json(&["--actor", "tester", "dep", "add", &a, "blocks", &b]);

    assert_eq!(
        project.text(&["dep", "list", &a]),
        format!("BLOCKS out: {b}\n")
    );
    assert_eq!(
        project.text(&["dep", "list", &b]),
        format!("BLOCKS in: {a}\n")
    );

    let value = project.ok_json(&["dep", "list", &a]);
    let edges = value["data"].as_object().expect("edges object");
    assert_eq!(edges.len(), 7);
    assert_eq!(edges["BLOCKS"]["out"][0]["id"], b.as_str());
    assert_eq!(edges["BLOCKS"]["in"], serde_json::json!([]));
    assert_eq!(edges["GATES"]["out"], serde_json::json!([]));
    assert_eq!(edges["GATES"]["in"], serde_json::json!([]));
    // `dep list` returns the same `edges` object that `show` carries.
    let shown = project.ok_json(&["show", &a]);
    assert_eq!(value["data"], shown["data"]["edges"]);

    // An issue with no edges prints nothing at all.
    let alone = project.create("Alone");
    assert_eq!(project.text(&["dep", "list", &alone]), "");

    // An edge type with both directions prints both sides on one line.
    let parent = project.create("Parent");
    let child = project.create("Child");
    let grandchild = project.create("Grandchild");
    project.ok_json(&[
        "--actor",
        "tester",
        "dep",
        "add",
        &parent,
        "parent_of",
        &child,
    ]);
    project.ok_json(&[
        "--actor",
        "tester",
        "dep",
        "add",
        &child,
        "parent_of",
        &grandchild,
    ]);
    assert_eq!(
        project.text(&["dep", "list", &child]),
        format!("PARENT_OF out: {grandchild} in: {parent}\n")
    );
}

#[test]
fn dep_list_on_a_wisp_id_is_exit_6() {
    let project = Project::new("dep-wisp");
    seed_wisp(&project.data_dir(), "rbd-wisp", "Wisp title");

    let (code, value) = project.fail_json(&["dep", "list", "rbd-wisp"]);
    assert_eq!(code, 6, "{value}");
    assert_eq!(value["error"]["code"], "validation");
    let message = value["error"]["message"].as_str().expect("message");
    assert!(message.contains("is a wisp"), "{message}");
}

#[test]
fn ready_and_blocked_text_and_json() {
    let project = Project::new("ready-blocked");
    let a = project.create("Alpha");
    let b = project.create("Beta");
    project.ok_json(&["--actor", "tester", "dep", "add", &a, "blocks", &b]);

    let ready_text = project.text(&["ready"]);
    assert_eq!(ready_text, format!("{a} open p2 task Alpha\n"));
    assert!(!ready_text.contains(&b), "{ready_text}");

    let ready_json = project.ok_json(&["ready"]);
    let ready_ids = ids_of(&ready_json);
    assert!(ready_ids.contains(&a.as_str()), "{ready_json}");
    assert!(!ready_ids.contains(&b.as_str()), "{ready_json}");

    // Piped text spells the derived state: B is open but blocked by A.
    let blocked_text = project.text(&["blocked"]);
    assert_eq!(
        blocked_text,
        format!("{b} blocked p2 task Beta (blocker: {a})\n")
    );

    let blocked_json = project.ok_json(&["blocked"]);
    let blocked = blocked_json["data"].as_array().expect("array");
    assert_eq!(blocked.len(), 1, "{blocked_json}");
    assert_eq!(blocked[0]["id"], b.as_str());
    assert_eq!(
        blocked[0]["reasons"],
        serde_json::json!([{"kind": "blocker", "id": a}])
    );
}

#[test]
fn ready_after_close_shows_the_dependent() {
    let project = Project::new("ready-close");
    let a = project.create("Alpha");
    let b = project.create("Beta");
    project.ok_json(&["--actor", "tester", "dep", "add", &a, "blocks", &b]);

    project.close(&a);
    let ready = project.ok_json(&["ready"]);
    let ids = ids_of(&ready);
    assert!(ids.contains(&b.as_str()), "{ready}");
    assert!(!ids.contains(&a.as_str()), "{ready}");

    let out = project.raw(&["--actor", "tester", "reopen", &a]);
    assert!(
        out.status.success(),
        "reopen failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let blocked = project.ok_json(&["blocked"]);
    let ids = ids_of(&blocked);
    assert!(ids.contains(&b.as_str()), "{blocked}");
    let ready = project.ok_json(&["ready"]);
    let ids = ids_of(&ready);
    assert!(!ids.contains(&b.as_str()), "{ready}");
}

#[test]
fn ready_limit_applies_after_ordering() {
    let project = Project::new("ready-limit");
    let low = project.create("Low");
    let high = project.create("High");
    let mid = project.create("Mid");
    project.ok_json(&["update", &low, "--priority", "3"]);
    project.ok_json(&["update", &high, "--priority", "0"]);
    project.ok_json(&["update", &mid, "--priority", "1"]);

    let limited = project.ok_json(&["ready", "--limit", "2"]);
    assert_eq!(ids_of(&limited), vec![high.as_str(), mid.as_str()]);
}

#[test]
fn dependency_errors_use_the_documented_exit_codes() {
    let project = Project::new("dep-errors");
    let a = project.create("Alpha");
    let b = project.create("Beta");

    // An unknown endpoint is exit 3.
    let (code, value) =
        project.fail_json(&["--actor", "tester", "dep", "add", &a, "blocks", "rbd-zzzz"]);
    assert_eq!(code, 3, "{value}");
    assert_eq!(value["error"]["code"], "not_found");

    // A cycle is exit 6.
    project.ok_json(&["--actor", "tester", "dep", "add", &a, "blocks", &b]);
    let (code, value) = project.fail_json(&["--actor", "tester", "dep", "add", &b, "blocks", &a]);
    assert_eq!(code, 6, "{value}");
    assert_eq!(value["error"]["code"], "validation");

    // A Wisp endpoint is exit 6, in either position.
    seed_wisp(&project.data_dir(), "rbd-wisp", "Wisp title");
    let (code, value) =
        project.fail_json(&["--actor", "tester", "dep", "add", "rbd-wisp", "blocks", &a]);
    assert_eq!(code, 6, "{value}");
    let message = value["error"]["message"].as_str().expect("message");
    assert!(message.contains("is a wisp"), "{message}");
    let (code, value) =
        project.fail_json(&["--actor", "tester", "dep", "add", &a, "blocks", "rbd-wisp"]);
    assert_eq!(code, 6, "{value}");
}

#[test]
fn a_bare_argument_never_matches_a_dashed_prefix_wisp() {
    let project = Project::new_with_prefix("dep-dashed-rex", "pi-rex");
    let first = project.create("First dashed issue");
    let second = project.create("Second dashed issue");
    assert!(first.starts_with("pi-rex-"), "{first}");
    seed_wisp(&project.data_dir(), "pi-rex-w-8qpl", "Wisp title");

    // "rex" is inside the wisp id's prefix part, not its hash: not found.
    let (code, value) = project.fail_json(&["dep", "add", "rex", "blocks", &first]);
    assert_eq!(code, 3, "{value}");
    assert_eq!(value["error"]["code"], "not_found");
    let (code, value) = project.fail_json(&["dep", "list", "rex"]);
    assert_eq!(code, 3, "{value}");
    assert_eq!(value["error"]["code"], "not_found");

    // A bare hash of an issue still resolves as before.
    let second_hash = second.rsplit('-').next().expect("hash");
    let added = project.ok_json(&[
        "--actor",
        "tester",
        "dep",
        "add",
        second_hash,
        "blocks",
        &first,
    ]);
    assert_eq!(added["ok"], true, "{added}");
    assert_eq!(
        added["data"],
        serde_json::json!({"from": second, "type": "blocks", "to": first, "changed": true})
    );
}

#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-ready`"]
fn perf_ready_under_500ms_at_2000_issues() {
    let project = Project::new("perf-ready");
    let data = project.data_dir();
    let now = "2026-12-22T17:52:01.123Z";
    // Build 2,000 issues and 2,500 edges in one transaction.
    rbd_core::with_store_write(&data, |conn| seed_scale_graph(conn, now))
        .expect("seed 2,000 issues and 2,500 edges");

    // Warm run (untimed): the first `ready` warms the store and the page cache.
    project.ok_json(&["ready"]);
    let started = std::time::Instant::now();
    let value = project.ok_json(&["ready"]);
    let elapsed = started.elapsed();
    eprintln!("ready at 2,000 issues took {elapsed:?}");
    let rows = value["data"].as_array().expect("rows");
    // The fixture leaves 500 ready: rbd-03e8..rbd-07cf are blocked by BLOCKS
    // (1,000), rbd-0000..rbd-01f3 wait on another issue (500), and the children
    // that inherit a blocked parent are already among those 1,500. The other
    // 500 are ready.
    assert_eq!(
        rows.len(),
        500,
        "expected 500 ready rows (rbd-01f4..rbd-03e7)"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "ready took {elapsed:?}, over the 500 ms budget"
    );
}
