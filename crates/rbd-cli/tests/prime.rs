//! CLI integration tests for `prime` (step 7a, task 9):
//! `docs/design/remaining-commands.md` section 6 — the session context an
//! agent loads once per session, driven through the built `rbd` binary against
//! temporary stores.
//!
//! The golden files live in `tests/golden/prime-*.txt` and are compared against
//! the CLI's stdout with the fixture's absolute store path replaced by
//! `<store>` (the path is the only part of the text that depends on where the
//! temporary store sits). Regenerate them after a deliberate wording change and
//! review the diff before committing it:
//!
//! ```sh
//! RBD_BLESS_PRIME=1 cargo test -p rbd-cli --test prime
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod common;

use common::{run_as, Fixture};
use relate::Value;

/// A timestamp used for every seeded row: `prime` prints no timestamps, and
/// fixed timestamps keep the seeded graph identical on every run.
const AT: &str = "2026-01-01T00:00:00.000Z";

/// A fresh git project at `T/A` with a store at `T/A/.rbd` (kind `primary`),
/// initialised as `ada`; returns the fixture and the working directory
/// `T/A/sub`.
fn project(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    common::layout_a_at(&f, "A").expect("layout A");
    let cwd = f.path("A/sub");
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
/// graph (issue ids carry a random nonce, so the golden store's ids are fixed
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

/// Seed the golden store: a fixed graph with every `prime` section exercised
/// (claims, ready, blocked, a pending gate, a closed issue with a pending gate
/// that must not count, two memories newest-first and a wisp that must never
/// appear).
fn seed_golden_store(f: &Fixture) {
    let data: PathBuf = f.path("A/.rbd/data");
    let data_for_seed = data.clone();
    rbd_core::with_store_write(&data, |conn| {
        // Two in_progress issues claimed by ada (priority order: iiii first) and
        // one claimed by another actor (never in ada's claims).
        insert_issue(
            conn,
            "rbd-aaaa",
            "Wire the sync retry",
            "task",
            2,
            "open",
            "2026-01-01T00:00:01.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-bbbb",
            "Grace's work in flight",
            "bug",
            1,
            "open",
            "2026-01-01T00:00:02.000Z",
            "grace",
        )?;
        insert_issue(
            conn,
            "rbd-iiii",
            "Second ada claim",
            "bug",
            1,
            "open",
            "2026-01-01T00:00:03.000Z",
            "ada",
        )?;
        // Three ready issues, in list order: P1 dddd, then P2 cccc, then P2 gggg.
        insert_issue(
            conn,
            "rbd-dddd",
            "Ready bug two",
            "bug",
            1,
            "open",
            "2026-01-01T00:00:04.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-cccc",
            "Ready task one",
            "task",
            2,
            "open",
            "2026-01-01T00:00:05.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-gggg",
            "Another ready task",
            "task",
            2,
            "open",
            "2026-01-01T00:00:06.000Z",
            "ada",
        )?;
        // Blocked by cccc, and blocked by a pending gate.
        insert_issue(
            conn,
            "rbd-eeee",
            "Blocked by a blocker",
            "task",
            2,
            "open",
            "2026-01-01T00:00:07.000Z",
            "ada",
        )?;
        insert_issue(
            conn,
            "rbd-hhhh",
            "Blocked by a gate",
            "task",
            2,
            "open",
            "2026-01-01T00:00:08.000Z",
            "ada",
        )?;
        // Closed after its pending gate is added: the pending gate must not
        // count in gates_pending.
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

        rbd_core::dep_add(conn, "rbd-cccc", "blocks", "rbd-eeee", "ada", AT)?;
        rbd_core::claim_issue(conn, "rbd-aaaa", "ada", AT)?;
        rbd_core::claim_issue(conn, "rbd-bbbb", "grace", AT)?;
        rbd_core::claim_issue(conn, "rbd-iiii", "ada", AT)?;
        rbd_core::add_gate(conn, "rbd-hhhh", Some("owner review"), "human", "ada", AT)?;
        rbd_core::add_gate(conn, "rbd-ffff", None, "human", "ada", AT)?;
        rbd_core::close_issue(conn, "rbd-ffff", Some("done"), AT)?;

        // Two memories: newest `updated_at` first; the first has a newline that
        // `prime` collapses to a space.
        rbd_core::remember(
            conn,
            &data_for_seed,
            "The store lives in .rbd.",
            Some("alpha-fact"),
            "2026-01-01T00:00:00.000Z",
        )?;
        rbd_core::remember(
            conn,
            &data_for_seed,
            "Prefer small modules.\nKeep tests fast.",
            Some("zebra-notes"),
            "2026-01-02T00:00:00.000Z",
        )?;

        // A wisp: `prime` counts Issues only and never shows a wisp.
        rbd_core::create_wisp(
            conn,
            &rbd_core::NewIssue {
                title: "Scratch item".to_string(),
                ..rbd_core::NewIssue::default()
            },
            "rbd",
            "ada",
            AT,
        )?;
        Ok(())
    })
    .expect("seed the golden store");
}

/// The golden file's path under `tests/golden/`.
fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden")
        .join(name)
}

/// Compare `actual` (with the store path already normalised to `<store>`)
/// against the golden file, or write it when `RBD_BLESS_PRIME` is set.
fn compare_golden(name: &str, actual: &str) {
    let path = golden_path(name);
    if std::env::var_os("RBD_BLESS_PRIME").is_some() {
        std::fs::create_dir_all(path.parent().expect("golden dir")).expect("create golden dir");
        std::fs::write(&path, actual).expect("write golden file");
        eprintln!("blessed {}", path.display());
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "read {}: {err} (regenerate with RBD_BLESS_PRIME=1 cargo test -p rbd-cli --test prime)",
            path.display()
        )
    });
    assert_eq!(
        actual, expected,
        "{} differs from the golden file (regenerate with RBD_BLESS_PRIME=1 cargo test -p rbd-cli --test prime)",
        path.display()
    );
}

/// The golden store's prime output with the absolute store path replaced by
/// `<store>`, for the given extra arguments.
fn golden_output(f: &Fixture, cwd: &Path, args: &[&str]) -> String {
    let run = run_as(f, cwd, args, "ada");
    run.ok();
    let store = f.path("A/.rbd");
    run.stdout.replace(&store.display().to_string(), "<store>")
}

#[test]
fn prime_golden_files_match_the_fixed_store() {
    let (f, cwd) = project("prime-golden");
    seed_golden_store(&f);

    // Full mode: the text form matches the golden file, and `--json` carries
    // the exact same text in `data.text`.
    let full = run_as(&f, &cwd, &["prime"], "ada");
    full.ok();
    let full_json = run_as(&f, &cwd, &["--json", "prime"], "ada");
    full_json.ok();
    assert_eq!(
        full_json.json()["data"]["text"].as_str().expect("text"),
        full.stdout,
        "`--json` data.text is the exact text output"
    );
    let store = f.path("A/.rbd");
    let full_golden = full.stdout.replace(&store.display().to_string(), "<store>");
    compare_golden("prime-full.txt", &full_golden);
    assert!(
        full.stdout.chars().count() <= rbd_core::DEFAULT_PRIME_BUDGET,
        "the full text fits the default budget"
    );

    // Lean mode: the golden file, and the 700-character hard cap on the real
    // (un-normalised) output.
    compare_golden(
        "prime-lean.txt",
        &golden_output(&f, &cwd, &["prime", "--lean"]),
    );
    let lean = run_as(&f, &cwd, &["prime", "--lean"], "ada");
    lean.ok();
    assert!(
        lean.stdout.chars().count() <= rbd_core::LEAN_CAP,
        "lean output is {} characters, over the {}-character cap",
        lean.stdout.chars().count(),
        rbd_core::LEAN_CAP
    );

    // `--budget 200` is below the fixed text, so every row is trimmed and every
    // section carries its `(N ...)` marker; the golden pins that.
    compare_golden(
        "prime-over-budget.txt",
        &golden_output(&f, &cwd, &["prime", "--budget", "200"]),
    );
}

#[test]
fn prime_is_byte_identical_on_repeated_runs() {
    let (f, cwd) = project("prime-repeat");
    seed_golden_store(&f);
    for args in [&["prime"][..], &["prime", "--lean"][..]] {
        let first = run_as(&f, &cwd, args, "ada");
        first.ok();
        let second = run_as(&f, &cwd, args, "ada");
        second.ok();
        assert_eq!(
            first.stdout, second.stdout,
            "two runs of `rbd {args:?}` must be byte-identical"
        );
        assert!(!first.stdout.is_empty());
    }
}

#[test]
fn prime_on_an_empty_store_prints_the_workspace_counts_and_rules_only() {
    let (f, cwd) = project("prime-empty");
    let store = f.path("A/.rbd");
    let run = run_as(&f, &cwd, &["prime"], "ada");
    run.ok();
    let expected = format!(
        "# rbd active\n\
         workspace: rbd in primary (store {})\n\
         counts: 0 open (0 ready, 0 blocked), 0 in progress, 0 pending gates\n\
         \n\
         ## Rules\n\
         {}\n",
        store.display(),
        rbd_core::RULES_FULL
    );
    assert_eq!(run.stdout, expected);

    // The JSON shape on an empty store.
    let json = run_as(&f, &cwd, &["--json", "prime"], "ada");
    json.ok();
    let value = json.json();
    assert_eq!(value["ok"], true, "{value}");
    let data = value["data"].clone();
    assert_eq!(data["mode"], "full");
    assert_eq!(
        data["workspace"],
        serde_json::json!({
            "store": store.display().to_string(),
            "prefix": "rbd",
            "kind": "primary",
        })
    );
    assert_eq!(
        data["counts"],
        serde_json::json!({
            "open": 0,
            "ready": 0,
            "blocked": 0,
            "in_progress": 0,
            "gates_pending": 0,
        })
    );
    assert_eq!(data["claimed"], serde_json::json!([]));
    assert_eq!(data["ready"], serde_json::json!([]));
    assert_eq!(
        data["memories"],
        serde_json::json!({"shown": [], "omitted": 0})
    );
    assert_eq!(data["omitted"], serde_json::json!({"ready": 0}));
    assert_eq!(data["text"], expected);
}

#[test]
fn prime_json_reports_the_seeded_store() {
    let (f, cwd) = project("prime-json");
    seed_golden_store(&f);
    let run = run_as(&f, &cwd, &["--json", "prime"], "ada");
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["mode"], "full");
    assert_eq!(data["workspace"]["prefix"], "rbd");
    assert_eq!(data["workspace"]["kind"], "primary");
    assert_eq!(
        data["counts"],
        serde_json::json!({
            "open": 5,
            "ready": 3,
            "blocked": 2,
            "in_progress": 3,
            "gates_pending": 1,
        }),
        "wisps never count and a pending gate on a closed issue is excluded"
    );
    let claimed_ids: Vec<&str> = data["claimed"]
        .as_array()
        .expect("claimed")
        .iter()
        .map(|digest| digest["id"].as_str().expect("id"))
        .collect();
    assert_eq!(claimed_ids, ["rbd-iiii", "rbd-aaaa"]);
    let ready_ids: Vec<&str> = data["ready"]
        .as_array()
        .expect("ready")
        .iter()
        .map(|digest| digest["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ready_ids, ["rbd-dddd", "rbd-cccc", "rbd-gggg"]);
    let memories = data["memories"]["shown"].as_array().expect("shown");
    assert_eq!(memories.len(), 2);
    assert_eq!(memories[0]["key"], "zebra-notes");
    assert_eq!(
        memories[0]["text"],
        "Prefer small modules. Keep tests fast."
    );
    assert_eq!(memories[1]["key"], "alpha-fact");
    assert_eq!(data["memories"]["omitted"], 0);
    assert_eq!(data["omitted"]["ready"], 0);
    let text = data["text"].as_str().expect("text");
    assert!(!text.contains("Scratch item"), "no wisp appears: {text}");
    assert!(!text.contains("rbd-bbbb"), "no other actor's claim: {text}");
}

#[test]
fn prime_lean_ignores_the_budget_flag() {
    let (f, cwd) = project("prime-lean-budget");
    seed_golden_store(&f);
    let without = run_as(&f, &cwd, &["prime", "--lean"], "ada");
    without.ok();
    let with = run_as(&f, &cwd, &["prime", "--lean", "--budget", "200"], "ada");
    with.ok();
    assert_eq!(without.stdout, with.stdout);
    let json = run_as(&f, &cwd, &["--json", "prime", "--lean"], "ada");
    json.ok();
    let data = json.json()["data"].clone();
    assert_eq!(data["mode"], "lean");
    assert_eq!(
        data["memories"],
        serde_json::json!({"shown": [], "omitted": 2})
    );
    assert_eq!(data["omitted"], serde_json::json!({"ready": 0}));
    assert_eq!(data["claimed"].as_array().expect("claimed").len(), 2);
    assert_eq!(data["ready"].as_array().expect("ready").len(), 3);
}

#[test]
fn the_rules_text_names_the_five_items_and_no_owner_workflow() {
    assert_eq!(rbd_core::DEFAULT_PRIME_BUDGET, 6000);
    assert_eq!(rbd_core::LEAN_CAP, 700);
    for rules in [rbd_core::RULES_FULL, rbd_core::RULES_LEAN] {
        let lower = rules.to_lowercase();
        for banned in ["git", "commit", "push"] {
            assert!(
                !lower.contains(banned),
                "the rules text must not mention {banned:?}: {rules:?}"
            );
        }
        for item in [
            "track work in rbd",
            "rbd claim <id>",
            "rbd close <id> --reason",
            "rbd remember",
            ".rbd/",
        ] {
            assert!(
                lower.contains(item),
                "the rules text must name {item:?}: {rules:?}"
            );
        }
    }
    assert!(
        !rbd_core::RULES_LEAN.contains('\n'),
        "the lean rules text is one line"
    );
}

#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-prime`"]
fn perf_prime_at_2000_issues_stays_within_the_budget_and_500ms() {
    let (f, cwd) = project("prime-scale");
    let data_path = f.path("A/.rbd/data");
    rbd_core::with_store_write(&data_path, |conn| common::seed_scale_graph(conn, AT))
        .expect("seed 2,000 issues and 2,500 edges");

    // Warm run: the first `prime` warms the store and the page cache.
    run_as(&f, &cwd, &["prime"], "ada").ok();

    let started = Instant::now();
    let run = run_as(&f, &cwd, &["--json", "prime"], "ada");
    let elapsed = started.elapsed();
    run.ok();
    eprintln!("prime at 2,000 issues took {elapsed:?}");
    let data = run.json()["data"].clone();
    let text = data["text"].as_str().expect("text");
    assert!(
        text.chars().count() <= rbd_core::DEFAULT_PRIME_BUDGET,
        "prime at 2,000 issues is {} characters, over the {}-character budget",
        text.chars().count(),
        rbd_core::DEFAULT_PRIME_BUDGET
    );
    assert!(
        text.contains("(490 more: rbd ready)"),
        "the ready section is capped at 10 digests with a marker: {text}"
    );
    assert_eq!(
        data["counts"],
        serde_json::json!({
            "open": 2000,
            "ready": 500,
            "blocked": 1500,
            "in_progress": 0,
            "gates_pending": 0,
        })
    );
    assert_eq!(data["ready"].as_array().expect("ready").len(), 10);
    assert_eq!(data["omitted"]["ready"], 490);
    assert!(
        elapsed < Duration::from_millis(500),
        "prime took {elapsed:?}, over the 500 ms budget"
    );
}
