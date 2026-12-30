//! CLI integration tests for the listing surface (ADR 0015): the repeatable
//! label filters and `--include-wisps` on `list` and `ready`, and the
//! `where --help` claim-actor sentence, driven through the built `rbd` binary
//! against a temporary store.

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::Value;

struct Project {
    root: PathBuf,
    dir: PathBuf,
}

impl Project {
    fn new(tag: &str) -> Project {
        let root =
            std::env::temp_dir().join(format!("rbd-cli-listing-{tag}-{}", std::process::id()));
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

    /// Run `rbd --json <args>`, expect success, and return the whole envelope.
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

    /// The `data` rows of `rbd --json <args>`.
    fn rows(&self, args: &[&str]) -> Vec<Value> {
        self.ok_json(args)["data"]
            .as_array()
            .expect("data array")
            .clone()
    }

    /// The `data` ids of `rbd --json <args>`, in order.
    fn ids(&self, args: &[&str]) -> Vec<String> {
        self.rows(args)
            .iter()
            .map(|row| row["id"].as_str().expect("row id").to_string())
            .collect()
    }

    /// Create an issue in text mode and return the id it printed.
    fn create(&self, args: &[&str]) -> String {
        let mut all = vec!["--actor", "tester", "create"];
        all.extend_from_slice(args);
        let out = self.raw(&all);
        assert!(
            out.status.success(),
            "create failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Create a wisp in text mode and return the id it printed.
    fn create_wisp(&self, args: &[&str]) -> String {
        let mut all = vec!["--actor", "tester", "wisp", "create"];
        all.extend_from_slice(args);
        let out = self.raw(&all);
        assert!(
            out.status.success(),
            "wisp create failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

#[test]
fn list_and_ready_take_label_filters_and_include_wisps() {
    let project = Project::new("filters");
    let x = project.create(&["Labelled x", "--label", "x"]);
    let y = project.create(&["Labelled y", "--label", "y"]);
    let wisp = project.create_wisp(&["Scratch x", "--label", "x"]);

    // `--label` is repeatable (AND) and a comma inside one value joins it.
    assert_eq!(
        project.ids(&["list", "--label", "x", "--label", "y"]),
        Vec::<String>::new()
    );
    assert_eq!(
        project.ids(&["list", "--label", "x,y"]),
        Vec::<String>::new()
    );
    assert_eq!(project.ids(&["list", "--label", "x"]), vec![x.clone()]);

    // `--label-any` is OR; wisps stay out unless asked for.
    assert_eq!(
        sorted(project.ids(&["list", "--label-any", "x,y"])),
        sorted(vec![x.clone(), y.clone()])
    );
    // Both together: all of `--label` and any of `--label-any`.
    assert_eq!(
        project.ids(&["list", "--label", "x", "--label-any", "y"]),
        Vec::<String>::new()
    );
    // Whitespace around a comma is a literal, never trimmed: `--label-any
    // "x, y"` is `x` or ` y`, so only the x-labelled issue matches (a trimmed
    // piece would also match the y-labelled one), and `--label " x"` matches
    // nothing.
    assert_eq!(
        project.ids(&["list", "--label-any", "x, y"]),
        vec![x.clone()]
    );
    assert_eq!(
        project.ids(&["list", "--label", " x"]),
        Vec::<String>::new()
    );

    // Default listings stay wisp-free.
    assert_eq!(
        sorted(project.ids(&["list"])),
        sorted(vec![x.clone(), y.clone()])
    );

    // `ready` takes the same flags; `--include-wisps` adds the open wisp.
    assert_eq!(project.ids(&["ready", "--label-any", "x"]), vec![x.clone()]);
    let ready = project.rows(&["ready", "--label-any", "x", "--include-wisps"]);
    let ready_ids: Vec<String> = ready
        .iter()
        .map(|row| row["id"].as_str().expect("row id").to_string())
        .collect();
    assert_eq!(sorted(ready_ids), sorted(vec![x.clone(), wisp.clone()]));

    // The wisp row is marked and carries no parent or blockers; the issue row
    // omits `wisp` altogether.
    let wisp_row = ready
        .iter()
        .find(|row| row["id"] == wisp.as_str())
        .expect("wisp row in ready");
    assert_eq!(wisp_row["wisp"], true, "{wisp_row}");
    assert!(wisp_row["parent"].is_null(), "{wisp_row}");
    assert_eq!(wisp_row["blocked_by"], serde_json::json!([]), "{wisp_row}");
    let issue_row = ready
        .iter()
        .find(|row| row["id"] == x.as_str())
        .expect("issue row in ready");
    assert!(issue_row.get("wisp").is_none(), "{issue_row}");

    // The hidden alias is accepted and merges the wisp the same way.
    assert_eq!(
        sorted(project.ids(&["list", "--include-ephemeral"])),
        sorted(vec![x.clone(), y.clone(), wisp.clone()])
    );
    assert_eq!(
        sorted(project.ids(&["list", "--include-wisps"])),
        sorted(vec![x, y, wisp])
    );
}

#[test]
fn an_empty_label_is_a_usage_error() {
    let project = Project::new("empty-label");
    let cases: &[&[&str]] = &[
        &["list", "--label", ""],
        &["list", "--label-any", "a,"],
        &["list", "--label", "   "],
        &["ready", "--label-any", "a,,b"],
    ];
    for args in cases {
        let mut all: Vec<&str> = vec!["--json"];
        all.extend_from_slice(args);
        let bad = project.raw(&all);
        let stdout = String::from_utf8_lossy(&bad.stdout).to_string();
        assert_eq!(
            bad.status.code(),
            Some(2),
            "rbd {args:?} should exit 2: stdout={stdout} stderr={}",
            String::from_utf8_lossy(&bad.stderr)
        );
        let envelope: Value = serde_json::from_str(&stdout)
            .unwrap_or_else(|err| panic!("invalid JSON from rbd {args:?}: {err}: {stdout}"));
        let err = envelope["error"].clone();
        assert_eq!(err["code"], "usage", "rbd {args:?}: {err}");
        assert_eq!(err["message"], "label must not be empty", "rbd {args:?}");
    }
}

#[test]
fn where_help_carries_the_claim_actor_sentence() {
    let project = Project::new("where-help");
    let help = project.raw(&["where", "--help"]);
    assert!(
        help.status.success(),
        "where --help failed: {}",
        String::from_utf8_lossy(&help.stderr)
    );
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(
        help_out.contains("Claim refuses an unknown actor while other writes accept one"),
        "where --help text: {help_out}"
    );

    // The sentence stays out of the top-level help: only `where --help`
    // carries it.
    let top = project.raw(&["--help"]);
    assert!(
        top.status.success(),
        "rbd --help failed: {}",
        String::from_utf8_lossy(&top.stderr)
    );
    let top_out = String::from_utf8_lossy(&top.stdout);
    assert!(
        !top_out.contains("Claim refuses"),
        "rbd --help text: {top_out}"
    );

    let plain = project.raw(&["where"]);
    assert!(
        plain.status.success(),
        "where failed: {}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let plain_out = String::from_utf8_lossy(&plain.stdout);
    assert!(
        !plain_out.contains("Claim refuses"),
        "where text: {plain_out}"
    );
}

/// `--exclude-molecule-steps` (ADR 0022) drops the direct children of a
/// molecule root from `list` and `ready`, keeps the root, a child of a step and
/// a child of a plain issue, keeps wisps with `--include-wisps`, leaves
/// `blocked` alone, and is exit 2 with `ready --mol`.
#[test]
fn exclude_molecule_steps_drops_molecule_steps() {
    let project = Project::new("exclude-steps");
    let root = project.create(&["superpowers-workflow", "--type", "molecule"]);
    let step = project.create(&["Step one", "--parent", &root]);
    let nested = project.create(&["Child of a step", "--parent", &step]);
    let plain = project.create(&["Plain work"]);
    let child = project.create(&["Child of a plain issue", "--parent", &plain]);
    let wisp = project.create_wisp(&["Scratch"]);
    // The plain issue is blocked by the step: an excluded step still blocks.
    let blocked_plain = project.create(&["Blocked by a step"]);
    let out = project.raw(&[
        "--actor",
        "tester",
        "dep",
        "add",
        &step,
        "blocks",
        &blocked_plain,
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Without the flag the step is in both listings (the blocked issue is not
    // ready).
    assert!(project.ids(&["list"]).contains(&step));
    assert!(project.ids(&["ready"]).contains(&step));

    // With the flag the step drops out of both; the root, the step's own child,
    // the plain issue with its child stay, and the blocked issue stays out of
    // `ready`.
    let list = sorted(project.ids(&["list", "--exclude-molecule-steps"]));
    assert_eq!(
        list,
        sorted(vec![
            root.clone(),
            nested.clone(),
            plain.clone(),
            child.clone(),
            blocked_plain.clone(),
        ])
    );
    assert_eq!(
        sorted(project.ids(&["ready", "--exclude-molecule-steps"])),
        sorted(vec![nested.clone(), plain.clone(), child.clone()])
    );

    // `list --type molecule` still returns the root.
    assert_eq!(
        project.ids(&["list", "--type", "molecule", "--exclude-molecule-steps"]),
        vec![root.clone()]
    );

    // The wisp is unaffected by the flag.
    let with_wisp = sorted(project.ids(&["list", "--include-wisps", "--exclude-molecule-steps"]));
    assert!(with_wisp.contains(&wisp));
    assert!(!with_wisp.contains(&step));

    // `blocked` is unchanged and still names the excluded step.
    let blocked = project.rows(&["blocked"]);
    let entry = blocked
        .iter()
        .find(|row| row["id"] == blocked_plain.as_str())
        .expect("the blocked issue is listed");
    assert_eq!(entry["blocked_by"], serde_json::json!([step]));

    // `ready --mol` with the flag is a usage error (exit 2).
    for args in [
        vec![
            "--json",
            "ready",
            "--mol",
            &root,
            "--exclude-molecule-steps",
        ],
        vec![
            "--json",
            "ready",
            "--mol",
            "wrong",
            "--exclude-molecule-steps",
        ],
    ] {
        let bad = project.raw(&args);
        let stdout = String::from_utf8_lossy(&bad.stdout).to_string();
        assert_eq!(
            bad.status.code(),
            Some(2),
            "rbd {args:?}: stdout={stdout} stderr={}",
            String::from_utf8_lossy(&bad.stderr)
        );
        let envelope: Value = serde_json::from_str(&stdout)
            .unwrap_or_else(|err| panic!("invalid JSON from rbd {args:?}: {err}: {stdout}"));
        let err = envelope["error"].clone();
        assert_eq!(err["code"], "usage", "rbd {args:?}: {err}");
        assert_eq!(
            err["message"], "--exclude-molecule-steps cannot be combined with --mol",
            "rbd {args:?}"
        );
    }
}
