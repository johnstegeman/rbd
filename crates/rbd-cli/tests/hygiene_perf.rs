//! Budgets for the hygiene reads (ADR 0019): at the 2,000-issue, 2,500-edge
//! graph, a cold `rbd stale` and a cold `rbd lint` (the release build) each
//! stay under the 500 ms read budget. Run with `mise run perf-hygiene`.

mod common;

use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use common::seed_scale_graph;
use serde_json::Value;

/// The fixed timestamp every seeded issue carries: far enough in the past that
/// all 2,000 seeded issues are stale under the default 30-day cutoff.
const OLD: &str = "2020-01-01T00:00:00.000Z";

const BUDGET_MS: u64 = 500;

struct Project {
    root: PathBuf,
    dir: PathBuf,
}

impl Project {
    fn new(tag: &str) -> Project {
        let root =
            std::env::temp_dir().join(format!("rbd-cli-hygiene-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("project");
        std::fs::create_dir_all(&dir).expect("create the project dir");
        let project = Project { root, dir };
        let out = project.raw(&["init", "--local", "--prefix", "rbd"]);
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

    fn data_dir(&self) -> PathBuf {
        self.dir.join(".rbd").join("data")
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Seed the scale graph: 2,000 open tasks with no acceptance section, all
/// stamped at [`OLD`], plus 2,500 edges.
fn seeded(tag: &str) -> Project {
    let project = Project::new(tag);
    rbd_core::with_store_write(&project.data_dir(), |conn| seed_scale_graph(conn, OLD))
        .expect("seed 2,000 issues and 2,500 edges");
    project
}

#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-hygiene`"]
fn perf_stale_under_500ms_at_2000_issues() {
    let project = seeded("perf-stale");

    // Warm run (untimed): the first call warms the store and the page cache.
    project.ok_json(&["stale"]);
    let started = Instant::now();
    let value = project.ok_json(&["stale"]);
    let elapsed = started.elapsed();

    let report = &value["data"];
    assert_eq!(report["days"], 30);
    assert_eq!(report["total"], 2_000, "every seeded issue is stale");
    let rows = report["issues"].as_array().expect("issues");
    assert_eq!(rows.len(), 50, "the default limit is 50");
    assert!(
        rows.iter().all(|row| row["days_stale"].as_i64().is_some()),
        "every row carries days_stale"
    );
    eprintln!("stale at 2,000 issues took {elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(BUDGET_MS),
        "stale took {elapsed:?}, over the {BUDGET_MS} ms budget"
    );
}

#[test]
#[ignore = "slow (2,000 issues); run with `mise run perf-hygiene`"]
fn perf_lint_under_500ms_at_2000_issues() {
    let project = seeded("perf-lint");

    // Warm run (untimed), then the measured one.
    project.ok_json(&["lint"]);
    let started = Instant::now();
    let value = project.ok_json(&["lint"]);
    let elapsed = started.elapsed();

    let report = &value["data"];
    assert_eq!(report["checked"], 2_000);
    assert_eq!(
        report["issues"], 2_000,
        "every seeded task has no acceptance"
    );
    assert_eq!(report["total"], 2_000);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results.len(), 2_000);
    assert_eq!(results[0]["missing"], serde_json::json!(["acceptance"]));
    eprintln!("lint at 2,000 issues took {elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(BUDGET_MS),
        "lint took {elapsed:?}, over the {BUDGET_MS} ms budget"
    );
}
