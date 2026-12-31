//! Whole-store tests for `rbd convert-from-bd` (plan task 8): the one
//! transaction conversion, idempotence, the dry run, the memory writer, the
//! atomicity seam and the real bd fixture.
mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use common::{fresh, params, text};
use rbd_core::convert::MintedReport;
use rbd_core::{
    blocked_issues, convert_from_bd, create_issue, dep_add, doctor, export_lines, init_store,
    list_memories, lock, mol_current, mol_ready, mol_show, prime, ready_issues, remember,
    show_issue, validate_store, with_store_read, with_store_write, CheckStatus, Config,
    ConvertInput, ConvertRequest, CreatedReport, DoctorOptions, EdgeCounts, Error, InitOptions,
    ListFilter, NewIssue, PrimeOptions, PrimeWorkspace, DEFAULT_BRANCH, DEFAULT_PRIME_BUDGET,
    SCHEMA_VERSION,
};
use relate::Value;
use serde_json::{json, Value as Json};

const ACTOR: &str = "tester";
const NOW: &str = "2026-12-22T17:52:01.123Z";

/// One checked-in conversion fixture, by file name.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/convert-from-bd")
        .join(name)
}

fn fixture_path() -> PathBuf {
    fixture("bd-export.jsonl")
}

fn real_fixture_path() -> PathBuf {
    fixture("bd-export-real.jsonl")
}

/// A temporary root a test helper created, removed when the value drops so a
/// test leaves nothing in the system temp directory when it ends.
struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A fresh store directory with the given prefix: the config and the data
/// directory, plus the cleanup guard for the test's temp root.
fn prefix_store(tag: &str, prefix: &str) -> (PathBuf, PathBuf, TempRoot) {
    let data = fresh(tag);
    let store = data.parent().expect("store root").to_path_buf();
    Config {
        schema_version: SCHEMA_VERSION,
        prefix: prefix.to_string(),
        remote: String::new(),
        branch: DEFAULT_BRANCH.to_string(),
        unknown: Vec::new(),
    }
    .write(&store)
    .expect("write config.yaml");
    let root = TempRoot(store.clone());
    (store, data, root)
}

/// A fresh store directory with prefix `bd`: the config and the data
/// directory, plus the cleanup guard for the test's temp root.
fn convert_store(tag: &str) -> (PathBuf, PathBuf, TempRoot) {
    prefix_store(tag, "bd")
}

/// A store created by `rbd init --prefix <prefix> --local` inside a fresh temp
/// root: `doctor` needs the whole store directory (git work tree, lock file,
/// config and ontology). The returned guard removes the temp root.
fn initialised_store(tag: &str, prefix: &str) -> (PathBuf, PathBuf, TempRoot) {
    let root = std::env::temp_dir().join(format!("rbd-convert-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("create the project directory");
    let outcome = init_store(&InitOptions {
        cwd: project,
        dir_flag: None,
        env_dir: None,
        prefix: Some(prefix.to_string()),
        remote: None,
        local: true,
    })
    .unwrap_or_else(|error| panic!("init a {prefix}-prefix store: {error:?}"));
    let guard = TempRoot(root);
    (outcome.store, outcome.data, guard)
}

fn fixture_input() -> ConvertInput {
    ConvertInput::File(fixture_path())
}

/// A conversion request for a store with the given prefix.
fn request_with_prefix(
    prefix: &str,
    data: &Path,
    input: ConvertInput,
    dry_run: bool,
    skip_invalid: bool,
) -> ConvertRequest {
    ConvertRequest {
        data: data.to_path_buf(),
        prefix: prefix.to_string(),
        input,
        dry_run,
        skip_invalid,
        actor: ACTOR.to_string(),
    }
}

fn request(data: &Path, input: ConvertInput, dry_run: bool, skip_invalid: bool) -> ConvertRequest {
    request_with_prefix("bd", data, input, dry_run, skip_invalid)
}

/// An export file written under the system temp directory for one test; the
/// returned guard removes the input's temp root.
fn temp_input(tag: &str, content: &str) -> (PathBuf, TempRoot) {
    let dir = std::env::temp_dir().join(format!("rbd-convert-input-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the input directory");
    let path = dir.join("export.jsonl");
    std::fs::write(&path, content).expect("write the export input");
    (path, TempRoot(dir))
}

/// An export with two valid issues (one `blocks` edge), one converted human
/// gate, one template and one bad-priority issue: preflight blocks the
/// conversion while the plan still has records to create.
const BLOCKED_EXPORT: &str = concat!(
    r#"{"_type":"issue","id":"bd-good1","title":"Blocker","status":"open","priority":2,"issue_type":"task","created_at":"2026-12-28T18:55:54Z","updated_at":"2026-12-28T18:55:54Z","created_by":"tester","dependencies":[{"issue_id":"bd-good1","depends_on_id":"bd-gate1","type":"blocks","created_at":"2026-12-28T18:55:54Z","created_by":"tester","metadata":"{}"}]}"#,
    "\n",
    r#"{"_type":"issue","id":"bd-good2","title":"Blocked","status":"open","priority":2,"issue_type":"task","created_at":"2026-12-28T18:55:55Z","updated_at":"2026-12-28T18:55:55Z","created_by":"tester","dependencies":[{"issue_id":"bd-good2","depends_on_id":"bd-good1","type":"blocks","created_at":"2026-12-28T18:55:55Z","created_by":"tester","metadata":"{}"}]}"#,
    "\n",
    r#"{"_type":"issue","id":"bd-gate1","title":"Human gate","description":"Approve the release","status":"open","priority":2,"issue_type":"gate","await_type":"human","created_at":"2026-12-28T18:55:56Z","updated_at":"2026-12-28T18:55:56Z","created_by":"tester"}"#,
    "\n",
    r#"{"_type":"issue","id":"bd-tmpl1","title":"Template issue","status":"open","priority":2,"issue_type":"task","is_template":true,"created_at":"2026-12-28T18:55:57Z","updated_at":"2026-12-28T18:55:57Z","created_by":"tester"}"#,
    "\n",
    r#"{"_type":"issue","id":"bd-bad","title":"Bad priority","status":"open","priority":9,"issue_type":"task","created_at":"2026-12-28T18:55:58Z","updated_at":"2026-12-28T18:55:58Z","created_by":"tester"}"#,
    "\n",
);

/// Every file under `dir`, relative to `dir`, with its bytes.
fn read_tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path.strip_prefix(dir).expect("under dir").to_path_buf();
                out.insert(rel, std::fs::read(&path).unwrap_or_default());
            }
        }
    }
    out
}

/// The store's note files (everything under `dir` except relate's `.relate*`
/// sidecar files and `.git`), relative to `dir`, with their bytes.
fn note_files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    read_tree(dir)
        .into_iter()
        .filter(|(rel, _)| {
            !rel.components().any(|part| {
                let part = part.as_os_str().to_string_lossy();
                part.starts_with(".relate") || part == ".git"
            })
        })
        .collect()
}

/// The store's export lines as JSON values.
fn exported(data: &Path) -> Vec<Json> {
    with_store_read(data, |conn| export_lines(conn, true))
        .expect("export")
        .iter()
        .map(|line| serde_json::from_str(line).expect("an export line is JSON"))
        .collect()
}

/// The export lines keyed by `(kind, id)`, using the memory key for memories.
fn by_key(lines: &[Json]) -> BTreeMap<(String, String), Json> {
    lines
        .iter()
        .map(|line| {
            let kind = line["kind"].as_str().expect("kind").to_string();
            let id = if kind == "memory" {
                line["key"].as_str().expect("memory key").to_string()
            } else {
                line["id"].as_str().expect("id").to_string()
            };
            ((kind, id), line.clone())
        })
        .collect()
}

fn lines_of_kind<'a>(lines: &'a [Json], kind: &str) -> Vec<&'a Json> {
    lines.iter().filter(|line| line["kind"] == kind).collect()
}

/// The converted Issue line whose labels carry `bd-id:<bd_id>`.
fn issue_for_bd_id<'a>(lines: &'a [Json], bd_id: &str) -> &'a Json {
    let label = format!("bd-id:{bd_id}");
    lines_of_kind(lines, "issue")
        .into_iter()
        .find(|line| {
            line["labels"].as_array().is_some_and(|labels| {
                labels
                    .iter()
                    .any(|value| value.as_str() == Some(label.as_str()))
            })
        })
        .unwrap_or_else(|| panic!("an issue labelled {label} in the export"))
}

fn edge_total(counts: &EdgeCounts) -> usize {
    counts.blocks + counts.waits_for + counts.parent_of + counts.related + counts.discovered_from
}

fn scalar(data: &Path, cypher: &str, pairs: &[(&str, Value)]) -> Option<Value> {
    with_store_read(data, |conn| {
        conn.query_with_params(cypher, params(pairs))
            .map(|rows| rows.rows.first().and_then(|row| row.first().cloned()))
            .map_err(|err| Error::Unexpected(err.to_string()))
    })
    .expect("query")
}

fn count_of(data: &Path, cypher: &str) -> i64 {
    match scalar(data, cypher, &[]) {
        Some(Value::Int(count)) => count,
        other => panic!("expected an integer count, got {other:?}"),
    }
}

#[test]
fn convert_the_fixture_and_read_it_back() {
    let (_store, data, _root) = convert_store("roundtrip");
    let outcome = convert_from_bd(&request(&data, fixture_input(), false, false)).expect("convert");
    assert!(!outcome.blocked);
    assert_eq!(outcome.report.mode, "convert");
    assert_eq!(outcome.report.source.kind, "file");
    assert!(
        outcome.report.problems.is_empty(),
        "{:?}",
        outcome.report.problems
    );

    let lines = exported(&data);
    assert_eq!(lines_of_kind(&lines, "issue").len(), 31);
    assert_eq!(lines_of_kind(&lines, "wisp").len(), 1);
    assert_eq!(lines_of_kind(&lines, "gate").len(), 7);
    assert_eq!(lines_of_kind(&lines, "comment").len(), 1);
    assert_eq!(lines_of_kind(&lines, "memory").len(), 2);
    let map = by_key(&lines);
    let issue = |id: &str| -> &Json {
        map.get(&("issue".to_string(), id.to_string()))
            .unwrap_or_else(|| panic!("issue {id} in the export"))
    };

    // Titles, bodies, statuses, priorities and types.
    assert_eq!(issue("bd-aaaa")["title"], "Open task");
    assert_eq!(issue("bd-aaaa")["status"], "open");
    assert_eq!(issue("bd-aaaa")["priority"], 2);
    assert_eq!(issue("bd-aaaa")["issue_type"], "task");
    assert_eq!(
        issue("bd-aaaa")["description"],
        "A description of the open task"
    );
    assert_eq!(
        issue("bd-aaaa")["acceptance_criteria"],
        "the acceptance criteria"
    );
    assert_eq!(
        issue("bd-aaaa")["external_ref"],
        "https://example.com/bd-aaaa"
    );
    assert_eq!(issue("bd-aaaa")["labels"], json!(["alpha"]));
    assert_eq!(issue("bd-aaaa")["created_at"], "2026-12-28T18:55:54.000Z");
    assert_eq!(issue("bd-aaaa")["updated_at"], "2026-12-28T18:55:54.000Z");

    assert_eq!(issue("bd-bbbb")["status"], "in_progress");
    assert_eq!(issue("bd-bbbb")["priority"], 1);
    assert_eq!(issue("bd-bbbb")["issue_type"], "bug");
    assert_eq!(issue("bd-bbbb")["assignee"], "dev");
    assert_eq!(issue("bd-bbbb")["claimed_by"], "dev");
    assert_eq!(issue("bd-bbbb")["claimed_at"], "2026-12-28T18:56:05.000Z");
    assert_eq!(issue("bd-bbbb")["design"], "the design notes");

    assert_eq!(issue("bd-cccc")["status"], "open");
    assert_eq!(issue("bd-dddd")["status"], "in_progress");
    assert_eq!(issue("bd-dddd")["issue_type"], "epic");
    assert_eq!(issue("bd-dddd")["claimed_by"], "dev");
    assert_eq!(issue("bd-dddd")["claimed_at"], "2026-12-28T18:56:04.000Z");
    assert_eq!(issue("bd-eeee")["status"], "open");
    assert_eq!(issue("bd-eeee")["issue_type"], "chore");
    assert_eq!(issue("bd-ffff")["status"], "deferred");
    assert_eq!(issue("bd-ffff")["priority"], 3);

    assert_eq!(issue("bd-gggg")["status"], "closed");
    assert_eq!(issue("bd-gggg")["close_reason"], "done");
    assert_eq!(issue("bd-gggg")["closed_at"], "2026-12-28T18:56:20.000Z");
    assert_eq!(issue("bd-gggg")["notes"], "some notes");
    assert_eq!(issue("bd-gggg")["comment_count"], 1);
    assert_eq!(issue("bd-hhhh")["status"], "closed");
    assert_eq!(issue("bd-hhhh")["closed_at"], "2026-12-28T18:56:21.000Z");

    assert_eq!(issue("bd-iiii")["status"], "open");
    assert_eq!(issue("bd-iiii")["labels"], json!(["pinned"]));
    assert_eq!(issue("bd-jjjj")["labels"], json!(["pinned"]));
    assert_eq!(issue("bd-kkkk")["status"], "open");

    // `decision` and `spike` are real rbd types now: kept with no extra label.
    assert_eq!(issue("bd-llll")["issue_type"], "decision");
    assert_eq!(issue("bd-llll")["labels"], json!([]));
    assert_eq!(issue("bd-mmmm")["issue_type"], "spike");
    assert_eq!(issue("bd-mmmm")["labels"], json!([]));

    // The template tree: the parent becomes a deferred template-labelled issue.
    assert_eq!(issue("bd-tmpl")["status"], "deferred");
    let tmpl_labels = issue("bd-tmpl")["labels"].as_array().expect("labels");
    assert!(tmpl_labels.contains(&json!("template")), "{tmpl_labels:?}");
    assert_eq!(issue("bd-nott")["title"], "(untitled)");

    // Dependencies in bd shape.
    let deps = |id: &str| -> Vec<(String, String, String)> {
        issue(id)["dependencies"]
            .as_array()
            .expect("dependencies")
            .iter()
            .map(|dep| {
                (
                    dep["depends_on_id"]
                        .as_str()
                        .expect("depends_on_id")
                        .to_string(),
                    dep["type"].as_str().expect("type").to_string(),
                    dep["issue_id"].as_str().expect("issue_id").to_string(),
                )
            })
            .collect()
    };
    assert_eq!(
        deps("bd-tmpl.1"),
        vec![(
            "bd-tmpl".to_string(),
            "parent-child".to_string(),
            "bd-tmpl.1".to_string()
        )]
    );
    assert_eq!(
        deps("bd-cyc1"),
        vec![
            (
                "bd-cyc2".to_string(),
                "blocks".to_string(),
                "bd-cyc1".to_string()
            ),
            (
                "bd-cyc3".to_string(),
                "related".to_string(),
                "bd-cyc1".to_string()
            ),
        ]
    );
    let kid1 = deps("bd-kid1");
    assert_eq!(
        kid1,
        vec![(
            "bd-aaaa".to_string(),
            "parent-child".to_string(),
            "bd-kid1".to_string()
        )],
        "the kept parent is the only parent-child edge"
    );
    // The second parent was downgraded to a RELATED edge, stored parent to
    // child, which the export reports under its `from` end (bd-bbbb).
    let extra = deps("bd-bbbb");
    assert!(
        extra.contains(&(
            "bd-kid1".to_string(),
            "related".to_string(),
            "bd-bbbb".to_string()
        )),
        "{extra:?}"
    );
    let plx2 = deps("bd-plx.2");
    assert_eq!(
        plx2,
        vec![(
            "bd-plx".to_string(),
            "parent-child".to_string(),
            "bd-plx.2".to_string()
        )],
        "the dotted parent is the only parent-child edge"
    );
    let extra = deps("bd-cccc");
    assert!(
        extra.contains(&(
            "bd-plx.2".to_string(),
            "related".to_string(),
            "bd-cccc".to_string()
        )),
        "{extra:?}"
    );
    let edge = deps("bd-edge");
    assert_eq!(edge.len(), 13, "{edge:?}");
    assert!(
        edge.contains(&(
            "bd-cccc".to_string(),
            "discovered-from".to_string(),
            "bd-edge".to_string()
        )),
        "{edge:?}"
    );
    assert!(
        edge.contains(&(
            "bd-aaaa".to_string(),
            "related".to_string(),
            "bd-edge".to_string()
        )),
        "{edge:?}"
    );
    // A gate attachment is not an exported dependency: the gate is its own node.
    assert!(deps("bd-gat1").is_empty());
    // A skipped infra record never converts.
    assert!(!map.contains_key(&("issue".to_string(), "bd-msg0".to_string())));

    // The wisp.
    let wisp = lines_of_kind(&lines, "wisp")[0];
    let wisp_id = wisp["id"].as_str().expect("wisp id");
    assert!(wisp_id.starts_with("bd-w-"), "{wisp_id}");
    assert_eq!(wisp["title"], "Ephemeral wisp");
    assert_eq!(wisp["status"], "open");
    assert_eq!(wisp["created_at"], "2026-12-28T18:56:24.000Z");
    assert_eq!(wisp["labels"], json!(["bd-id:bd-wisp-abc1"]));

    // Gates: one per (gate, gated issue), typed by the bd await_type, one passed.
    let gates = lines_of_kind(&lines, "gate");
    let gate_issues: BTreeSet<String> = gates
        .iter()
        .map(|gate| gate["issue"].as_str().expect("gate issue").to_string())
        .collect();
    assert_eq!(
        gate_issues,
        BTreeSet::from([
            "bd-gat1".to_string(),
            "bd-gat2".to_string(),
            "bd-gat3".to_string(),
            "bd-gat4".to_string(),
            "bd-gat5".to_string(),
            "bd-gat6".to_string(),
            "bd-gat7".to_string(),
        ])
    );
    for gate in &gates {
        assert!(gate["id"].as_str().expect("gate id").starts_with("gate-"));
    }
    let gate_of = |issue: &str| -> &Json {
        gates
            .iter()
            .find(|gate| gate["issue"] == issue)
            .unwrap_or_else(|| panic!("the gate on {issue}"))
    };
    assert_eq!(gate_of("bd-gat1")["type"], "human");
    assert_eq!(gate_of("bd-gat1")["timeout"], Json::Null);
    assert_eq!(gate_of("bd-gat1")["await_id"], Json::Null);
    assert_eq!(gate_of("bd-gat2")["type"], "gh:pr");
    assert_eq!(gate_of("bd-gat2")["await_id"], "42");
    assert_eq!(gate_of("bd-gat2")["timeout"], Json::Null);
    assert_eq!(gate_of("bd-gat3")["type"], "gh:pr");
    assert_eq!(gate_of("bd-gat4")["type"], "gh:run");
    assert_eq!(gate_of("bd-gat4")["await_id"], "run-7");
    assert_eq!(gate_of("bd-gat5")["type"], "timer");
    assert_eq!(gate_of("bd-gat5")["timeout"], "1h");
    // The mail gate has no rbd type: it degrades to a human gate.
    assert_eq!(gate_of("bd-gat6")["type"], "human");
    assert_eq!(gate_of("bd-gat6")["timeout"], Json::Null);
    assert_eq!(gate_of("bd-gat6")["await_id"], Json::Null);
    assert_eq!(gate_of("bd-gat7")["type"], "human");
    let passed: Vec<&&Json> = gates
        .iter()
        .filter(|gate| gate["state"] == "passed")
        .collect();
    assert_eq!(passed.len(), 1);
    assert_eq!(passed[0]["issue"], "bd-gat7");
    assert_eq!(passed[0]["checked_at"], "2026-12-28T18:57:10.000Z");
    let pr_gate = gates
        .iter()
        .find(|gate| gate["issue"] == "bd-gat2")
        .expect("the gh:pr gate on bd-gat2");
    assert!(
        pr_gate["reason"]
            .as_str()
            .expect("reason")
            .contains("bd gate bd-gatep: await_type=gh:pr await_id=42 timeout=24h0m0s"),
        "{pr_gate:?}"
    );

    // The comment.
    let comment = lines_of_kind(&lines, "comment")[0];
    assert!(comment["id"]
        .as_str()
        .expect("comment id")
        .starts_with("cmt-"));
    assert_eq!(comment["issue"], "bd-gggg");
    assert_eq!(comment["author"], "dev");
    assert_eq!(comment["created_at"], "2026-12-28T18:56:15.000Z");
    assert_eq!(comment["text"], "Fixed it");

    // The memories, with no `updated_at` invented.
    let memory = |key: &str| -> &Json {
        map.get(&("memory".to_string(), key.to_string()))
            .unwrap_or_else(|| panic!("memory {key} in the export"))
    };
    assert_eq!(
        memory("bd-scratch-note")["text"],
        "Converted from the bd scratch store"
    );
    assert_eq!(memory("bd-scratch-note")["updated_at"], "");
    assert_eq!(
        memory("a-fact-with-a-key-longer-than-sixty")["text"],
        "A fact with a key longer than sixty characters"
    );
    assert_eq!(
        memory("a-fact-with-a-key-longer-than-sixty")["updated_at"],
        ""
    );
}

#[test]
fn readiness_after_conversion_matches_the_expected_set() {
    let (_store, data, _root) = convert_store("readiness");
    convert_from_bd(&request(&data, fixture_input(), false, false)).expect("convert");

    let (ready, blocked) = with_store_read(&data, |conn| {
        Ok((
            ready_issues(conn, &ListFilter::default())?,
            blocked_issues(conn)?,
        ))
    })
    .expect("readiness");
    let ready_ids: BTreeSet<String> = ready.iter().map(|digest| digest.id.clone()).collect();
    let blocked_ids: BTreeSet<String> = blocked
        .iter()
        .map(|issue| issue.digest.id.clone())
        .collect();

    assert_eq!(
        ready_ids,
        BTreeSet::from([
            "bd-aaaa".to_string(),
            "bd-cccc".to_string(),
            "bd-eeee".to_string(),
            "bd-iiii".to_string(),
            "bd-jjjj".to_string(),
            "bd-kkkk".to_string(),
            "bd-llll".to_string(),
            "bd-mmmm".to_string(),
            "bd-gat7".to_string(),
            "bd-plx".to_string(),
            "bd-plx.1".to_string(),
            "bd-plx.2".to_string(),
            "bd-kid1".to_string(),
            "bd-cyc3".to_string(),
            "bd-edge".to_string(),
            "bd-nott".to_string(),
        ]),
        "the hand-computed ready set"
    );
    assert_eq!(
        blocked_ids,
        BTreeSet::from([
            "bd-gat1".to_string(),
            "bd-gat2".to_string(),
            "bd-gat3".to_string(),
            "bd-gat4".to_string(),
            "bd-gat5".to_string(),
            "bd-gat6".to_string(),
            "bd-cyc1".to_string(),
            "bd-cyc2".to_string(),
            "bd-tmpl.1".to_string(),
        ]),
        "the hand-computed blocked set"
    );

    // A pending converted gate holds its issue; a passed gate does not.
    let by_id = |id: &str| blocked.iter().find(|issue| issue.digest.id == id);
    let gat1 = by_id("bd-gat1").expect("bd-gat1 is blocked");
    assert!(
        gat1.reasons.iter().any(|reason| reason.kind == "gate"),
        "{:?}",
        gat1.reasons
    );
    let tmpl_child = by_id("bd-tmpl.1").expect("the template child is blocked");
    assert!(
        tmpl_child
            .reasons
            .iter()
            .any(|reason| reason.kind == "deferred_ancestor" && reason.id == "bd-tmpl"),
        "{:?}",
        tmpl_child.reasons
    );
    // The template parent and the closed, deferred, in_progress issues are in
    // neither set.
    for absent in ["bd-tmpl", "bd-gggg", "bd-ffff", "bd-bbbb", "bd-dddd"] {
        assert!(!ready_ids.contains(absent), "{absent} must not be ready");
        assert!(
            !blocked_ids.contains(absent),
            "{absent} must not be blocked"
        );
    }
}

#[test]
fn a_second_run_changes_no_file() {
    let (_store, data, _root) = convert_store("idempotent");
    let first = convert_from_bd(&request(&data, fixture_input(), false, false)).expect("first run");
    let before = read_tree(&data);

    let second =
        convert_from_bd(&request(&data, fixture_input(), false, false)).expect("second run");
    assert_eq!(
        second.report.created,
        CreatedReport::default(),
        "a second run creates nothing: {:?}",
        second.report.created
    );
    assert_eq!(
        second.report.existing_skipped.issues, first.report.created.issues,
        "issues skipped"
    );
    assert_eq!(
        second.report.existing_skipped.wisps, first.report.created.wisps,
        "wisps skipped"
    );
    assert_eq!(
        second.report.existing_skipped.gates, first.report.created.gates,
        "gates skipped"
    );
    assert_eq!(
        second.report.existing_skipped.comments, first.report.created.comments,
        "comments skipped"
    );
    assert_eq!(
        second.report.existing_skipped.memories, first.report.created.memories,
        "memories skipped"
    );
    assert_eq!(
        second.report.existing_skipped.edges,
        edge_total(&first.report.created.edges),
        "edges skipped"
    );
    assert_eq!(
        read_tree(&data),
        before,
        "a second run leaves every file in the data directory byte-identical"
    );
}

#[test]
fn appending_new_bd_lines_adds_only_those() {
    let (_store, data, _root) = convert_store("append");
    convert_from_bd(&request(&data, fixture_input(), false, false)).expect("convert the fixture");
    let fixture = include_str!("../../../tests/fixtures/convert-from-bd/bd-export.jsonl");
    let new_line = concat!(
        r#"{"_type":"issue","id":"bd-new1","title":"A new issue","status":"open","priority":2,"#,
        r#""issue_type":"task","created_at":"2026-12-28T19:00:00Z","updated_at":"2026-12-28T19:00:00Z","#,
        r#""created_by":"jstegeman"}"#
    );
    let (input, _input_root) = temp_input("append", &format!("{fixture}{new_line}\n"));

    let outcome =
        convert_from_bd(&request(&data, ConvertInput::File(input), false, false)).expect("convert");
    assert_eq!(
        outcome.report.created.issues, 1,
        "{:?}",
        outcome.report.created
    );
    assert_eq!(outcome.report.created.wisps, 0);
    assert_eq!(outcome.report.created.gates, 0);
    assert_eq!(outcome.report.created.comments, 0);
    assert_eq!(outcome.report.created.memories, 0);
    assert_eq!(outcome.report.created.edges, EdgeCounts::default());
    assert_eq!(outcome.report.existing_skipped.issues, 31);
    assert_eq!(outcome.report.existing_skipped.wisps, 1);
    assert_eq!(outcome.report.existing_skipped.gates, 7);
    assert_eq!(outcome.report.existing_skipped.comments, 1);
    assert_eq!(outcome.report.existing_skipped.memories, 2);
    assert_eq!(outcome.report.existing_skipped.edges, 22);

    let ready =
        with_store_read(&data, |conn| ready_issues(conn, &ListFilter::default())).expect("ready");
    let ready_ids: BTreeSet<String> = ready.iter().map(|digest| digest.id.clone()).collect();
    assert!(ready_ids.contains("bd-new1"), "{ready_ids:?}");
}

#[test]
fn an_existing_store_issue_stays_untouched_and_new_edges_to_it_convert() {
    let (_store, data, _root) = convert_store("existing-issue");
    let seeded = with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "Seeded in the store".to_string(),
                ..NewIssue::default()
            },
            "bd",
            "seeder",
            NOW,
        )
    })
    .expect("seed the store");
    let before = by_key(&exported(&data))
        .remove(&("issue".to_string(), seeded.id.clone()))
        .expect("the seeded issue is exported");

    let line = format!(
        r#"{{"_type":"issue","id":"bd-new1","title":"Blocks on the seeded issue","status":"open","priority":2,"issue_type":"task","created_at":"2026-12-28T19:00:00Z","updated_at":"2026-12-28T19:00:00Z","created_by":"jstegeman","dependencies":[{{"issue_id":"bd-new1","depends_on_id":"{}","type":"blocks","created_at":"2026-12-28T19:00:00Z","created_by":"jstegeman","metadata":"{{}}"}}]}}"#,
        seeded.id
    );
    let (input, _input_root) = temp_input("existing-issue", &format!("{line}\n"));
    let outcome =
        convert_from_bd(&request(&data, ConvertInput::File(input), false, false)).expect("convert");
    assert_eq!(outcome.report.created.issues, 1);
    assert_eq!(outcome.report.created.edges.blocks, 1);
    assert_eq!(outcome.report.existing_skipped.issues, 0);

    let lines = exported(&data);
    let map = by_key(&lines);
    assert_eq!(
        map[&("issue".to_string(), seeded.id.clone())],
        before,
        "the store's own issue is untouched"
    );
    let new = map
        .get(&("issue".to_string(), "bd-new1".to_string()))
        .expect("the new issue was converted");
    let deps = new["dependencies"].as_array().expect("dependencies");
    assert_eq!(deps.len(), 1, "{deps:?}");
    assert_eq!(deps[0]["issue_id"], "bd-new1");
    assert_eq!(deps[0]["depends_on_id"], seeded.id.as_str());
    assert_eq!(deps[0]["type"], "blocks");
}

#[test]
fn a_dotted_child_without_a_parent_edge_validates_and_accepts_dep_add() {
    let (store, data, _root) = initialised_store("dotted-child", "bd");
    let lines = concat!(
        r#"{"_type":"issue","id":"bd-plx","title":"Parent issue","status":"open","priority":2,"issue_type":"task","created_at":"2026-12-28T18:58:00Z","updated_at":"2026-12-28T18:58:00Z","created_by":"jstegeman"}"#,
        "\n",
        r#"{"_type":"issue","id":"bd-plx.1","title":"Dotted child","status":"open","priority":2,"issue_type":"task","created_at":"2026-12-28T18:58:01Z","updated_at":"2026-12-28T18:58:01Z","created_by":"jstegeman"}"#,
        "\n"
    );
    let (input, _input_root) = temp_input("dotted-child", lines);
    let outcome =
        convert_from_bd(&request(&data, ConvertInput::File(input), false, false)).expect("convert");
    assert!(
        outcome.report.problems.is_empty(),
        "{:?}",
        outcome.report.problems
    );
    assert_eq!(outcome.report.created.issues, 2);
    assert_eq!(outcome.report.created.edges.parent_of, 0);

    // The dotted child was written with no parent edge.
    let parent_edges = count_of(
        &data,
        "MATCH (p:Issue)-[:PARENT_OF]->(c:Issue {name: 'bd-plx.1'}) RETURN count(p)",
    );
    assert_eq!(parent_edges, 0);
    // Doctor reports no errors and `dep add` on the dotted id still works.
    let report = doctor(&store, &DoctorOptions::default(), ACTOR, NOW).expect("doctor runs");
    assert_eq!(report.summary.error, 0, "{report:?}");
    let edge = with_store_write(&data, |conn| {
        dep_add(conn, "bd-plx", "parent_of", "bd-plx.1", ACTOR, NOW)
    })
    .expect("dep add accepts the dotted child");
    assert!(edge.changed, "{edge:?}");
    assert_eq!(
        count_of(
            &data,
            "MATCH (p:Issue {name: 'bd-plx'})-[:PARENT_OF]->(c:Issue {name: 'bd-plx.1'}) RETURN count(p)"
        ),
        1
    );
}

#[test]
fn a_pre_existing_validation_problem_rolls_the_conversion_back() {
    let (_store, data, _root) = convert_store("validation-rollback");
    // An in_progress issue with no claimed_by, created by raw Cypher and
    // checkpointed so its note file exists.
    with_store_write(&data, |conn| {
        conn.query_with_params(
            "CREATE (n:Issue {name: 'bd-old', title: 'Pre-existing', status: 'in_progress', \
             priority: 2, type: 'task', created_at: $at, updated_at: $at, created_by: 'seed'})",
            params(&[("at", text(NOW))]),
        )
        .map_err(|err| Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("seed the store");

    let err = convert_from_bd(&request(&data, fixture_input(), false, false))
        .expect_err("the pre-existing validation problem rolls the conversion back");
    assert_eq!(err.exit_code(), 1, "{err:?}");
    assert_eq!(err.code(), "unexpected");
    let details = err.details().expect("details carry the records");
    let records = details["records"]
        .as_array()
        .expect("details.records is an array");
    assert!(!records.is_empty(), "{details}");
    assert!(
        records
            .iter()
            .any(|record| record["kind"] == "claim_normalised"),
        "{records:?}"
    );

    // The rollback left no converted node and no converted note behind.
    let names: BTreeSet<String> = {
        let rows = with_store_read(&data, |conn| {
            conn.query("MATCH (n:Issue) RETURN n.name")
                .map(|rows| rows.rows)
                .map_err(|err| Error::Unexpected(err.to_string()))
        })
        .expect("query");
        rows.iter()
            .filter_map(|row| match row.first() {
                Some(Value::String(name)) => Some(name.to_string()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(names, BTreeSet::from(["bd-old".to_string()]));
    assert_eq!(
        scalar(
            &data,
            "MATCH (n:Issue {name: 'bd-old'}) RETURN n.status",
            &[]
        ),
        Some(Value::String("in_progress".into())),
        "the rollback undid the claim normalisation too"
    );
    let issue_dir = data.join("Issue");
    let mut note_files: Vec<String> = std::fs::read_dir(&issue_dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".md") && name != "index.md" && name != "log.md")
                .collect()
        })
        .unwrap_or_default();
    note_files.sort();
    assert_eq!(note_files, vec!["bd-old.md".to_string()]);
    assert!(!data.join("Memory").exists());
    assert!(!data.join("Gate").exists());
    assert!(!data.join("Comment").exists());
    assert!(!data.join("Wisp").exists());
}

#[test]
fn a_dry_run_report_equals_the_real_run_report_and_writes_nothing() {
    let (_store, data, _root) = convert_store("dry-run");
    // The first read of a never-opened store creates relate's `.relate`
    // sidecar (store::with_store_read rebuilds it); warm it so the snapshot
    // below measures what the dry run itself writes: nothing.
    with_store_read(&data, |_conn| Ok(())).expect("warm the read sidecar");
    let before = read_tree(&data);

    let dry = convert_from_bd(&request(&data, fixture_input(), true, false)).expect("dry run");
    assert!(!dry.blocked);
    assert_eq!(dry.report.mode, "dry_run");
    assert_eq!(dry.report.source.kind, "file");
    assert_eq!(read_tree(&data), before, "a dry run writes nothing");

    let real = convert_from_bd(&request(&data, fixture_input(), false, false)).expect("real run");
    assert_eq!(real.report.mode, "convert");
    let mut expected = real.report.clone();
    expected.mode = "dry_run".to_string();
    assert_eq!(
        dry.report, expected,
        "the dry-run report equals the real run's report for the same input and store state"
    );

    // A dry run on the already-converted store reports everything as skipped.
    let again = convert_from_bd(&request(&data, fixture_input(), true, false)).expect("dry again");
    assert_eq!(again.report.mode, "dry_run");
    assert_eq!(again.report.created, CreatedReport::default());
    assert_eq!(
        again.report.existing_skipped.issues,
        real.report.created.issues
    );
    assert_eq!(
        again.report.existing_skipped.wisps,
        real.report.created.wisps
    );
    assert_eq!(
        again.report.existing_skipped.gates,
        real.report.created.gates
    );
    assert_eq!(
        again.report.existing_skipped.comments,
        real.report.created.comments
    );
    assert_eq!(
        again.report.existing_skipped.memories,
        real.report.created.memories
    );
    assert_eq!(
        again.report.existing_skipped.edges,
        edge_total(&real.report.created.edges)
    );

    // A dry run takes only the shared lock: a concurrent reader is not blocked.
    let deadline = rbd_core::LockDeadline::with_wait_ms(2_000);
    let guard = lock::shared(&data, &deadline).expect("hold the shared lock");
    let under_shared = convert_from_bd(&request(&data, fixture_input(), true, false))
        .expect("dry run under a shared lock");
    drop(guard);
    assert_eq!(under_shared.report.mode, "dry_run");
}

#[test]
fn a_blocked_real_conversion_zeroes_the_created_counts_and_writes_nothing() {
    let (_store, data, _root) = convert_store("blocked-real");
    // Warm the read sidecar so the snapshot measures what the conversion writes.
    with_store_read(&data, |_conn| Ok(())).expect("warm the read sidecar");
    let before = read_tree(&data);
    let (input, _input_root) = temp_input("blocked-real", BLOCKED_EXPORT);
    let outcome = convert_from_bd(&request(&data, ConvertInput::File(input), false, false))
        .expect("a blocked conversion is not an error");
    assert!(outcome.blocked);
    assert_eq!(outcome.report.mode, "convert");
    assert_eq!(outcome.report.source.records, 5);
    assert_eq!(outcome.report.problems.len(), 1);
    assert_eq!(outcome.report.problems[0].code, "bad_priority");
    assert_eq!(outcome.report.created, CreatedReport::default());
    assert!(outcome.report.gates.by_await_type.is_empty());
    assert!(outcome.report.gates.by_rbd_type.is_empty());
    assert_eq!(outcome.report.gates.degraded, 0);
    assert_eq!(outcome.report.templates, 0);
    assert_eq!(
        read_tree(&data),
        before,
        "a blocked real conversion writes nothing to the store"
    );
    assert!(
        exported(&data).is_empty(),
        "the store has no converted node"
    );
}

#[test]
fn a_blocked_dry_run_keeps_the_planned_created_counts() {
    let (_store, data, _root) = convert_store("blocked-dry-run");
    with_store_read(&data, |_conn| Ok(())).expect("warm the read sidecar");
    let before = read_tree(&data);
    let (input, _input_root) = temp_input("blocked-dry-run", BLOCKED_EXPORT);
    let dry = convert_from_bd(&request(&data, ConvertInput::File(input), true, false))
        .expect("a blocked dry run is not an error");
    assert!(dry.blocked);
    assert_eq!(dry.report.mode, "dry_run");
    assert_eq!(dry.report.problems.len(), 1);
    assert_eq!(dry.report.created.issues, 3);
    assert_eq!(dry.report.created.gates, 1);
    assert_eq!(dry.report.created.edges.blocks, 1);
    assert_eq!(
        dry.report.gates.by_await_type,
        BTreeMap::from([("human".to_string(), 1)])
    );
    assert_eq!(
        dry.report.gates.by_rbd_type,
        BTreeMap::from([("human".to_string(), 1)])
    );
    assert_eq!(dry.report.gates.degraded, 0);
    assert_eq!(dry.report.templates, 1);
    assert_eq!(
        read_tree(&data),
        before,
        "a blocked dry run writes nothing to the store"
    );
}

#[test]
fn a_memory_has_no_updated_at_and_memories_prime_export_handle_it() {
    let (store, data, _root) = convert_store("memory-no-updated-at");
    convert_from_bd(&request(&data, fixture_input(), false, false)).expect("convert");

    // No Memory node carries an `updated_at` value at all.
    let rows = with_store_read(&data, |conn| {
        conn.query("MATCH (m:Memory) RETURN m.name, m.updated_at")
            .map(|rows| rows.rows)
            .map_err(|err| Error::Unexpected(err.to_string()))
    })
    .expect("query the memories");
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert!(
            !matches!(row.get(1), Some(Value::String(_))),
            "a converted memory has no updated_at: {row:?}"
        );
    }

    let (memories, prime_keys, exported_ok) = with_store_read(&data, |conn| {
        let memories = list_memories(conn, None)?;
        let outcome = prime(
            conn,
            &PrimeOptions {
                lean: false,
                budget: DEFAULT_PRIME_BUDGET,
            },
            &PrimeWorkspace {
                store: "test".to_string(),
                prefix: "bd".to_string(),
                kind: "primary".to_string(),
            },
            ACTOR,
        )?;
        let keys: BTreeSet<String> = outcome
            .memories
            .shown
            .iter()
            .map(|memory| memory.key.clone())
            .collect();
        let exported = export_lines(conn, true)?;
        Ok((memories, keys, !exported.is_empty()))
    })
    .expect("memories, prime and export handle a memory without updated_at");
    let keys: Vec<&str> = memories.iter().map(|memory| memory.key.as_str()).collect();
    assert_eq!(
        keys,
        vec!["a-fact-with-a-key-longer-than-sixty", "bd-scratch-note"]
    );
    for memory in &memories {
        assert_eq!(memory.updated_at, "", "{:?}", memory);
    }
    assert!(prime_keys.contains("bd-scratch-note"), "{prime_keys:?}");
    assert!(exported_ok);

    // Doctor's notes check stays Ok.
    let report = doctor(&store, &DoctorOptions::default(), ACTOR, NOW).expect("doctor runs");
    let notes = report
        .checks
        .iter()
        .find(|check| check.check == "notes")
        .expect("the notes check");
    assert_eq!(notes.status, CheckStatus::Ok, "{notes:?}");
}

#[test]
fn remember_after_conversion_is_a_noop_for_the_same_text_and_updates_on_a_change() {
    let (_store, data, _root) = convert_store("remember");
    convert_from_bd(&request(&data, fixture_input(), false, false)).expect("convert");

    let (noop, memories) = with_store_write(&data, |conn| {
        let noop = remember(
            conn,
            "Converted from the bd scratch store",
            Some("bd-scratch-note"),
            NOW,
        )?;
        let memories = list_memories(conn, None)?;
        Ok((noop, memories))
    })
    .expect("remember the same text");
    assert!(!noop.changed, "{noop:?}");
    let before = memories
        .iter()
        .find(|memory| memory.key == "bd-scratch-note")
        .expect("the converted memory");
    assert_eq!(before.updated_at, "", "a no-op writes no updated_at");

    let (changed, after) = with_store_write(&data, |conn| {
        let changed = remember(conn, "A changed fact", Some("bd-scratch-note"), NOW)?;
        let memories = list_memories(conn, None)?;
        Ok((changed, memories))
    })
    .expect("remember the changed text");
    assert!(changed.changed, "{changed:?}");
    let updated = after
        .iter()
        .find(|memory| memory.key == "bd-scratch-note")
        .expect("the updated memory");
    assert_eq!(updated.text, "A changed fact");
    assert_eq!(updated.updated_at, NOW);
}

#[test]
fn two_converted_stores_export_identically() {
    let (_store_a, data_a, _root_a) = convert_store("deterministic-a");
    let (_store_b, data_b, _root_b) = convert_store("deterministic-b");
    convert_from_bd(&request(&data_a, fixture_input(), false, false)).expect("convert a");
    convert_from_bd(&request(&data_b, fixture_input(), false, false)).expect("convert b");
    assert_eq!(
        exported(&data_a),
        exported(&data_b),
        "two conversions of the same fixture export identically"
    );
}

#[test]
fn doctor_reports_no_errors_after_conversion() {
    // The real bd export fixture (captured from a scratch bd store) converts
    // with no bad_id problems, doctor reports no errors, and validation on the
    // converted store appends no bad_id record.
    let (store, data, _root) = initialised_store("real-fixture", "bd");
    let outcome = convert_from_bd(&request(
        &data,
        ConvertInput::File(real_fixture_path()),
        false,
        false,
    ))
    .expect("convert the real fixture");
    assert!(
        outcome.report.problems.is_empty(),
        "{:?}",
        outcome.report.problems
    );
    assert!(
        outcome.report.conflicts.is_empty(),
        "{:?}",
        outcome.report.conflicts
    );
    assert_eq!(outcome.report.created.issues, 3);
    assert_eq!(outcome.report.created.wisps, 1);
    assert_eq!(outcome.report.created.comments, 1);
    assert_eq!(outcome.report.created.memories, 1);
    // bd-lci and bd-plx carry 3-character hashes, which the validation floor
    // of 3 accepts; bd-plx.1's parent-child edge to bd-plx converts.
    assert_eq!(outcome.report.created.edges.parent_of, 1);

    let records = with_store_write(&data, |conn| {
        validate_store(conn, &data, "bd", ACTOR, NOW, &BTreeSet::new())
    })
    .expect("validate the converted store");
    assert!(
        records.iter().all(|record| record.kind != "bad_id"),
        "validation reports no bad_id record: {records:?}"
    );
    assert!(
        records.is_empty(),
        "a converted store validates clean: {records:?}"
    );

    let report = doctor(&store, &DoctorOptions::default(), ACTOR, NOW).expect("doctor runs");
    assert_eq!(report.summary.error, 0, "{report:?}");
    let notes = report
        .checks
        .iter()
        .find(|check| check.check == "notes")
        .expect("the notes check");
    assert_eq!(notes.status, CheckStatus::Ok, "{notes:?}");
}

/// One `blocks` dependency object: `dependent` depends on `blocker`, so bd
/// means the blocker blocks the dependent.
fn blocks_dependency(dependent: usize, blocker: usize) -> String {
    let dependent_id = format!("bd-{dependent:04}");
    let blocker_id = format!("bd-{blocker:04}");
    format!(
        concat!(
            r#"{{"issue_id":"{}","depends_on_id":"{}","type":"blocks","#,
            r#""created_at":"2026-01-01T00:00:00Z","created_by":"perf","metadata":"{{}}"}}"#
        ),
        dependent_id, blocker_id
    )
}

/// The scale probe's export: `ISSUES` issues (`bd-0000` .. `bd-1999`) and
/// `EDGES` `blocks` edges. Every edge points from a lower id to a higher one,
/// so the graph has no cycle for the cycle rule to downgrade. bd stores every
/// edge on the dependent issue.
fn scale_export_2000() -> String {
    let mut out = String::new();
    for dependent in 0..ISSUES {
        let mut dependencies: Vec<String> = Vec::new();
        // Every issue but the first depends on its predecessor.
        if dependent >= 1 {
            dependencies.push(blocks_dependency(dependent, dependent - 1));
        }
        // The first `EDGES - ISSUES + 1` dependents also depend on the issue
        // before that, which brings the edge count to `EDGES`.
        if (2..=(EDGES - ISSUES + 2)).contains(&dependent) {
            dependencies.push(blocks_dependency(dependent, dependent - 2));
        }
        let id = format!("bd-{dependent:04}");
        out.push_str(&format!(
            concat!(
                r#"{{"_type":"issue","id":"{}","title":"Issue {}","#,
                r#""status":"open","priority":2,"issue_type":"task","#,
                r#""created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","#,
                r#""created_by":"perf","dependencies":[{}]}}"#
            ),
            id,
            dependent,
            dependencies.join(",")
        ));
        out.push('\n');
    }
    out
}

/// The issues the scale probe reads and creates.
const ISSUES: usize = 2_000;
/// The `blocks` edges the scale probe reads and creates.
const EDGES: usize = 3_000;

/// The planning budget: the dry run reads, parses, maps and preflights the
/// `ISSUES` issues and `EDGES` edges and writes nothing, so it times the work
/// this conversion's own code does (the read, the edge rules, the cycle rule).
const PLAN_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

/// The conversion budget: relate writes one note file per changed note at
/// checkpoint, each with a durable write around the rename — about 9.5 ms per
/// note on APFS (ADR 0001), about 0.9 ms per note on Linux (ADR 0002) — so
/// `ISSUES` notes cost about 20 s on macOS before this crate's code has run.
/// The budget leaves room for that floor; the dry run above guards the rest.
const CONVERT_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);

#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-convert`"]
fn perf_convert_2000_issues() {
    let (_store, data, _root) = convert_store("perf-convert");
    let (input, _input_root) = temp_input("perf-convert", &scale_export_2000());

    // A dry run over the same export: the planning with no note writes.
    let plan_started = std::time::Instant::now();
    let dry = convert_from_bd(&request(
        &data,
        ConvertInput::File(input.clone()),
        true,
        false,
    ))
    .expect("plan the scale export");
    let plan_elapsed = plan_started.elapsed();
    eprintln!("plan_ms={}", plan_elapsed.as_millis());
    assert!(dry.report.problems.is_empty(), "{:?}", dry.report.problems);
    assert_eq!(dry.report.created.issues, ISSUES);
    assert_eq!(dry.report.created.edges.blocks, EDGES);
    assert!(
        plan_elapsed < PLAN_BUDGET,
        "planning took {plan_elapsed:?}, over the {PLAN_BUDGET:?} budget"
    );

    // The whole conversion: the same plan, written in one transaction and
    // checkpointed into a fresh store.
    let started = std::time::Instant::now();
    let outcome = convert_from_bd(&request(&data, ConvertInput::File(input), false, false))
        .expect("convert the scale export");
    let elapsed = started.elapsed();

    assert!(
        outcome.report.problems.is_empty(),
        "{:?}",
        outcome.report.problems
    );
    assert_eq!(outcome.report.source.records, ISSUES);
    assert_eq!(outcome.report.created.issues, ISSUES);
    assert_eq!(outcome.report.created.edges.blocks, EDGES);
    assert!(
        outcome.report.notes.cycle_downgraded.is_empty(),
        "{:?}",
        outcome.report.notes.cycle_downgraded
    );

    let convert_ms = elapsed.as_millis();
    eprintln!("convert_ms={convert_ms}");
    eprintln!("converting {ISSUES} issues and {EDGES} edges took {elapsed:?}");
    assert!(
        elapsed < CONVERT_BUDGET,
        "conversion took {elapsed:?}, over the {CONVERT_BUDGET:?} budget"
    );
}

#[test]
fn converted_molecule_works_end_to_end() {
    // The open molecule root `bd-mol-1a2b` (minted) with its steps, a gated
    // step, a kept plain-id step, deeper descendants, a closed root, a template
    // root and a skipped swarm molecule.
    let (store, data, _root) = initialised_store("molecules-e2e", "bd");
    let outcome = convert_from_bd(&request(
        &data,
        ConvertInput::File(fixture("molecules.jsonl")),
        false,
        false,
    ))
    .expect("convert the molecules fixture");
    assert!(
        outcome.report.problems.is_empty(),
        "{:?}",
        outcome.report.problems
    );
    assert!(!outcome.blocked);
    assert_eq!(
        outcome.report.created.molecules, 2,
        "{:?}",
        outcome.report.created
    );
    assert_eq!(
        outcome.report.created.molecule_steps, 4,
        "{:?}",
        outcome.report.created
    );
    assert_eq!(
        outcome.report.minted,
        MintedReport {
            count: 8,
            by_reason: BTreeMap::from([
                ("issue".to_string(), 2),
                ("molecule_descendant".to_string(), 1),
                ("molecule_root".to_string(), 2),
                ("molecule_step".to_string(), 3),
            ]),
        },
        "{:?}",
        outcome.report.minted
    );
    // The `mol_type: swarm` molecule is skipped as infra, never converted.
    assert_eq!(
        outcome.report.skipped.infra.total, 1,
        "{:?}",
        outcome.report.skipped
    );
    assert_eq!(
        outcome.report.skipped.infra.by_type,
        BTreeMap::from([("molecule".to_string(), 1)]),
        "{:?}",
        outcome.report.skipped
    );

    let lines = exported(&data);
    let root_line = issue_for_bd_id(&lines, "bd-mol-1a2b");
    let root = root_line["id"].as_str().expect("root id").to_string();
    assert_ne!(root, "bd-mol-1a2b", "the molecule root is minted");
    assert!(root.starts_with("bd-"), "{root}");
    assert_eq!(root_line["issue_type"], "molecule");
    assert_eq!(root_line["status"], "open");

    let (show, frames, ready) = with_store_read(&data, |conn| {
        let show = mol_show(conn, &root)?;
        let frames = mol_current(conn, Some(&root))?;
        let ready = mol_ready(conn, &root, &ListFilter::default())?;
        Ok((show, frames, ready))
    })
    .expect("mol show, mol current and ready --mol run on the converted molecule");

    // Three steps: the two numbered ones and the kept plain id last. The gate
    // record is a Gate note, not a step.
    let step_ids: Vec<String> = show.steps.iter().map(|step| step.row.id.clone()).collect();
    assert_eq!(step_ids.len(), 3, "{step_ids:?}");
    assert_eq!(
        step_ids.last().expect("steps").as_str(),
        "bd-plain",
        "the kept plain step lists after the numbered steps: {step_ids:?}"
    );
    let gated: Vec<_> = show
        .steps
        .iter()
        .filter(|step| step.gate.is_some())
        .collect();
    assert_eq!(gated.len(), 1, "{step_ids:?}");
    let gate = gated[0].gate.as_ref().expect("the gate on the gated step");
    assert_eq!(gate.state, "pending", "{gate:?}");
    let gates = lines_of_kind(&lines, "gate");
    assert_eq!(
        gates.len(),
        1,
        "the gate record became one Gate note, not a step"
    );
    assert_eq!(gates[0]["issue"], gated[0].row.id.as_str());

    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].total, 3);
    assert_eq!(ready.total_steps, 3);
    assert_eq!(
        ready.ready_steps,
        2,
        "the pending gate holds its step: {:?}",
        ready
            .steps
            .iter()
            .map(|step| step.id.clone())
            .collect::<Vec<_>>()
    );
    assert!(ready.steps.iter().any(|step| step.id == "bd-plain"));

    // The one open molecule root (the closed root stays closed, and the
    // template molecule is an epic).
    assert_eq!(
        count_of(
            &data,
            "MATCH (i:Issue) WHERE i.type = 'molecule' AND i.status <> 'closed' RETURN count(i)"
        ),
        1
    );

    // The deeper descendants kept their parents: the dotted one under the
    // second step, the kept plain one under bd-plain.
    let descendant = issue_for_bd_id(&lines, "bd-mol-a1b2.1");
    assert_eq!(
        descendant["id"],
        format!("{root}.2.1"),
        "the dotted descendant keeps its suffix under its mapped parent"
    );
    assert!(
        by_key(&lines).contains_key(&("issue".to_string(), "bd-deep".to_string())),
        "a kept deeper descendant keeps its id"
    );
    // `source_formula` sets mol.formula.
    let from_formula = by_key(&lines)
        .get(&("issue".to_string(), "bd-frm1".to_string()))
        .expect("bd-frm1 keeps its id")
        .clone();
    assert_eq!(
        from_formula["metadata"],
        json!({"mol.formula": "superpowers-workflow"})
    );

    // doctor and validate are clean.
    let report = doctor(&store, &DoctorOptions::default(), ACTOR, NOW).expect("doctor runs");
    assert_eq!(report.summary.error, 0, "{report:?}");
    let records = with_store_write(&data, |conn| {
        validate_store(conn, &data, "bd", ACTOR, NOW, &BTreeSet::new())
    })
    .expect("validate the converted store");
    assert!(
        records.is_empty(),
        "a converted store validates clean: {records:?}"
    );
}

#[test]
fn two_conversions_of_one_export_are_identical() {
    let (store_a, data_a, _root_a) = initialised_store("dashed-a", "pi-rex");
    let (_store_b, data_b, _root_b) = initialised_store("dashed-b", "pi-rex");
    let a = convert_from_bd(&request_with_prefix(
        "pi-rex",
        &data_a,
        ConvertInput::File(fixture("dashed-prefix.jsonl")),
        false,
        false,
    ))
    .expect("convert into store a");
    let b = convert_from_bd(&request_with_prefix(
        "pi-rex",
        &data_b,
        ConvertInput::File(fixture("dashed-prefix.jsonl")),
        false,
        false,
    ))
    .expect("convert into store b");
    assert!(a.report.problems.is_empty(), "{:?}", a.report.problems);
    assert!(b.report.problems.is_empty(), "{:?}", b.report.problems);
    assert_eq!(
        note_files(&data_a),
        note_files(&data_b),
        "two conversions of one export write the same note files"
    );

    let lines = exported(&data_a);
    let map = by_key(&lines);
    // The plain id and its dotted child are kept, with no bd-id label.
    for kept in ["pi-rex-8qpl", "pi-rex-8qpl.1"] {
        let line = map
            .get(&("issue".to_string(), kept.to_string()))
            .unwrap_or_else(|| panic!("the kept id {kept} exists"));
        assert_eq!(line["labels"], json!([]), "{kept} gets no bd-id label");
    }
    let child = map[&("issue".to_string(), "pi-rex-8qpl.1".to_string())].clone();
    let deps = child["dependencies"].as_array().expect("dependencies");
    assert!(
        deps.iter()
            .any(|dep| { dep["depends_on_id"] == "pi-rex-8qpl" && dep["type"] == "parent-child" }),
        "the kept child keeps its parent edge: {deps:?}"
    );

    // The molecule root is minted under the dashed prefix, with a bd-id label.
    let root = issue_for_bd_id(&lines, "pi-rex-mol-2j7d");
    let root_id = root["id"].as_str().expect("minted root id");
    assert_ne!(root_id, "pi-rex-mol-2j7d");
    assert!(root_id.starts_with("pi-rex-"), "{root_id}");
    assert_eq!(root["issue_type"], "molecule");
    assert_eq!(root["status"], "open");

    // The template molecule root becomes an epic with bd-type:molecule.
    let proto = issue_for_bd_id(&lines, "pi-rex-proto-3k9x");
    assert_ne!(proto["id"], "pi-rex-proto-3k9x");
    assert_eq!(proto["issue_type"], "epic");
    assert_eq!(proto["status"], "deferred");
    let labels: Vec<&str> = proto["labels"]
        .as_array()
        .expect("labels")
        .iter()
        .filter_map(Json::as_str)
        .collect();
    for expected in ["bd-id:pi-rex-proto-3k9x", "bd-type:molecule", "template"] {
        assert!(
            labels.contains(&expected),
            "{expected} missing from {labels:?}"
        );
    }

    assert_eq!(
        a.report.minted,
        MintedReport {
            count: 2,
            by_reason: BTreeMap::from(
                [("issue".to_string(), 1), ("molecule_root".to_string(), 1),]
            ),
        },
        "{:?}",
        a.report.minted
    );

    // doctor and validate are clean for the dashed prefix too.
    let report = doctor(&store_a, &DoctorOptions::default(), ACTOR, NOW).expect("doctor runs");
    assert_eq!(report.summary.error, 0, "{report:?}");
    let records = with_store_write(&data_a, |conn| {
        validate_store(conn, &data_a, "pi-rex", ACTOR, NOW, &BTreeSet::new())
    })
    .expect("validate the converted store");
    assert!(
        records.is_empty(),
        "a converted pi-rex store validates clean: {records:?}"
    );
}

#[test]
fn typed_gates_metadata_types_and_dashed_prefix_convert() {
    // --- typed gates (prefix `bd`) ---
    let (_store, data, _root) = convert_store("typed-gates");
    let outcome = convert_from_bd(&request(
        &data,
        ConvertInput::File(fixture("typed-gates.jsonl")),
        false,
        false,
    ))
    .expect("convert the typed-gates fixture");
    assert!(
        outcome.report.problems.is_empty(),
        "{:?}",
        outcome.report.problems
    );
    assert_eq!(
        outcome.report.created.gates, 16,
        "{:?}",
        outcome.report.created
    );
    assert_eq!(
        outcome.report.gates.by_rbd_type,
        BTreeMap::from([
            ("gh:pr".to_string(), 1),
            ("gh:run".to_string(), 1),
            ("human".to_string(), 11),
            ("timer".to_string(), 3),
        ]),
        "{:?}",
        outcome.report.gates
    );
    assert_eq!(outcome.report.gates.degraded, 6);
    let lines = exported(&data);
    let mut timeouts: Vec<String> = lines_of_kind(&lines, "gate")
        .into_iter()
        .filter(|gate| gate["type"] == "timer")
        .map(|gate| {
            gate["timeout"]
                .as_str()
                .expect("a timer gate carries a timeout")
                .to_string()
        })
        .collect();
    timeouts.sort();
    assert_eq!(timeouts, vec!["1d", "1h30m", "30m"], "{timeouts:?}");
    // The nanosecond timer gate (`bd-gt02`, timeout `1800000000000`) is typed
    // `30m` on the Gate note, and its reason keeps the export's integer value.
    let nanos_gate = lines_of_kind(&lines, "gate")
        .into_iter()
        .find(|gate| gate["issue"] == "bd-gate02")
        .expect("the gate on bd-gate02");
    assert_eq!(nanos_gate["type"], "timer");
    assert_eq!(nanos_gate["timeout"], "30m", "{nanos_gate}");
    assert!(
        nanos_gate["reason"]
            .as_str()
            .expect("reason")
            .contains("bd gate bd-gt02: await_type=timer timeout=1800000000000"),
        "{nanos_gate}"
    );
    // `bd-gt14` is a human gate on two issues and carries metadata: both
    // created gates carry the record's converted metadata, and its key is
    // copied, never counted as dropped.
    let two_issue_gates: Vec<&Json> = lines_of_kind(&lines, "gate")
        .into_iter()
        .filter(|gate| gate["issue"] == "bd-gate14" || gate["issue"] == "bd-gate16")
        .collect();
    assert_eq!(two_issue_gates.len(), 2, "{two_issue_gates:?}");
    for gate in &two_issue_gates {
        assert_eq!(
            gate["metadata"],
            json!({"ci.run": "7"}),
            "every gate the record creates carries its metadata: {gate}"
        );
    }
    assert_eq!(
        outcome.report.dropped.metadata_keys,
        BTreeMap::new(),
        "the copied record keys are not counted as dropped"
    );

    // --- metadata (prefix `bd`) ---
    let (_store, data, _root) = convert_store("metadata-fixture");
    let outcome = convert_from_bd(&request(
        &data,
        ConvertInput::File(fixture("metadata.jsonl")),
        false,
        false,
    ))
    .expect("convert the metadata fixture");
    assert!(
        outcome.report.problems.is_empty(),
        "{:?}",
        outcome.report.problems
    );
    assert_eq!(
        outcome.report.created.issues, 7,
        "{:?}",
        outcome.report.created
    );
    assert_eq!(outcome.report.created.wisps, 1);
    assert_eq!(outcome.report.created.gates, 1);
    assert_eq!(
        outcome.report.dropped.metadata_keys,
        BTreeMap::from([
            ("a.b".to_string(), 1),
            ("bad key".to_string(), 1),
            ("big".to_string(), 1),
            ("k256".to_string(), 1),
            ("k257".to_string(), 1),
            ("k258".to_string(), 1),
            ("k259".to_string(), 1),
            ("w.k".to_string(), 1),
        ]),
        "{:?}",
        outcome.report.dropped.metadata_keys
    );
    let (met1, met2, met5, met6, met7) = with_store_read(&data, |conn| {
        Ok((
            show_issue(conn, "bd-met1", false)?,
            show_issue(conn, "bd-met2", false)?,
            show_issue(conn, "bd-met5", false)?,
            show_issue(conn, "bd-met6", false)?,
            show_issue(conn, "bd-met7", false)?,
        ))
    })
    .expect("show the metadata issues");
    assert_eq!(
        met1.metadata,
        BTreeMap::from([("cost.total".to_string(), "1".to_string())])
    );
    assert_eq!(
        met2.metadata,
        BTreeMap::from([
            ("arr".to_string(), "[1,\"a\"]".to_string()),
            ("b".to_string(), "false".to_string()),
            ("n".to_string(), "2".to_string()),
        ]),
        "null and the empty object produce no key: {:?}",
        met2.metadata
    );
    assert_eq!(
        met5.metadata,
        BTreeMap::from([("a.b".to_string(), "1".to_string())]),
        "a duplicate flattened key keeps the first in sorted order"
    );
    assert_eq!(met6.metadata.len(), 256, "the map is capped at 256 keys");
    assert_eq!(met6.metadata.get("k255").map(String::as_str), Some("255"));
    assert!(
        !met6.metadata.contains_key("k256"),
        "{:?}",
        met6.metadata.keys()
    );
    assert_eq!(
        met7.metadata,
        BTreeMap::from([(
            "mol.formula".to_string(),
            "superpowers-workflow".to_string()
        )]),
        "source_formula replaces a mol.formula metadata entry"
    );
    let lines = exported(&data);
    let wisps = lines_of_kind(&lines, "wisp");
    assert_eq!(wisps.len(), 1);
    assert_eq!(
        wisps[0]["metadata"],
        json!({}),
        "a wisp carries no metadata"
    );
    // The wisp's own node carries no meta.* property at all.
    match scalar(&data, "MATCH (w:Wisp) RETURN properties(w)", &[]) {
        Some(Value::Map(props)) => assert!(
            props.keys().all(|key| !key.starts_with("meta.")),
            "the Wisp note carries no meta.* properties: {:?}",
            props.keys().collect::<Vec<_>>()
        ),
        other => panic!("expected the Wisp node's properties, got {other:?}"),
    }
    let gates = lines_of_kind(&lines, "gate");
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0]["issue"], "bd-met2");
    assert_eq!(
        gates[0]["metadata"],
        json!({"g.k": "v"}),
        "the gate record's metadata is copied to its created gate"
    );

    // --- types (prefix `bd`) ---
    let (_store, data, _root) = convert_store("types-fixture");
    let outcome = convert_from_bd(&request(
        &data,
        ConvertInput::File(fixture("types.jsonl")),
        false,
        false,
    ))
    .expect("convert the types fixture");
    assert!(
        outcome.report.problems.is_empty(),
        "{:?}",
        outcome.report.problems
    );
    let lines = exported(&data);
    let map = by_key(&lines);
    let issue = |id: &str| -> &Json {
        map.get(&("issue".to_string(), id.to_string()))
            .unwrap_or_else(|| panic!("issue {id} in the export"))
    };
    for (id, type_) in [
        ("bd-typ1", "decision"),
        ("bd-typ2", "spike"),
        ("bd-typ3", "story"),
    ] {
        assert_eq!(issue(id)["issue_type"], type_, "{id} keeps its real type");
        assert_eq!(issue(id)["labels"], json!([]), "{id} gets no bd-type label");
    }
    for (id, bd_type) in [("bd-typ4", "milestone"), ("bd-typ5", "plan-doc")] {
        assert_eq!(issue(id)["issue_type"], "task", "{id} falls back to task");
        assert_eq!(
            issue(id)["labels"],
            json!([format!("bd-type:{bd_type}")]),
            "{id} carries its bd-type label"
        );
    }

    // --- dashed prefix (prefix `pi-rex`) ---
    let (store, data, _root) = initialised_store("dashed-typed", "pi-rex");
    let outcome = convert_from_bd(&request_with_prefix(
        "pi-rex",
        &data,
        ConvertInput::File(fixture("dashed-prefix.jsonl")),
        false,
        false,
    ))
    .expect("convert the dashed-prefix fixture");
    assert!(
        outcome.report.problems.is_empty(),
        "{:?}",
        outcome.report.problems
    );
    assert_eq!(
        outcome.report.minted.count, 2,
        "{:?}",
        outcome.report.minted
    );
    let lines = exported(&data);
    for line in lines_of_kind(&lines, "issue") {
        let id = line["id"].as_str().expect("an issue id");
        assert_eq!(
            rbd_core::label_shape_reason("Issue", id, "pi-rex"),
            None,
            "every converted id is a valid pi-rex Issue id: {id}"
        );
    }

    // doctor and validate agree with the shape check for the dashed prefix.
    let report = doctor(&store, &DoctorOptions::default(), ACTOR, NOW).expect("doctor runs");
    assert_eq!(report.summary.error, 0, "{report:?}");
    let records = with_store_write(&data, |conn| {
        validate_store(conn, &data, "pi-rex", ACTOR, NOW, &BTreeSet::new())
    })
    .expect("validate the converted store");
    assert!(
        records.is_empty(),
        "a converted pi-rex store validates clean: {records:?}"
    );
}

#[test]
fn a_second_run_creates_nothing() {
    let (_store, data, _root) = convert_store("molecules-second-run");
    let first = convert_from_bd(&request(
        &data,
        ConvertInput::File(fixture("molecules.jsonl")),
        false,
        false,
    ))
    .expect("first run");
    assert_eq!(
        first.report.created.issues, 11,
        "{:?}",
        first.report.created
    );
    assert_eq!(first.report.minted.count, 8, "{:?}", first.report.minted);
    let before = read_tree(&data);

    let second = convert_from_bd(&request(
        &data,
        ConvertInput::File(fixture("molecules.jsonl")),
        false,
        false,
    ))
    .expect("second run");
    assert_eq!(
        second.report.created,
        CreatedReport::default(),
        "{:?}",
        second.report.created
    );
    assert_eq!(second.report.minted.count, 0, "{:?}", second.report.minted);
    assert_eq!(
        second.report.existing_skipped.issues, first.report.created.issues,
        "every created issue is found again, kept or by its bd-id label"
    );
    assert_eq!(
        read_tree(&data),
        before,
        "a second run leaves every store file byte-identical"
    );
}

#[test]
fn a_blocked_run_zeroes_the_new_counts() {
    let (_store, data, _root) = prefix_store("blocked-foreign", "pi-rex");
    let outcome = convert_from_bd(&request_with_prefix(
        "pi-rex",
        &data,
        ConvertInput::File(fixture("foreign-prefix.jsonl")),
        false,
        false,
    ))
    .expect("a blocked conversion is not an error");
    assert!(outcome.blocked);
    assert!(
        outcome
            .report
            .problems
            .iter()
            .any(|problem| problem.code == "bad_id"),
        "{:?}",
        outcome.report.problems
    );
    assert!(
        outcome
            .report
            .problems
            .iter()
            .all(|problem| problem.detail.contains("rbd init --prefix bd")),
        "{:?}",
        outcome.report.problems
    );
    assert_eq!(outcome.report.created, CreatedReport::default());
    assert_eq!(outcome.report.minted, MintedReport::default());
    assert!(outcome.report.gates.by_await_type.is_empty());
    assert!(outcome.report.gates.by_rbd_type.is_empty());
    assert_eq!(outcome.report.gates.degraded, 0);
    assert_eq!(outcome.report.templates, 0);
}

#[test]
fn a_dry_run_reports_the_same_counts_as_a_real_run() {
    let (_store, dry_data, _root) = convert_store("molecules-dry-counts");
    let (_store, real_data, _root) = convert_store("molecules-real-counts");
    // The first read of a never-opened store creates relate's `.relate`
    // sidecar; warm it so the snapshot measures what the dry run writes: nothing.
    with_store_read(&dry_data, |_conn| Ok(())).expect("warm the read sidecar");
    let dry_before = read_tree(&dry_data);
    let dry = convert_from_bd(&request(
        &dry_data,
        ConvertInput::File(fixture("molecules.jsonl")),
        true,
        false,
    ))
    .expect("dry run");
    assert_eq!(dry.report.mode, "dry_run");
    assert_eq!(
        read_tree(&dry_data),
        dry_before,
        "a dry run writes nothing to the store"
    );
    let real = convert_from_bd(&request(
        &real_data,
        ConvertInput::File(fixture("molecules.jsonl")),
        false,
        false,
    ))
    .expect("real run");
    assert_eq!(real.report.mode, "convert");
    assert_eq!(dry.report.minted, real.report.minted);
    assert_eq!(dry.report.created, real.report.created);
    assert_eq!(dry.report.gates, real.report.gates);
    assert_eq!(dry.report.skipped, real.report.skipped);
}

#[test]
fn body_section_marker_lines_are_neutralised_and_round_trip_through_the_store() {
    // The markers fixture: a `pi-rex-b9y`- and `pi-rex-ve8`-shaped description
    // with its acceptance_criteria set, a comment, a wisp body, a gate reason
    // and a memory text carrying body-section marker lines, plus a record whose
    // headings are prose.
    let (store, data, _root) = initialised_store("markers", "bd");
    let input = ConvertInput::File(fixture("markers.jsonl"));

    let dry = convert_from_bd(&request(&data, input, true, false)).expect("dry run");
    assert_eq!(dry.report.mode, "dry_run");
    assert_eq!(
        dry.report.notes.heading_escaped, 5,
        "the dry run counts the escaped records: {:?}",
        dry.report.notes
    );

    let outcome = convert_from_bd(&request(
        &data,
        ConvertInput::File(fixture("markers.jsonl")),
        false,
        false,
    ))
    .expect("convert the markers fixture");
    assert!(
        outcome.report.problems.is_empty(),
        "{:?}",
        outcome.report.problems
    );
    assert!(
        outcome.report.conflicts.is_empty(),
        "{:?}",
        outcome.report.conflicts
    );
    assert_eq!(outcome.report.created.issues, 3);
    assert_eq!(outcome.report.created.wisps, 1);
    assert_eq!(outcome.report.created.comments, 1);
    assert_eq!(outcome.report.created.gates, 1);
    assert_eq!(outcome.report.created.memories, 1);
    assert_eq!(
        edge_total(&outcome.report.created.edges),
        0,
        "the dependency on the bd gate is the gate attachment, not an edge: {:?}",
        outcome.report.created.edges
    );
    assert_eq!(
        outcome.report.notes.heading_escaped, 5,
        "bd-mark1, bd-mark2, the wisp, the gate record and the memory line: {:?}",
        outcome.report.notes
    );
    assert_eq!(
        dry.report.notes.heading_escaped, outcome.report.notes.heading_escaped,
        "the dry run reports the same escaped count as the real run"
    );

    // The store opens and the escaped text is what it carries.
    let lines = exported(&data);
    let map = by_key(&lines);
    let issue = |id: &str| -> &Json {
        map.get(&("issue".to_string(), id.to_string()))
            .unwrap_or_else(|| panic!("issue {id} in the export"))
    };
    assert_eq!(
        issue("bd-mark1")["description"],
        " ## Acceptance criteria\nbody"
    );
    assert_eq!(issue("bd-mark1")["acceptance_criteria"], "acc");
    assert_eq!(issue("bd-mark2")["description"], " ## Acceptance\nbody");
    assert_eq!(
        issue("bd-mark3")["description"],
        "### Acceptance\nbody\n## notebook\nnot a marker"
    );
    let wisp = lines_of_kind(&lines, "wisp");
    assert_eq!(wisp.len(), 1);
    assert_eq!(wisp[0]["description"], " ## notes\nwisp body");
    let comment = lines_of_kind(&lines, "comment");
    assert_eq!(comment.len(), 1);
    assert_eq!(comment[0]["text"], " ## notes\nc");
    let gate = lines_of_kind(&lines, "gate");
    assert_eq!(gate.len(), 1);
    assert_eq!(
        gate[0]["reason"],
        "Gate with a marker line\n\nReview\n ## notes\ngate notes\n\nbd gate bd-gmark: await_type=human"
    );
    let memory = map
        .get(&("memory".to_string(), "bd-design-note".to_string()))
        .unwrap_or_else(|| panic!("the memory line in the export"));
    assert_eq!(memory["text"], " ## design\nmem");

    let shown = with_store_read(&data, |conn| show_issue(conn, "bd-mark1", false))
        .expect("show the converted issue");
    assert_eq!(
        shown.description.as_deref(),
        Some(" ## Acceptance criteria\nbody")
    );

    // The store validates clean and doctor reports no error.
    let records = with_store_write(&data, |conn| {
        validate_store(conn, &data, "bd", ACTOR, NOW, &BTreeSet::new())
    })
    .expect("validate the converted store");
    assert!(
        records.is_empty(),
        "a converted store validates clean: {records:?}"
    );
    let report = doctor(&store, &DoctorOptions::default(), ACTOR, NOW).expect("doctor runs");
    assert_eq!(report.summary.error, 0, "{report:?}");
    let notes = report
        .checks
        .iter()
        .find(|check| check.check == "notes")
        .expect("the notes check");
    assert_eq!(notes.status, CheckStatus::Ok, "{notes:?}");

    // A second run creates nothing, leaves every file as it was and counts no
    // escaped record: the escaped memory text and gate reason are the ones a
    // re-run compares against.
    let before = read_tree(&data);
    let again = convert_from_bd(&request(
        &data,
        ConvertInput::File(fixture("markers.jsonl")),
        false,
        false,
    ))
    .expect("the second run");
    assert_eq!(again.report.created, CreatedReport::default());
    assert_eq!(
        again.report.notes.heading_escaped, 0,
        "{:?}",
        again.report.notes
    );
    assert!(
        again.report.conflicts.is_empty(),
        "{:?}",
        again.report.conflicts
    );
    assert_eq!(
        read_tree(&data),
        before,
        "a re-run leaves every file byte-identical"
    );
}
