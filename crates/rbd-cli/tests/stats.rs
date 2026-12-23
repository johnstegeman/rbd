//! CLI integration tests for `stats` (step 7a, task 10):
//! `docs/design/remaining-commands.md` section 6 — the store's counts, read in
//! one read transaction, driven through the built `rbd` binary against
//! temporary stores.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

mod common;

use common::{create_issue, run_as, Fixture};
use relate::Value;

/// A timestamp used for every seeded row: `stats` prints no timestamps, and
/// fixed ones keep the seeded graph identical on every run.
const AT: &str = "2026-01-01T00:00:00.000Z";

/// A fresh store at `T/ws` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

fn text_param(value: &str) -> Value {
    Value::String(value.into())
}

fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

/// Insert one fixed-name `Issue` node with fixed timestamps, straight into the
/// graph (issue ids carry a random nonce, so the seeded store's ids are fixed
/// by inserting them rather than by `create_issue`).
#[allow(clippy::too_many_arguments)]
fn insert_issue(
    conn: &mut relate::Connection,
    name: &str,
    title: &str,
    type_: &str,
    priority: i64,
    status: &str,
    created_at: &str,
    created_by: &str,
) -> Result<(), rbd_core::Error> {
    let mut bound = params(&[
        ("name", text_param(name)),
        ("title", text_param(title)),
        ("type", text_param(type_)),
        ("priority", Value::Int(priority)),
        ("status", text_param(status)),
        ("created_at", text_param(created_at)),
        ("updated_at", text_param(created_at)),
        ("created_by", text_param(created_by)),
    ]);
    let mut props = String::from(
        "name: $name, title: $title, type: $type, priority: $priority, \
         status: $status, created_at: $created_at, updated_at: $updated_at, \
         created_by: $created_by",
    );
    if status == "closed" {
        bound.insert("closed_at".to_string(), text_param(created_at));
        bound.insert("close_reason".to_string(), text_param("done"));
        props.push_str(", closed_at: $closed_at, close_reason: $close_reason");
    }
    conn.query_with_params(&format!("CREATE (:Issue {{{props}}})"), bound)
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
    Ok(())
}

/// Seed the fixed graph `stats` is checked against: every status, four types,
/// two ready issues plus the blocker, a blocked-by-blocker issue, a
/// blocked-by-gate issue, a pending gate on a closed issue (never counted),
/// three comments, two memories and two wisps of a type no issue has.
///
/// Expected counts:
/// - issues: 5 open (aaaa, bbbb, cccc ready; dddd, eeee blocked), 1
///   in_progress (iiii), 1 blocked (gggg, a stored status), 1 deferred
///   (jjjj), 1 closed (ffff), 9 total
/// - ready 3, blocked_by_reasons 2
/// - by_type: bug 2 (bbbb, jjjj), chore 1 (eeee), feature 1 (dddd), task 5
///   (aaaa, cccc, gggg, ffff, iiii); the epic wisp never counts
/// - gates_pending 1 (eeee; ffff's pending gate is on a closed issue)
/// - comments 3, memories 2
/// - wisps: 1 open, 1 closed
fn seed_store(f: &Fixture) {
    let data = f.path("ws/.rbd/data");
    let data_for_seed = data.clone();
    rbd_core::with_store_write(&data, |conn| {
        insert_issue(
            conn,
            "rbd-aaaa",
            "Ready task",
            "task",
            2,
            "open",
            "2026-01-01T00:00:01.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-bbbb",
            "Ready bug",
            "bug",
            1,
            "open",
            "2026-01-01T00:00:02.000Z",
            "grace",
        )?;
        insert_issue(
            conn,
            "rbd-cccc",
            "Blocker task",
            "task",
            2,
            "open",
            "2026-01-01T00:00:03.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-dddd",
            "Blocked by a blocker",
            "feature",
            2,
            "open",
            "2026-01-01T00:00:04.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-eeee",
            "Blocked by a gate",
            "chore",
            2,
            "open",
            "2026-01-01T00:00:05.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-iiii",
            "Claimed task",
            "task",
            2,
            "in_progress",
            "2026-01-01T00:00:06.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-jjjj",
            "Deferred bug",
            "bug",
            2,
            "deferred",
            "2026-01-01T00:00:07.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-gggg",
            "Stored blocked task",
            "task",
            2,
            "blocked",
            "2026-01-01T00:00:08.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-ffff",
            "Closed with a pending gate",
            "task",
            2,
            "open",
            "2026-01-01T00:00:09.000Z",
            "ada",
        )?;

        // dddd is blocked by a blocker, eeee by a pending gate, and ffff is
        // closed under a pending gate that must not count in gates_pending.
        rbd_core::dep_add(conn, "rbd-cccc", "blocks", "rbd-dddd", "ada", AT)?;
        rbd_core::add_gate(conn, "rbd-eeee", Some("owner review"), "human", "ada", AT)?;
        rbd_core::add_gate(conn, "rbd-ffff", None, "human", "ada", AT)?;
        rbd_core::close_issue(conn, "rbd-ffff", Some("done"), AT)?;

        // Three comments on two issues.
        rbd_core::add_comment(conn, "rbd-aaaa", "first", "ada", AT)?;
        rbd_core::add_comment(conn, "rbd-aaaa", "second", "grace", AT)?;
        rbd_core::add_comment(conn, "rbd-bbbb", "third", "ada", AT)?;

        // Two memories.
        rbd_core::remember(
            conn,
            &data_for_seed,
            "The store lives in .rbd.",
            Some("alpha-fact"),
            AT,
        )?;
        rbd_core::remember(
            conn,
            &data_for_seed,
            "Keep tests fast.",
            Some("zebra-notes"),
            AT,
        )?;

        // Two wisps of a type no issue has: one left open, one closed.
        rbd_core::create_wisp(
            conn,
            &rbd_core::NewIssue {
                title: "Scratch epic".to_string(),
                type_: Some("epic".to_string()),
                ..rbd_core::NewIssue::default()
            },
            "rbd",
            "ada",
            AT,
        )?;
        let closed = rbd_core::create_wisp(
            conn,
            &rbd_core::NewIssue {
                title: "Scratch epic two".to_string(),
                type_: Some("epic".to_string()),
                ..rbd_core::NewIssue::default()
            },
            "rbd",
            "ada",
            AT,
        )?;
        rbd_core::close_wisp(conn, &closed.id, Some("done"), AT)?;
        Ok(())
    })
    .expect("seed the store");
}

/// The JSON `data` of `stats` on the seeded store (section 6's shape).
fn expected_data() -> serde_json::Value {
    serde_json::json!({
        "issues": {
            "open": 5,
            "in_progress": 1,
            "blocked": 1,
            "deferred": 1,
            "closed": 1,
            "total": 9,
        },
        "ready": 3,
        "blocked_by_reasons": 2,
        "by_type": {"bug": 2, "chore": 1, "feature": 1, "task": 5},
        "gates_pending": 1,
        "comments": 3,
        "memories": 2,
        "wisps": {"open": 1, "closed": 1},
    })
}

/// The text form of `stats` on the seeded store: one `key: value` line per
/// top-level field, the nested counts as `name=count` pairs.
const EXPECTED_TEXT: &str = "\
issues: open=5 in_progress=1 blocked=1 deferred=1 closed=1 total=9
ready: 3
blocked_by_reasons: 2
by_type: bug=2 chore=1 feature=1 task=5
gates_pending: 1
comments: 3
memories: 2
wisps: open=1 closed=1
";

#[test]
fn stats_counts_match_the_seeded_store() {
    let (f, cwd) = store("stats-seeded");
    seed_store(&f);

    // The JSON envelope carries the whole `Stats` shape.
    let json = run_as(&f, &cwd, &["--json", "stats"], "ada");
    json.ok();
    let value = json.json();
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["data"], expected_data());

    // The text form is one `key: value` line per top-level field.
    let text = run_as(&f, &cwd, &["stats"], "ada");
    text.ok();
    assert_eq!(text.stdout, EXPECTED_TEXT);
}

#[test]
fn wisps_never_appear_in_issue_counts_ready_or_by_type() {
    let (f, cwd) = store("stats-wisps");
    create_issue(&f, &cwd, "Only real issue", "ada");
    // Two wisps: an open epic (a type no issue has) and an open task. Neither
    // is an Issue, so neither counts in issues.*, ready or by_type.
    let data_path = f.path("ws/.rbd/data");
    rbd_core::with_store_write(&data_path, |conn| {
        for (title, type_) in [("Scratch epic", "epic"), ("Scratch task", "task")] {
            rbd_core::create_wisp(
                conn,
                &rbd_core::NewIssue {
                    title: title.to_string(),
                    type_: Some(type_.to_string()),
                    ..rbd_core::NewIssue::default()
                },
                "rbd",
                "ada",
                AT,
            )?;
        }
        Ok(())
    })
    .expect("seed the wisps");

    let json = run_as(&f, &cwd, &["--json", "stats"], "ada");
    json.ok();
    let data = json.json()["data"].clone();
    assert_eq!(
        data["issues"],
        serde_json::json!({
            "open": 1,
            "in_progress": 0,
            "blocked": 0,
            "deferred": 0,
            "closed": 0,
            "total": 1,
        }),
        "two wisps never count as issues"
    );
    assert_eq!(data["ready"], 1);
    assert_eq!(
        data["by_type"],
        serde_json::json!({"task": 1}),
        "a wisp's type never appears in by_type"
    );
    assert_eq!(data["wisps"], serde_json::json!({"open": 2, "closed": 0}));
}

#[test]
fn closing_a_gated_issue_drops_gates_pending_and_reopen_restores_it() {
    let (f, cwd) = store("stats-gates");
    let id = create_issue(&f, &cwd, "Gated issue", "ada");
    let added = run_as(&f, &cwd, &["gate", "add", &id, "--reason", "review"], "ada");
    added.ok();

    // `stats`' `gates_pending` is the `gate list` (without `--all`) count.
    let pending_gates = |f: &Fixture, cwd: &Path| -> (i64, i64) {
        let stats = run_as(f, cwd, &["--json", "stats"], "ada");
        stats.ok();
        let gates_pending = stats.json()["data"]["gates_pending"]
            .as_i64()
            .expect("gates_pending");
        let list = run_as(f, cwd, &["--json", "gate", "list"], "ada");
        list.ok();
        let listed = list.json()["data"].as_array().expect("array").len() as i64;
        (gates_pending, listed)
    };

    assert_eq!(pending_gates(&f, &cwd), (1, 1), "the pending gate counts");

    // Closing the issue leaves the gate alone, but `stats` no longer counts
    // it: pending gates on closed issues are excluded (the `gate list` rule).
    let closed = run_as(&f, &cwd, &["close", &id], "ada");
    closed.ok();
    assert_eq!(
        pending_gates(&f, &cwd),
        (0, 0),
        "a pending gate on a closed issue is not counted"
    );

    // Reopening restores the hold and the count.
    let reopened = run_as(&f, &cwd, &["reopen", &id], "ada");
    reopened.ok();
    assert_eq!(
        pending_gates(&f, &cwd),
        (1, 1),
        "reopen restores the pending gate count"
    );
}

#[test]
fn stats_on_an_empty_store_is_all_zero() {
    let (f, cwd) = store("stats-empty");

    let json = run_as(&f, &cwd, &["--json", "stats"], "ada");
    json.ok();
    let value = json.json();
    assert_eq!(
        value["data"],
        serde_json::json!({
            "issues": {
                "open": 0,
                "in_progress": 0,
                "blocked": 0,
                "deferred": 0,
                "closed": 0,
                "total": 0,
            },
            "ready": 0,
            "blocked_by_reasons": 0,
            "by_type": {},
            "gates_pending": 0,
            "comments": 0,
            "memories": 0,
            "wisps": {"open": 0, "closed": 0},
        })
    );

    let text = run_as(&f, &cwd, &["stats"], "ada");
    text.ok();
    assert_eq!(
        text.stdout,
        "issues: open=0 in_progress=0 blocked=0 deferred=0 closed=0 total=0\n\
         ready: 0\n\
         blocked_by_reasons: 0\n\
         by_type:\n\
         gates_pending: 0\n\
         comments: 0\n\
         memories: 0\n\
         wisps: open=0 closed=0\n"
    );
}
