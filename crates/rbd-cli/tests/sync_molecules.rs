//! Two-clone sync with molecules (spec: molecules-and-formulas, "Sync" /
//! ruling 6): the `--unique-label` pour guard is per store only, so two clones
//! pouring the same formula with the same label both keep a molecule, because
//! the root ids are minted per store from the title, the creation time and a
//! nonce. After both clones sync, both molecules exist in both stores, the
//! sync validation accepts the store, and `rbd mol current` with no root is
//! exit 6 (`validation`) listing both roots as candidates.

mod common;

use common::{ok_json, run_as, sync_ok, two_clones, Fixture, Run, ACTOR_A, ACTOR_B};

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rbd_core::{read_conflicts, validate_store, with_store_write, ConflictRecord};
use serde_json::{json, Value};

/// The real superpowers workflow: 12 steps and 3 human gates.
fn superpowers_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/formulas/superpowers-workflow.formula.toml")
}

/// The records the section 4 validation appends for the store at `store` (the
/// `.rbd` directory), run the way `rbd sync` runs it inside one write
/// transaction with `prefix` (the store's own prefix).
fn validate(store: &Path, prefix: &str) -> Vec<ConflictRecord> {
    let data = store.join("data");
    with_store_write(&data, |conn| {
        validate_store(
            conn,
            &data,
            prefix,
            ACTOR_A,
            "2026-12-30T12:00:00.000Z",
            &BTreeSet::new(),
        )
    })
    .expect("run the validation")
}

/// Pour the superpowers workflow in `cwd` as `actor` with the shared
/// `--unique-label ws:k` and return the poured root id.
fn pour(f: &Fixture, cwd: &Path, actor: &str) -> String {
    let file = superpowers_file();
    let run = run_as(
        f,
        cwd,
        &[
            "--json",
            "mol",
            "pour",
            "superpowers-workflow",
            "--file",
            file.to_str().expect("the fixture path is UTF-8"),
            "--var",
            "topic=two-clone sync",
            "--unique-label",
            "ws:k",
        ],
        actor,
    );
    run.ok();
    run.json()["data"]["root"]
        .as_str()
        .expect("the poured root id")
        .to_string()
}

/// The `error.details.candidates` array of a failed `mol current --json`.
fn candidates(run: &Run) -> Vec<Value> {
    run.json()["error"]["details"]["candidates"]
        .as_array()
        .unwrap_or_else(|| panic!("no candidates in the error: {:?}", run.stdout))
        .clone()
}

#[test]
fn both_clones_pour_the_same_formula_and_both_molecules_survive_sync() {
    let f = Fixture::new("sync-molecules").expect("fixture");
    let c = two_clones(&f, "sync-molecules");

    // Both clones pour the same formula with the same variables and the same
    // `--unique-label`: the guard is per store, so both pours succeed, and the
    // ids differ because each root id is minted per store.
    let root_a = pour(&f, &c.a, ACTOR_A);
    let root_b = pour(&f, &c.b, ACTOR_B);
    assert_ne!(
        root_a, root_b,
        "the root ids are minted per store: A {root_a}, B {root_b}"
    );

    // Each clone holds only its own molecule before the sync: 12 steps and 3
    // pending gates, with the `--unique-label` label on the root.
    for (name, cwd, root) in [("A", &c.a, &root_a), ("B", &c.b, &root_b)] {
        let shown = ok_json(&f, cwd, &["mol", "show", root]);
        assert_eq!(shown["data"]["root"]["id"], root.as_str(), "{name}");
        let steps = shown["data"]["steps"].as_array().expect("steps");
        assert_eq!(steps.len(), 12, "{name}: the fixture has 12 steps");
        assert_eq!(
            shown["data"]["progress"],
            json!({"done": 0, "total": 12}),
            "{name}"
        );
        let root_issue = ok_json(&f, cwd, &["show", root]);
        let labels = root_issue["data"]["labels"].as_array().expect("labels");
        assert!(
            labels.iter().any(|label| label == "ws:k"),
            "{name}: the root carries ws:k: {labels:?}"
        );
    }

    // Neither clone knows the other's molecule before the sync: the other root
    // is not in the store (exit 3), and `mol current` has exactly one frame.
    for (name, cwd, own, other) in [("A", &c.a, &root_a, &root_b), ("B", &c.b, &root_b, &root_a)] {
        let missing = run_as(&f, cwd, &["--json", "mol", "show", other], ACTOR_A);
        missing.failed(3);
        assert_eq!(
            missing.json()["error"]["code"],
            "not_found",
            "{name}: the other clone's molecule is not in this store: {:?}",
            missing.stdout
        );
        let frames = ok_json(&f, cwd, &["mol", "current"]);
        let frames = frames["data"].as_array().expect("frames");
        assert_eq!(
            frames.len(),
            1,
            "{name}: one unfinished molecule: {frames:?}"
        );
        assert_eq!(frames[0]["molecule_id"], own.as_str(), "{name}");
    }

    // B publishes its molecule; A merges B's molecule through the driver and
    // publishes the merge; B catches up.
    sync_ok(&f, &c.b, ACTOR_B);
    let merged = run_as(&f, &c.a, &["--json", "sync"], ACTOR_A);
    merged.ok();
    let summary = merged.json();
    assert_eq!(
        summary["data"]["merged"], 0,
        "two distinct molecules are no driver conflict: {summary}"
    );
    assert_eq!(
        summary["data"]["fixes"], 0,
        "validation fixes nothing: {summary}"
    );
    sync_ok(&f, &c.b, ACTOR_B);
    c.assert_converged(&f, "two clones poured the same formula");

    // Both molecules exist in both clones, whole: every step, every `needs`
    // link and every human gate survives the sync.
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        for root in [&root_a, &root_b] {
            let shown = ok_json(&f, cwd, &["mol", "show", root]);
            assert_eq!(shown["data"]["root"]["id"], root.as_str(), "{name}");
            assert_eq!(shown["data"]["root"]["type"], "molecule", "{name}: {root}");
            assert_eq!(
                shown["data"]["root"]["title"], "superpowers-workflow",
                "{name}: the root title is the formula name"
            );
            let steps = shown["data"]["steps"].as_array().expect("steps");
            assert_eq!(
                steps.len(),
                12,
                "{name}: all 12 steps of {root} survive the sync: {steps:?}"
            );
            for (index, step) in steps.iter().enumerate() {
                assert_eq!(
                    step["id"],
                    format!("{root}.{}", index + 1).as_str(),
                    "{name}: steps stay in dotted order"
                );
            }
            assert_eq!(
                steps[1]["needs"],
                json!(["explore"]),
                "{name}: the BLOCKS edge conversation needs explore survives"
            );
            assert_eq!(
                steps[4]["needs"],
                json!(["design-approved"]),
                "{name}: the BLOCKS edge write-spec needs design-approved survives"
            );
            let gated: Vec<&Value> = steps
                .iter()
                .filter(|step| !step["gate"].is_null())
                .collect();
            assert_eq!(
                gated.len(),
                3,
                "{name}: the three human gates of {root} survive: {steps:?}"
            );
            let gated_ids: Vec<&str> = gated
                .iter()
                .map(|step| step["id"].as_str().expect("a step id"))
                .collect();
            let expected: Vec<String> = [4, 7, 11]
                .iter()
                .map(|number| format!("{root}.{number}"))
                .collect();
            assert_eq!(
                gated_ids, expected,
                "{name}: the gates sit on design-approved, spec-approved and \
                 smoke-test-approved: {steps:?}"
            );
            for step in gated {
                assert_eq!(step["gate"]["state"], "pending", "{name}: {step}");
            }
            assert_eq!(
                shown["data"]["progress"],
                json!({"done": 0, "total": 12}),
                "{name}: {root}"
            );
        }
    }

    // The section 4 validation accepts both stores and appends no record, and
    // neither clone recorded a merge conflict.
    for (name, store) in [("A", &c.store_a), ("B", &c.store_b)] {
        let records = validate(store, "rbd");
        assert!(
            records.is_empty(),
            "{name}: validation accepts the store with two molecules: {records:?}"
        );
        let conflicts = read_conflicts(store).expect("the conflict records");
        assert!(
            conflicts.is_empty(),
            "{name}: two molecules are no conflict: {conflicts:?}"
        );
    }

    // `mol current` with no root is ambiguous in both clones: exit 6 with both
    // roots as candidates, sorted by root id, each with its title, status and
    // progress.
    let mut expected_roots = [root_a.clone(), root_b.clone()];
    expected_roots.sort();
    for (name, cwd) in [("A", &c.a), ("B", &c.b)] {
        let run = run_as(&f, cwd, &["--json", "mol", "current"], ACTOR_A);
        run.failed(6);
        let body = run.json();
        assert_eq!(body["error"]["code"], "validation", "{name}: {body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .expect("a message")
                .contains(&root_a),
            "{name}: the message names both roots: {body}"
        );
        assert!(
            body["error"]["message"]
                .as_str()
                .expect("a message")
                .contains(&root_b),
            "{name}: the message names both roots: {body}"
        );
        let listed = candidates(&run);
        assert_eq!(listed.len(), 2, "{name}: two candidates: {listed:?}");
        let roots: Vec<&str> = listed
            .iter()
            .map(|candidate| candidate["root"].as_str().expect("a candidate root"))
            .collect();
        let expected: Vec<&str> = expected_roots.iter().map(String::as_str).collect();
        assert_eq!(
            roots, expected,
            "{name}: the candidates are sorted by root id"
        );
        for candidate in &listed {
            assert_eq!(
                candidate["title"], "superpowers-workflow",
                "{name}: {candidate}"
            );
            assert_eq!(candidate["status"], "open", "{name}: {candidate}");
            assert_eq!(
                candidate["progress"],
                json!({"done": 0, "total": 12}),
                "{name}: {candidate}"
            );
        }

        // With a root named, `mol current` answers for that molecule.
        for root in [&root_a, &root_b] {
            let body = ok_json(&f, cwd, &["mol", "current", root]);
            let frames = body["data"].as_array().expect("frames");
            assert_eq!(frames.len(), 1, "{name}: {body}");
            let frame = &frames[0];
            assert_eq!(frame["molecule_id"], root.as_str(), "{name}");
            assert_eq!(frame["molecule_title"], "superpowers-workflow", "{name}");
            assert_eq!(frame["completed"], 0, "{name}");
            assert_eq!(frame["total"], 12, "{name}");
            assert_eq!(
                frame["current_step"]["id"],
                format!("{root}.1").as_str(),
                "{name}: explore is the ready current step of {root}"
            );
            let steps = frame["steps"].as_array().expect("steps");
            assert_eq!(steps.len(), 12, "{name}: {root}");
            assert_eq!(steps[0]["issue"]["id"], format!("{root}.1"), "{name}");
            assert_eq!(steps[0]["status"], "ready", "{name}");
            assert_eq!(steps[1]["status"], "blocked", "{name}");
        }
    }
}
