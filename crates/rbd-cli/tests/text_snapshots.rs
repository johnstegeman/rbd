//! Plain-text snapshots of `show`, `show --comments`, `comment list`, `list`,
//! `ready`, `ready --mol` and `blocked`
//! (`docs/superpowers/specs/2026-12-31-text-output-design.md` section 7),
//! produced through the built binary with stdout piped and compared after
//! normalising the store's temp path, the generated ids and the run's
//! timestamps. A styled `show` and `list` run pins the glyphs and SGR bytes.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

/// The body of issue A: bullets, a heading and inline code, so the piped
/// snapshot pins that none of them is transformed.
const DESCRIPTION: &str =
    "Some intro\n\n- first bullet\n- second bullet\n\n# Heading\n\nInline `code` here.";

/// The two-step formula poured for the `ready --mol` and molecule rows: step
/// one is ready, step two waits on it.
const FORMULA: &str = r#"
formula = "demo"

[[steps]]
id = "a"
title = "First step"

[[steps]]
id = "b"
title = "Second step"
needs = ["a"]
"#;

/// The `Project` fixture of `crates/rbd-cli/tests/issues.rs`: a temporary
/// store created by `rbd init --local`, driven through one directory.
struct Project {
    root: PathBuf,
    dir: PathBuf,
}

impl Project {
    fn new(tag: &str) -> Project {
        let root = std::env::temp_dir().join(format!("rbd-cli-text-{tag}-{}", std::process::id()));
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
            .env_remove("RBD_ACTOR")
            .env_remove("NO_COLOR")
            .env_remove("CLICOLOR")
            .env_remove("CLICOLOR_FORCE")
            .env_remove("TERM");
        command.output().expect("run rbd")
    }

    /// Run one command and return its stdout, asserting it succeeded.
    fn run(&self, args: &[&str]) -> String {
        let out = self.raw(args);
        assert!(
            out.status.success(),
            "rbd {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("UTF-8 stdout")
    }

    /// Run one command with `--json` and return the parsed envelope.
    fn json(&self, args: &[&str]) -> Value {
        let mut all: Vec<&str> = vec!["--json"];
        all.extend_from_slice(args);
        let stdout = self.run(&all);
        serde_json::from_str(&stdout)
            .unwrap_or_else(|err| panic!("invalid JSON from rbd {args:?}: {err}: {stdout}"))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The seeded store and the values that vary between runs.
struct Seeded {
    project: Project,
    a: String,
    b: String,
    c: String,
    d: String,
    wisp: String,
    mol: String,
    gate: String,
    created_at: String,
    updated_at: String,
    comment: String,
    comment_created_at: String,
    b_created_at: String,
    b_updated_at: String,
}

impl Seeded {
    /// One fixed store: issue A with every optional field, B blocked by A,
    /// C a child of A, a pending gate on B and a comment on A.
    fn new(tag: &str) -> Seeded {
        let project = Project::new(tag);
        let a = project
            .run(&[
                "--actor",
                "ada",
                "create",
                "Fix the thing",
                "--type",
                "bug",
                "-p",
                "2",
                "-d",
                DESCRIPTION,
                "--design",
                "Design notes",
                "--notes",
                "Some notes",
                "--acceptance",
                "It works",
                "--label",
                "alpha",
                "--label",
                "beta",
                "--external-ref",
                "https://example.test/1",
                "--set-metadata",
                "k=v",
            ])
            .trim()
            .to_string();
        let b = project
            .run(&["--actor", "grace", "create", "Depends on the fix"])
            .trim()
            .to_string();
        let c = project
            .run(&["--actor", "ada", "create", "Child task", "--parent", &a])
            .trim()
            .to_string();
        project.run(&["--actor", "ada", "dep", "add", &a, "blocks", &b]);
        let gate = project
            .run(&["--actor", "grace", "gate", "add", &b, "--reason", "review"])
            .trim()
            .to_string();
        let comment = project
            .run(&["--actor", "ada", "comment", "add", &a, "first comment"])
            .trim()
            .to_string();
        // A closed issue, a wisp and a poured molecule, for the list rows.
        let d = project
            .run(&["--actor", "ada", "create", "Done already"])
            .trim()
            .to_string();
        // An assignee on D, so the list rows pin the `@assignee` field too.
        project.run(&["--actor", "ada", "update", &d, "--assignee", "ada"]);
        project.run(&["--actor", "ada", "close", &d, "--reason", "done"]);
        let wisp = project
            .run(&["--actor", "ada", "wisp", "create", "Scratch idea"])
            .trim()
            .to_string();
        let formula = project.root.join("demo.formula.toml");
        std::fs::write(&formula, FORMULA).expect("write the formula");
        let poured = project.json(&[
            "--actor",
            "ada",
            "mol",
            "pour",
            "demo",
            "--file",
            formula.to_str().expect("formula path is UTF-8"),
        ]);
        let mol = poured["data"]["root"]
            .as_str()
            .expect("molecule root id")
            .to_string();

        // Two memories with fixed timestamps, so `memories` order (newest
        // `updated_at` first, then key) is the same on every run.
        let memories = project.dir.join(".rbd").join("data");
        rbd_core::with_store_write(&memories, |conn| {
            rbd_core::remember(
                conn,
                "The store lives in .rbd.",
                Some("alpha-fact"),
                "2026-01-01T00:00:01.000Z",
            )?;
            rbd_core::remember(
                conn,
                "Keep tests fast.",
                Some("zebra-notes"),
                "2026-01-01T00:00:02.000Z",
            )?;
            Ok(())
        })
        .expect("seed the memories");
        let shown = project.json(&["show", &a, "--comments"]);
        let data = &shown["data"];
        // B has its own timestamps, printed by `show B`.
        let shown_b = project.json(&["show", &b]);
        let data_b = &shown_b["data"];
        Seeded {
            created_at: data["created_at"].as_str().expect("created_at").to_string(),
            updated_at: data["updated_at"].as_str().expect("updated_at").to_string(),
            comment_created_at: data["comments"][0]["created_at"]
                .as_str()
                .expect("comment created_at")
                .to_string(),
            b_created_at: data_b["created_at"]
                .as_str()
                .expect("b created_at")
                .to_string(),
            b_updated_at: data_b["updated_at"]
                .as_str()
                .expect("b updated_at")
                .to_string(),
            project,
            a,
            b,
            c,
            d,
            wisp,
            mol,
            gate,
            comment,
        }
    }

    /// What the run-specific strings are rewritten to before comparing,
    /// longest first so a child id (`<parent>.1`) is never cut in half.
    fn normalise(&self) -> Vec<(String, String)> {
        let mut pairs = vec![
            (
                self.project.root.display().to_string(),
                "<STORE>".to_string(),
            ),
            (self.a.clone(), "<A>".to_string()),
            (self.b.clone(), "<B>".to_string()),
            (self.c.clone(), "<C>".to_string()),
            (self.gate.clone(), "<GATE>".to_string()),
            (self.comment.clone(), "<COMMENT>".to_string()),
            (self.d.clone(), "<D>".to_string()),
            (self.wisp.clone(), "<W>".to_string()),
            (self.mol.clone(), "<MOL>".to_string()),
            (self.created_at.clone(), "@created_at@".to_string()),
            (self.updated_at.clone(), "@updated_at@".to_string()),
            (
                self.comment_created_at.clone(),
                "@comment_created_at@".to_string(),
            ),
            (self.b_created_at.clone(), "@b_created_at@".to_string()),
            (self.b_updated_at.clone(), "@b_updated_at@".to_string()),
        ];
        pairs.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
        pairs
    }
}

/// Compare `actual` with `tests/golden/text/<name>`, or rewrite the golden
/// when `RBD_BLESS_GOLDEN` is set.
///
/// `pins` names the placeholders this snapshot's normalisation must actually
/// have produced: a replacement that never fired (the command stopped printing
/// that id or timestamp) fails here instead of letting a golden pass without
/// the datum. The remaining placeholders are legitimately absent from a given
/// snapshot: `stats`, `doctor` and `memories` print no run-specific string at
/// all, `comment_list` carries only the comment stamp, `ready_mol` only the
/// molecule id, and each `show` prints only the ids it links to.
fn snapshot(name: &str, actual: &str, normalise: &[(String, String)], pins: &[&str]) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden/text")
        .join(name);
    let mut text = actual.to_string();
    for (from, to) in normalise {
        text = text.replace(from.as_str(), to.as_str());
    }
    for pin in pins {
        assert!(
            text.contains(pin),
            "snapshot {name} is missing {pin}: the command no longer prints the datum it \
             stands for (a normalise replacement that never fired)"
        );
    }
    if std::env::var_os("RBD_BLESS_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &text).unwrap();
        return;
    }
    let golden = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    assert_eq!(text, golden, "snapshot {name} differs");
}

#[test]
fn show_snapshot() {
    let seeded = Seeded::new("show");
    let actual = seeded.project.run(&["show", &seeded.a]);
    snapshot(
        "show.txt",
        &actual,
        &seeded.normalise(),
        &["<A>", "<B>", "<C>", "@created_at@", "@updated_at@"],
    );
}

#[test]
fn show_comments_snapshot() {
    let seeded = Seeded::new("show-comments");
    let actual = seeded.project.run(&["show", &seeded.a, "--comments"]);
    snapshot(
        "show_comments.txt",
        &actual,
        &seeded.normalise(),
        &[
            "<A>",
            "<B>",
            "<C>",
            "@created_at@",
            "@updated_at@",
            "@comment_created_at@",
        ],
    );
}

#[test]
fn comment_list_snapshot() {
    let seeded = Seeded::new("comment-list");
    let actual = seeded.project.run(&["comment", "list", &seeded.a]);
    snapshot(
        "comment_list.txt",
        &actual,
        &seeded.normalise(),
        &["@comment_created_at@"],
    );
}

/// `--color=always` on a pipe: glyphs and SGR bytes, no wrapping and no
/// markdown (a test cannot make stdout a terminal).
#[test]
fn show_styled_snapshot() {
    let seeded = Seeded::new("show-styled");
    let actual = seeded.project.run(&["--color=always", "show", &seeded.a]);
    snapshot(
        "show_styled.txt",
        &actual,
        &seeded.normalise(),
        &["<A>", "<B>", "<C>", "@created_at@", "@updated_at@"],
    );
}

/// Issue B: blocked by A and held by a pending gate, so the snapshot pins the
/// ` · GATED` badge and a pending gate row through the built binary.
#[test]
fn show_gated_issue_snapshot() {
    let seeded = Seeded::new("show-gated");
    let actual = seeded.project.run(&["show", &seeded.b, "--comments"]);
    snapshot(
        "show_gate.txt",
        &actual,
        &seeded.normalise(),
        &["<A>", "<B>", "<GATE>", "@b_created_at@"],
    );
}

/// The piped list rows: A with labels, B blocked and gated, C, the closed D,
/// the wisp and the molecule's root and steps.
#[test]
fn list_snapshot() {
    let seeded = Seeded::new("list");
    let actual = seeded.project.run(&["list", "--all", "--include-wisps"]);
    snapshot(
        "list.txt",
        &actual,
        &seeded.normalise(),
        &["<A>", "<B>", "<C>", "<D>", "<W>", "<MOL>"],
    );
}

/// The piped ready rows: the ready issues and the molecule's first step.
#[test]
fn ready_snapshot() {
    let seeded = Seeded::new("ready");
    let actual = seeded.project.run(&["ready"]);
    snapshot(
        "ready.txt",
        &actual,
        &seeded.normalise(),
        &["<A>", "<C>", "<MOL>"],
    );
}

/// `ready --mol`: the molecule header line above its ready steps.
#[test]
fn ready_mol_snapshot() {
    let seeded = Seeded::new("ready-mol");
    let actual = seeded.project.run(&["ready", "--mol", &seeded.mol]);
    snapshot("ready_mol.txt", &actual, &seeded.normalise(), &["<MOL>"]);
}

/// The piped blocked rows with their reasons: B (a blocker and a gate, so
/// `gated`) and the molecule's second step (a blocker, so `blocked`).
#[test]
fn blocked_snapshot() {
    let seeded = Seeded::new("blocked");
    let actual = seeded.project.run(&["blocked"]);
    snapshot(
        "blocked.txt",
        &actual,
        &seeded.normalise(),
        &["<A>", "<B>", "<GATE>", "<MOL>"],
    );
}

/// `--color=always` on a pipe: the glyphs and SGR bytes of one list row set
/// (no wrapping: a test cannot make stdout a terminal).
#[test]
fn list_styled_snapshot() {
    let seeded = Seeded::new("list-styled");
    let actual = seeded
        .project
        .run(&["--color=always", "list", "--all", "--include-wisps"]);
    snapshot(
        "list_styled.txt",
        &actual,
        &seeded.normalise(),
        &["<A>", "<B>", "<C>", "<D>", "<W>", "<MOL>"],
    );
}

/// The piped `memories` lines: one `key: first line` line per memory, newest
/// `updated_at` first.
#[test]
fn memories_snapshot() {
    let seeded = Seeded::new("memories");
    let actual = seeded.project.run(&["memories"]);
    snapshot("memories.txt", &actual, &seeded.normalise(), &[]);
}

/// The piped `doctor` report on the seeded store: one plain check line per
/// check, in report order, then the summary line.
#[test]
fn doctor_snapshot() {
    let seeded = Seeded::new("doctor");
    let actual = seeded.project.run(&["doctor"]);
    snapshot("doctor.txt", &actual, &seeded.normalise(), &[]);
}

/// The piped `stats` lines: today's one `key: value` line per top-level field.
#[test]
fn stats_snapshot() {
    let seeded = Seeded::new("stats");
    let actual = seeded.project.run(&["stats"]);
    snapshot("stats.txt", &actual, &seeded.normalise(), &[]);
}
