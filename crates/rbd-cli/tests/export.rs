//! CLI integration tests for `export` (step 7a, task 13):
//! `docs/design/remaining-commands.md` section 8 — the one-way JSONL exit,
//! driven through the built `rbd` binary against temporary stores.
//!
//! The golden file lives in `tests/golden/export.jsonl` and is compared against
//! the CLI's stdout byte for byte. Regenerate it after a deliberate shape
//! change and review the diff before committing it:
//!
//! ```sh
//! RBD_BLESS_EXPORT=1 cargo test -p rbd-cli --test export
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

mod common;

use common::{compare_golden, run_as, Fixture};
use relate::Value;

/// The fixed clock of every seeded row: `export` prints timestamps as stored,
/// so fixed ones keep the golden file identical on every run.
const AT: &str = "2026-01-01T00:00:00.000Z";
/// A second fixed clock for the gate's pass time and the comment.
const AT2: &str = "2026-01-02T03:04:05.678Z";

/// A fresh store at `T/ws` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

fn text(value: &str) -> Value {
    Value::String(value.into())
}

/// Insert one node of `label` with exactly these properties, straight into the
/// graph: issue, gate, comment, memory and wisp ids all carry a random nonce,
/// so the seeded golden store's ids are fixed by inserting them rather than by
/// the minting core operations.
fn insert_node(
    conn: &mut relate::Connection,
    label: &str,
    props: &[(&str, Value)],
) -> Result<(), rbd_core::Error> {
    let mut params = BTreeMap::new();
    let mut assignments = Vec::new();
    for (index, (key, value)) in props.iter().enumerate() {
        let param = format!("p{index}");
        assignments.push(format!("{key}: ${param}"));
        params.insert(param, value.clone());
    }
    conn.query_with_params(
        &format!("CREATE (:{label} {{{}}})", assignments.join(", ")),
        params,
    )
    .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
    Ok(())
}

/// Insert one plain issue with the bare properties `dep_add` needs.
fn insert_plain_issue(conn: &mut relate::Connection, name: &str) -> Result<(), rbd_core::Error> {
    insert_node(
        conn,
        "Issue",
        &[
            ("name", text(name)),
            ("title", text(name)),
            ("status", text("open")),
            ("priority", Value::Int(2)),
            ("type", text("task")),
            ("created_at", text(AT)),
            ("updated_at", text(AT)),
            ("created_by", text("ada")),
        ],
    )
}

/// Add one property-less edge (`GATES`, `ON`) between two named nodes.
fn link(
    conn: &mut relate::Connection,
    from: &str,
    label: &str,
    to: &str,
) -> Result<(), rbd_core::Error> {
    let mut params = BTreeMap::new();
    params.insert("from".to_string(), text(from));
    params.insert("to".to_string(), text(to));
    conn.query_with_params(
        &format!("MATCH (a {{name: $from}}), (b {{name: $to}}) CREATE (a)-[:{label}]->(b)"),
        params,
    )
    .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
    Ok(())
}

/// Seed the golden store: two issue lines (the primary issue, with two
/// dependencies and one comment, and the issue its dependencies point at), one
/// passed gate, one comment, one memory and one wisp. Everything — ids,
/// timestamps, actors, edge properties — is fixed.
fn seed_golden_store(f: &Fixture) {
    let data = f.path("ws/.rbd/data");
    rbd_core::with_store_write(&data, |conn| {
        insert_node(
            conn,
            "Issue",
            &[
                ("name", text("rbd-aaaa")),
                ("title", text("Ship the JSONL export")),
                ("description", text("Write the one-way exit path.")),
                ("design", text("One read transaction.")),
                ("acceptance", text("The golden file matches.")),
                ("notes", text("There is no import.")),
                ("status", text("open")),
                ("priority", Value::Int(2)),
                ("type", text("task")),
                ("assignee", text("ada")),
                (
                    "labels",
                    Value::List(Arc::new(vec![text("export"), text("v0.1")])),
                ),
                ("external_ref", text("GH-13")),
                ("created_at", text(AT)),
                ("updated_at", text(AT)),
                ("created_by", text("ada")),
            ],
        )?;
        insert_node(
            conn,
            "Issue",
            &[
                ("name", text("rbd-bbbb")),
                ("title", text("Blocker and awaited issue")),
                ("status", text("open")),
                ("priority", Value::Int(1)),
                ("type", text("bug")),
                ("created_at", text(AT)),
                ("updated_at", text(AT)),
                ("created_by", text("grace")),
            ],
        )?;
        // The primary issue is claimed before the dependencies are added: a
        // claim needs a ready issue, and the dependencies block it.
        rbd_core::claim_issue(conn, "rbd-aaaa", "ada", AT)?;
        // Two dependencies on rbd-aaaa: rbd-bbbb blocks it, and it waits for
        // rbd-bbbb.
        rbd_core::dep_add(conn, "rbd-bbbb", "blocks", "rbd-aaaa", "ada", AT)?;
        rbd_core::dep_add(conn, "rbd-aaaa", "waits_for", "rbd-bbbb", "ada", AT)?;
        insert_node(
            conn,
            "Gate",
            &[
                ("name", text("gate-aaaaaaaa")),
                ("type", text("human")),
                ("state", text("passed")),
                ("reason", text("owner review")),
                ("checked_at", text(AT2)),
                ("created_at", text(AT)),
                ("updated_at", text(AT2)),
                ("created_by", text("ada")),
            ],
        )?;
        link(conn, "gate-aaaaaaaa", "GATES", "rbd-aaaa")?;
        insert_node(
            conn,
            "Comment",
            &[
                ("name", text("cmt-bbbbbbbb")),
                ("author", text("grace")),
                ("created_at", text(AT2)),
                // The newline stays JSON-escaped inside the one line.
                ("description", text("Ready to ship.\nNo import.")),
            ],
        )?;
        link(conn, "cmt-bbbbbbbb", "ON", "rbd-aaaa")?;
        rbd_core::remember(conn, "The store lives in .rbd.", Some("alpha-fact"), AT)?;
        insert_node(
            conn,
            "Wisp",
            &[
                ("name", text("rbd-w-cafe")),
                ("title", text("Scratch export run")),
                ("status", text("open")),
                ("priority", Value::Int(2)),
                ("type", text("task")),
                ("created_at", text(AT)),
                ("updated_at", text(AT)),
                ("created_by", text("ada")),
            ],
        )?;
        Ok(())
    })
    .expect("seed the golden store");
}

fn line_kind(line: &str) -> String {
    let value: serde_json::Value =
        serde_json::from_str(line).unwrap_or_else(|err| panic!("line is not JSON ({err}): {line}"));
    value["kind"].as_str().expect("kind").to_string()
}

#[test]
fn export_golden_matches_the_fixed_store() {
    let (f, cwd) = store("export-golden");
    seed_golden_store(&f);

    let run = run_as(
        &f,
        &cwd,
        &["export", "--format", "jsonl", "--include-wisps"],
        "ada",
    );
    run.ok();
    compare_golden("RBD_BLESS_EXPORT", "export", "export.jsonl", &run.stdout);

    // Every kind appears once, in the documented order: issue lines (the
    // primary issue and the issue its dependencies point at), then gate,
    // comment, memory and wisp.
    let kinds: Vec<String> = run.stdout.lines().map(line_kind).collect();
    assert_eq!(
        kinds,
        ["issue", "issue", "gate", "comment", "memory", "wisp"],
        "lines are ordered by kind then id"
    );

    // The primary issue carries the bd field names, its two bd-shaped
    // dependency entries and its comment count.
    let lines: Vec<serde_json::Value> = run
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect();
    let issue = &lines[0];
    assert_eq!(issue["id"], "rbd-aaaa");
    assert_eq!(issue["issue_type"], "task");
    assert_eq!(issue["acceptance_criteria"], "The golden file matches.");
    assert_eq!(issue["notes"], "There is no import.");
    assert_eq!(issue["claimed_by"], "ada");
    assert_eq!(issue["claimed_at"], AT);
    assert_eq!(issue["comment_count"], 1);
    assert_eq!(
        issue["dependencies"]
            .as_array()
            .expect("dependencies")
            .len(),
        2
    );
    assert!(issue.get("type").is_none(), "bd names the field issue_type");
    assert!(
        issue.get("acceptance").is_none(),
        "bd names the field acceptance_criteria"
    );
}

#[test]
fn export_dependency_mapping_covers_all_five_edge_types() {
    let (f, cwd) = store("export-deps");
    let data = f.path("ws/.rbd/data");
    rbd_core::with_store_write(&data, |conn| {
        for id in [
            "rbd-aaaa",
            "rbd-bbbb",
            "rbd-wwww",
            "rbd-xxxx",
            "rbd-pppp",
            "rbd-pppp.1",
            "rbd-rrrr",
            "rbd-ssss",
            "rbd-dddd",
            "rbd-eeee",
        ] {
            insert_plain_issue(conn, id)?;
        }
        // BLOCKS a->b: the dependent is b.
        rbd_core::dep_add(conn, "rbd-bbbb", "blocks", "rbd-aaaa", "ada", AT)?;
        // WAITS_FOR w->x: the dependent is the waiter w.
        rbd_core::dep_add(conn, "rbd-wwww", "waits_for", "rbd-xxxx", "ada", AT)?;
        // PARENT_OF p->c: the dependent is the child c.
        rbd_core::dep_add(conn, "rbd-pppp", "parent_of", "rbd-pppp.1", "ada", AT)?;
        // RELATED and DISCOVERED_FROM keep `issue_id` = from.
        rbd_core::dep_add(conn, "rbd-rrrr", "related", "rbd-ssss", "ada", AT)?;
        rbd_core::dep_add(conn, "rbd-dddd", "discovered_from", "rbd-eeee", "ada", AT)?;
        Ok(())
    })
    .expect("seed the dependency mapping store");

    let run = run_as(&f, &cwd, &["export"], "ada");
    run.ok();
    let mut lines: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    for line in run.stdout.lines() {
        let value: serde_json::Value =
            serde_json::from_str(line).expect("each line is one JSON object");
        assert_eq!(value["kind"], "issue", "{line}");
        lines.insert(value["id"].as_str().expect("id").to_string(), value);
    }

    let dep = |issue_id: &str, depends_on_id: &str, type_: &str| {
        serde_json::json!({
            "issue_id": issue_id,
            "depends_on_id": depends_on_id,
            "type": type_,
            "created_at": AT,
            "created_by": "ada",
        })
    };

    assert_eq!(
        lines["rbd-aaaa"]["dependencies"],
        serde_json::json!([dep("rbd-aaaa", "rbd-bbbb", "blocks")])
    );
    assert_eq!(
        lines["rbd-wwww"]["dependencies"],
        serde_json::json!([dep("rbd-wwww", "rbd-xxxx", "waits-for")])
    );
    assert_eq!(
        lines["rbd-pppp.1"]["dependencies"],
        serde_json::json!([dep("rbd-pppp.1", "rbd-pppp", "parent-child")])
    );
    assert_eq!(
        lines["rbd-rrrr"]["dependencies"],
        serde_json::json!([dep("rbd-rrrr", "rbd-ssss", "related")])
    );
    assert_eq!(
        lines["rbd-dddd"]["dependencies"],
        serde_json::json!([dep("rbd-dddd", "rbd-eeee", "discovered-from")])
    );

    // The other end of each edge owns no dependency entry of its own.
    for id in ["rbd-bbbb", "rbd-xxxx", "rbd-pppp", "rbd-ssss", "rbd-eeee"] {
        assert_eq!(
            lines[id]["dependencies"],
            serde_json::json!([]),
            "{id} owns no dependency entry"
        );
    }
}

#[test]
fn wisps_are_absent_without_include_wisps() {
    let (f, cwd) = store("export-wisps");
    seed_golden_store(&f);

    let without = run_as(&f, &cwd, &["export"], "ada");
    without.ok();
    assert!(
        !without.stdout.contains("rbd-w-cafe"),
        "no wisp id without --include-wisps: {}",
        without.stdout
    );
    assert!(
        !without.stdout.contains("\"kind\":\"wisp\""),
        "no wisp line without --include-wisps: {}",
        without.stdout
    );

    let with = run_as(&f, &cwd, &["export", "--include-wisps"], "ada");
    with.ok();
    let wisp_lines: Vec<&str> = with
        .stdout
        .lines()
        .filter(|line| line.contains("\"kind\":\"wisp\""))
        .collect();
    assert_eq!(wisp_lines.len(), 1, "one wisp line with --include-wisps");
    let wisp: serde_json::Value = serde_json::from_str(wisp_lines[0]).expect("wisp line");
    assert_eq!(wisp["id"], "rbd-w-cafe");
    assert_eq!(wisp["dependencies"], serde_json::json!([]));
    assert_eq!(wisp["comment_count"], 0);

    // Without the flag the output is exactly the wisp-free part of the full one.
    let expected: Vec<&str> = with
        .stdout
        .lines()
        .filter(|line| !line.contains("\"kind\":\"wisp\""))
        .collect();
    assert_eq!(without.stdout.lines().collect::<Vec<_>>(), expected);
}

#[test]
fn export_does_not_use_the_json_envelope_for_its_data() {
    let (f, cwd) = store("export-json");
    seed_golden_store(&f);

    let plain = run_as(&f, &cwd, &["export", "--include-wisps"], "ada");
    plain.ok();
    let json = run_as(&f, &cwd, &["--json", "export", "--include-wisps"], "ada");
    json.ok();
    assert_eq!(
        json.stdout, plain.stdout,
        "`--json` prints the same JSONL data, with no envelope"
    );
    assert!(
        !json.stdout.contains("\"ok\""),
        "export data is not wrapped in the JSON envelope: {}",
        json.stdout
    );
}

#[test]
fn export_output_file_matches_stdout_and_a_bad_path_writes_nothing() {
    let (f, cwd) = store("export-output");
    seed_golden_store(&f);
    let stdout_run = run_as(&f, &cwd, &["export", "--include-wisps"], "ada");
    stdout_run.ok();

    let out_dir = f.path("out");
    std::fs::create_dir_all(&out_dir).expect("create the output dir");
    let path = out_dir.join("export.jsonl");
    let path_arg = path.to_str().expect("the output path is UTF-8").to_string();
    let to_file = run_as(
        &f,
        &cwd,
        &["export", "--include-wisps", "--output", &path_arg],
        "ada",
    );
    to_file.ok();
    assert_eq!(
        to_file.stdout, "",
        "`--output <path>` prints nothing to stdout"
    );
    let bytes = std::fs::read(&path).expect("read the exported file");
    assert_eq!(
        bytes,
        stdout_run.stdout.as_bytes(),
        "`--output <path>` writes the same bytes as stdout"
    );

    // With `--json` and a successful `--output <path>`, stdout is empty and
    // the file holds the same bytes as plain stdout.
    let json_path = out_dir.join("export-json.jsonl");
    let json_path_arg = json_path
        .to_str()
        .expect("the output path is UTF-8")
        .to_string();
    let json_to_file = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "export",
            "--include-wisps",
            "--output",
            &json_path_arg,
        ],
        "ada",
    );
    json_to_file.ok();
    assert_eq!(
        json_to_file.stdout, "",
        "`--json` with `--output <path>` prints nothing to stdout"
    );
    assert_eq!(
        std::fs::read(&json_path).expect("read the exported JSON file"),
        stdout_run.stdout.as_bytes(),
        "`--json` with `--output <path>` writes the same bytes as plain stdout"
    );

    // `--output -` is stdout.
    let dash = run_as(
        &f,
        &cwd,
        &["export", "--include-wisps", "--output", "-"],
        "ada",
    );
    dash.ok();
    assert_eq!(dash.stdout, stdout_run.stdout);

    // A path that cannot be created is exit 1 and nothing is written.
    let bad = f.path("missing/dir/export.jsonl");
    let bad_arg = bad.to_str().expect("the output path is UTF-8").to_string();
    let failed = run_as(&f, &cwd, &["export", "--output", &bad_arg], "ada");
    failed.failed(1);
    assert!(
        !bad.exists() && !f.path("missing").exists(),
        "nothing is written for an uncreatable path"
    );
    assert_eq!(failed.stdout, "", "the failure goes to stderr in text mode");

    // A directory cannot be opened as a file either.
    let out_dir_arg = out_dir
        .to_str()
        .expect("the output dir is UTF-8")
        .to_string();
    let directory = run_as(&f, &cwd, &["export", "--output", &out_dir_arg], "ada");
    directory.failed(1);

    // With `--json`, the failure is the JSON envelope; exit stays 1.
    let json = run_as(&f, &cwd, &["--json", "export", "--output", &bad_arg], "ada");
    json.failed(1);
    let value = json.json();
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["code"], "unexpected");
    assert!(
        !bad.exists(),
        "nothing is written on the JSON failure either"
    );
}

#[test]
fn export_format_other_than_jsonl_is_usage_exit_2() {
    let (f, cwd) = store("export-format");
    seed_golden_store(&f);

    let run = run_as(&f, &cwd, &["export", "--format", "csv"], "ada");
    run.failed(2);
    assert!(
        run.error_message().contains("csv"),
        "the message names the refused format: {}",
        run.error_message()
    );

    let json = run_as(&f, &cwd, &["--json", "export", "--format", "csv"], "ada");
    json.failed(2);
    let value = json.json();
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["code"], "usage");
}

#[test]
fn export_of_an_empty_store_writes_nothing() {
    let (f, cwd) = store("export-empty");

    let run = run_as(&f, &cwd, &["export"], "ada");
    run.ok();
    assert_eq!(run.stdout, "", "an empty store exports no lines");
    assert_eq!(run.stderr, "");
}

#[test]
fn bare_gate_and_comment_nodes_export_with_a_null_issue() {
    let (f, cwd) = store("export-bare");
    let data = f.path("ws/.rbd/data");
    rbd_core::with_store_write(&data, |conn| {
        insert_node(conn, "Gate", &[("name", text("gate-bare"))])?;
        insert_node(conn, "Comment", &[("name", text("cmt-bare"))])?;
        Ok(())
    })
    .expect("seed bare gate and comment nodes");

    let run = run_as(&f, &cwd, &["export"], "ada");
    run.ok();
    let lines: Vec<serde_json::Value> = run
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["kind"], "gate");
    assert_eq!(lines[0]["id"], "gate-bare");
    assert!(lines[0]["issue"].is_null(), "{lines:?}");
    assert_eq!(lines[1]["kind"], "comment");
    assert_eq!(lines[1]["id"], "cmt-bare");
    assert!(lines[1]["issue"].is_null(), "{lines:?}");
}

#[test]
fn export_lines_carry_metadata() {
    let (f, cwd) = store("export-metadata");

    let created = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "create",
            "Metadata carrier",
            "--set-metadata",
            "cost.total=0.12",
        ],
        "ada",
    );
    created.ok();
    let id = created.json()["data"]["id"]
        .as_str()
        .expect("id")
        .to_string();

    let gate = run_as(
        &f,
        &cwd,
        &["--json", "gate", "add", &id, "--reason", "Owner review"],
        "ada",
    );
    gate.ok();
    let gate_id = gate.json()["data"]["id"]
        .as_str()
        .expect("gate id")
        .to_string();
    run_as(
        &f,
        &cwd,
        &["update", &gate_id, "--set-metadata", "review.verdict=done"],
        "ada",
    )
    .ok();

    let run = run_as(&f, &cwd, &["export"], "ada");
    run.ok();
    let lines: Vec<serde_json::Value> = run
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect();
    let issue = lines
        .iter()
        .find(|line| line["kind"] == "issue")
        .expect("issue line");
    assert_eq!(
        issue["metadata"],
        serde_json::json!({"cost.total": "0.12"}),
        "{issue}"
    );
    let gate = lines
        .iter()
        .find(|line| line["kind"] == "gate")
        .expect("gate line");
    assert_eq!(
        gate["metadata"],
        serde_json::json!({"review.verdict": "done"}),
        "{gate}"
    );

    // The issue line places `metadata` immediately after `labels`.
    let raw_issue = run
        .stdout
        .lines()
        .find(|line| line.contains("\"kind\":\"issue\""))
        .expect("raw issue line");
    assert!(
        raw_issue.contains("\"labels\":[],\"metadata\":{\"cost.total\":\"0.12\"}"),
        "metadata follows labels: {raw_issue}"
    );
    let raw_gate = run
        .stdout
        .lines()
        .find(|line| line.contains("\"kind\":\"gate\""))
        .expect("raw gate line");
    assert!(
        raw_gate.contains("\"metadata\":{\"review.verdict\":\"done\"}"),
        "the gate line carries metadata: {raw_gate}"
    );
}

#[test]
fn export_gate_line_carries_timeout_and_await_id() {
    // ADR 0020: a gate line carries `timeout` and `await_id` after `reason`,
    // null when unset, so a typed gate exports what `gate add` stored.
    let (f, cwd) = store("export-gate-fields");
    let issue = common::create_issue(&f, &cwd, "Typed gates", "ada");

    let timer = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "gate",
            "add",
            &issue,
            "--type",
            "timer",
            "--timeout",
            "30m",
        ],
        "ada",
    );
    timer.ok();
    let timer_id = timer.json()["data"]["id"]
        .as_str()
        .expect("the timer gate id")
        .to_string();
    let human = run_as(
        &f,
        &cwd,
        &["--json", "gate", "add", &issue, "--type", "human"],
        "ada",
    );
    human.ok();
    let human_id = human.json()["data"]["id"]
        .as_str()
        .expect("the human gate id")
        .to_string();

    let run = run_as(&f, &cwd, &["export"], "ada");
    run.ok();
    let gates: BTreeMap<String, serde_json::Value> = run
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .filter(|value: &serde_json::Value| value["kind"] == "gate")
        .map(|value| (value["id"].as_str().expect("gate id").to_string(), value))
        .collect();
    assert_eq!(gates.len(), 2, "{gates:?}");

    let timer_line = &gates[&timer_id];
    assert_eq!(timer_line["type"], "timer", "{timer_line}");
    assert_eq!(timer_line["timeout"], "30m", "{timer_line}");
    assert!(timer_line["await_id"].is_null(), "{timer_line}");
    let human_line = &gates[&human_id];
    assert_eq!(human_line["type"], "human", "{human_line}");
    assert!(human_line["timeout"].is_null(), "{human_line}");
    assert!(human_line["await_id"].is_null(), "{human_line}");

    // The two fields sit after `reason` and before `checked_at`.
    let raw_timer = run
        .stdout
        .lines()
        .find(|line| line.contains(&timer_id))
        .expect("the timer gate line");
    assert!(
        raw_timer
            .contains("\"reason\":null,\"timeout\":\"30m\",\"await_id\":null,\"checked_at\":null"),
        "timeout and await_id follow reason: {raw_timer}"
    );
}
