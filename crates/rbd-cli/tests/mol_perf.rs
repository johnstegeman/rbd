//! Step 7b budget for molecules (ADR 0018): at a 2,000-issue, 2,500-edge store
//! in a release build, `rbd mol pour` of the 12-step superpowers formula stays
//! under 1 s (a write: one per workflow run, linear in notes written, the same
//! profile as `close`), while the reads `rbd mol current` and `rbd mol show`
//! stay under 500 ms. Ignored by default; run it with `mise run perf-mol`.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{run_as, seed_scale_graph, Fixture};

/// A timestamp used for every seeded row: fixed values keep the seeded graph
/// identical on every run.
const AT: &str = "2026-01-01T00:00:00.000Z";

/// The read budget: `mol current` and `mol show` must stay under it.
const READ_BUDGET: Duration = Duration::from_millis(500);

/// The write budget: `mol pour` must stay under it (a write, one per workflow
/// run, linear in notes written).
const POUR_BUDGET: Duration = Duration::from_millis(1000);

/// A fresh local-only store (prefix `rbd`) at `ws/.rbd`; returns the fixture
/// and `ws`, the working directory the store resolves from.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    let cwd = f.path("ws");
    f.mkdir("ws").expect("create the working directory");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

/// The real superpowers workflow: 12 steps and 3 human gates.
fn superpowers_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/formulas/superpowers-workflow.formula.toml")
}

/// The store's data work tree (where `seed_scale_graph` writes).
fn data_dir(cwd: &Path) -> PathBuf {
    cwd.join(".rbd").join("data")
}

#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-mol`"]
fn perf_mol_commands_at_2000_issues_stay_within_budget() {
    let (f, cwd) = store("mol-perf");
    rbd_core::with_store_write(&data_dir(&cwd), |conn| seed_scale_graph(conn, AT))
        .expect("seed 2,000 issues and 2,500 edges");
    let file = superpowers_file();
    let file = file.to_str().expect("the fixture path is UTF-8");

    // Warm run for the pour: a dry run reads the formula and the store and
    // writes nothing, so the timed pour is the second open of the seeded store.
    run_as(
        &f,
        &cwd,
        &[
            "mol",
            "pour",
            "superpowers-workflow",
            "--file",
            file,
            "--var",
            "topic=demo",
            "--json",
            "--dry-run",
        ],
        "ada",
    )
    .ok();

    // (a) `rbd mol pour` of the 12-step formula: the root, the 12 steps, the
    // `needs` edges and the 3 gates.
    let started = Instant::now();
    let pour = run_as(
        &f,
        &cwd,
        &[
            "mol",
            "pour",
            "superpowers-workflow",
            "--file",
            file,
            "--var",
            "topic=demo",
            "--json",
        ],
        "ada",
    );
    let pour_elapsed = started.elapsed();
    pour.ok();
    let poured = pour.json();
    let root = poured["data"]["root"]
        .as_str()
        .expect("the poured root id")
        .to_string();
    assert_eq!(
        poured["data"]["steps"].as_array().expect("steps").len(),
        12,
        "the superpowers formula has 12 steps"
    );
    let pour_ms = pour_elapsed.as_millis();
    eprintln!("pour_ms={pour_ms}");

    // (b) `rbd mol current <root>`: an untimed warm read, then the timed one.
    run_as(&f, &cwd, &["mol", "current", &root, "--json"], "ada").ok();
    let started = Instant::now();
    let current = run_as(&f, &cwd, &["mol", "current", &root, "--json"], "ada");
    let current_elapsed = started.elapsed();
    current.ok();
    let frames = current.json();
    assert_eq!(
        frames["data"].as_array().expect("frames").len(),
        1,
        "one unfinished molecule"
    );
    let mol_current_ms = current_elapsed.as_millis();
    eprintln!("mol_current_ms={mol_current_ms}");

    // (c) `rbd mol show <root>`: the same warm read then the timed one.
    run_as(&f, &cwd, &["mol", "show", &root, "--json"], "ada").ok();
    let started = Instant::now();
    let show = run_as(&f, &cwd, &["mol", "show", &root, "--json"], "ada");
    let show_elapsed = started.elapsed();
    show.ok();
    let shown = show.json();
    assert_eq!(
        shown["data"]["steps"].as_array().expect("steps").len(),
        12,
        "mol show lists every step of the molecule"
    );
    let mol_show_ms = show_elapsed.as_millis();
    eprintln!("mol_show_ms={mol_show_ms}");

    assert!(
        pour_elapsed < POUR_BUDGET,
        "mol pour took {pour_elapsed:?} ({pour_ms} ms), over the 1 s pour budget"
    );
    assert!(
        current_elapsed < READ_BUDGET,
        "mol current took {current_elapsed:?} ({mol_current_ms} ms), over the 500 ms read budget"
    );
    assert!(
        show_elapsed < READ_BUDGET,
        "mol show took {show_elapsed:?} ({mol_show_ms} ms), over the 500 ms read budget"
    );
}
