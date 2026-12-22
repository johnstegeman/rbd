//! `rbd init` scenarios (docs/design/store-resolution-tests.md section 6) and
//! the review-focus tests owned by this step.
//!
//! Covered here: I1-I8, I15, I16, I21-I31 (remote handling is a later step),
//! I23 and I24 (leftover staging, a failing init, a lost rename), I25 (the
//! deterministic root commit, two independent inits and a hostile user git
//! config), I26, I27, T2 and T4, plus an explicit prefix longer than 8
//! characters and staging cleanup that touches only `<store name>.tmp-*`.

mod common;

use common::*;

use std::path::Path;
use std::process::{Output, Stdio};

use rbd_core::{canonicalize, Config};

/// The literal deterministic root commit hash (ADR 0004, decision 5).
///
/// Read once from `git rev-parse HEAD` of a store created by `rbd init` and
/// pinned here: fixed author and committer `rbd <rbd@localhost>`, fixed date
/// `1970-01-01T00:00:00Z` (`0 +0000`), fixed message `rbd: initialize data
/// store`, no parent, and exactly two files (`data/.gitignore` and
/// `data/.gitattributes`), isolated from user git config. Two independent
/// inits, and an init under a hostile user config, must produce this exact
/// hash. Changing it is a deliberate change to the on-disk store format.
const ROOT_COMMIT: &str = "59bb99ddd47de9fd0a137bc178c624e1409b9e22";

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn from_output(output: Output) -> Run {
        Run {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        }
    }

    fn ok(&self) -> &Run {
        assert_eq!(
            self.code, 0,
            "expected exit 0, got {}\nstdout: {:?}\nstderr: {:?}",
            self.code, self.stdout, self.stderr
        );
        self
    }

    fn failed(&self, code: i32) -> &Run {
        assert_eq!(
            self.code, code,
            "expected exit {code}, got {}\nstdout: {:?}\nstderr: {:?}",
            self.code, self.stdout, self.stderr
        );
        self
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|err| {
            panic!(
                "stdout is not JSON ({err}): {:?}; stderr {:?}",
                self.stdout, self.stderr
            )
        })
    }

    /// The success envelope's `data` object.
    fn data(&self) -> serde_json::Value {
        self.ok();
        let value = self.json();
        assert_eq!(
            value["ok"],
            serde_json::json!(true),
            "expected a success envelope: {:?}",
            self.stdout
        );
        value["data"].clone()
    }

    /// The text form of an error: stderr after rbd's `error: ` prefix.
    fn error_message(&self) -> String {
        let trimmed = self.stderr.trim_end();
        trimmed
            .strip_prefix("error: ")
            .unwrap_or_else(|| panic!("stderr is not an rbd error message: {:?}", self.stderr))
            .to_string()
    }
}

fn run_in(f: &Fixture, cwd: &str, args: &[&str]) -> Run {
    run_with_home(f, cwd, &f.home, args, &[])
}

fn run_with_home(f: &Fixture, cwd: &str, home: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    let cwd_path = f.path(cwd);
    assert!(cwd_path.is_dir(), "cwd {cwd:?} does not exist");
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    let output = f.rbd(&args, &cwd_path, home, &env).expect("run rbd");
    Run::from_output(output)
}

/// The text form of a first run (section 4b): the created line, then the
/// local-only sync line.
fn first_run_text(store: &Path, prefix: &str) -> String {
    format!(
        "initialized rbd store at {} (prefix {prefix})\nsync is unavailable (no remote configured)\n",
        store.display()
    )
}

/// The text form of a rerun: the store line, an optional redirect suffix and
/// the `--dir` hint when the store was found by resolution.
fn rerun_text(store: &Path, redirected_from: Option<&Path>, hint: bool) -> String {
    let mut line = format!("store already exists at {}", store.display());
    if let Some(stub) = redirected_from {
        line.push_str(&format!(" (redirected from {})", stub.display()));
    }
    if hint {
        line.push_str("; use --dir <path> to create a separate store");
    }
    line.push('\n');
    line
}

/// Everything a created store must contain: the store files, the data
/// repository on `rbd-data`, its merge driver, its root commit and no staging
/// leftovers beside it.
fn assert_created_store(f: &Fixture, store_rel: &str, prefix: &str) {
    let store = canonicalize(&f.path(store_rel));
    assert!(
        store.is_dir(),
        "store directory missing: {}",
        store.display()
    );
    assert_eq!(
        std::fs::read_to_string(store.join(".gitignore")).expect("read store .gitignore"),
        "*\n",
        "the store's .gitignore is exactly `*`"
    );
    assert!(store.join("lock").is_file(), "lock file missing");
    let conflicts = store.join("conflicts.jsonl");
    assert!(conflicts.is_file(), "conflicts.jsonl missing");
    assert_eq!(std::fs::read_to_string(&conflicts).unwrap(), "");
    let config_text = std::fs::read_to_string(store.join("config.yaml")).expect("read config.yaml");
    assert!(
        !config_text.contains("prefix_source"),
        "prefix_source is never stored in config.yaml: {config_text:?}"
    );
    let config = Config::load(&store).expect("config.yaml loads");
    assert_eq!(config.schema_version, 1);
    assert_eq!(config.prefix, prefix);
    assert_eq!(config.remote, "");
    assert_eq!(config.branch, "rbd-data");
    assert!(config.unknown.is_empty());

    let data = store.join("data");
    assert!(data.join(".git").is_dir(), "data/.git missing");
    assert_eq!(
        std::fs::read_to_string(data.join(".gitignore")).unwrap(),
        rbd_core::DATA_GITIGNORE
    );
    assert_eq!(
        std::fs::read_to_string(data.join(".gitattributes")).unwrap(),
        rbd_core::DATA_GITATTRIBUTES
    );
    assert_eq!(
        f.git(&data, &["symbolic-ref", "--short", "HEAD"])
            .expect("data branch"),
        "rbd-data"
    );
    assert_eq!(
        f.git(&data, &["log", "-1", "--format=%s"])
            .expect("commit message"),
        "rbd: initialize data store"
    );
    assert_eq!(
        f.git(&data, &["config", "merge.rbd.driver"])
            .expect("merge driver"),
        "rbd merge-driver %O %A %B %P"
    );
    let head = f.git(&data, &["rev-parse", "HEAD"]).expect("HEAD");
    assert_eq!(head.len(), 40, "HEAD must be a 40-hex commit: {head}");

    // No staging directory or staging lock survives a successful init.
    let parent = store.parent().expect("store parent");
    let store_name = store
        .file_name()
        .expect("store name")
        .to_string_lossy()
        .to_string();
    let staging_prefix = format!("{store_name}.tmp-");
    for entry in std::fs::read_dir(parent)
        .expect("read store parent")
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().to_string();
        assert!(
            !name.starts_with(&staging_prefix),
            "staging entry {name} survived init in {}",
            parent.display()
        );
    }
}

/// A stable summary of a store's on-disk state, to prove a rerun changes
/// nothing.
fn snapshot(f: &Fixture, store_rel: &str) -> String {
    let store = canonicalize(&f.path(store_rel));
    let mut out = String::new();
    for rel in [
        "config.yaml",
        "lock",
        "conflicts.jsonl",
        ".gitignore",
        "data/.gitignore",
        "data/.gitattributes",
    ] {
        let content = std::fs::read_to_string(store.join(rel))
            .unwrap_or_else(|err| format!("<cannot read: {err}>"));
        out.push_str(&format!("{rel}={content:?}\n"));
    }
    let data = store.join("data");
    if data.is_dir() {
        let head = f
            .git(&data, &["rev-parse", "HEAD"])
            .unwrap_or_else(|err| format!("<no HEAD: {err}>"));
        let tracked = f
            .git(&data, &["ls-files"])
            .unwrap_or_else(|err| format!("<no index: {err}>"));
        out.push_str(&format!("head={head}\ntracked={tracked:?}\n"));
    }
    out
}

/// No `<store>.tmp-*` staging entry may be left in `dir`.
fn assert_no_staging_in(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        assert!(
            !name.starts_with(".rbd.tmp-"),
            "staging leftover {name} in {}",
            dir.display()
        );
    }
}

/// Assert the serialized `data` object lists its keys in the documented order.
fn assert_data_field_order(stdout: &str, keys: &[&str]) {
    let start = stdout
        .find("\"data\":{")
        .map(|index| index + "\"data\":{".len())
        .unwrap_or_else(|| panic!("missing the data object in {stdout}"));
    let inner = &stdout[start..];
    let mut last = 0usize;
    for key in keys {
        let needle = format!("\"{key}\":");
        let index = inner
            .find(&needle)
            .unwrap_or_else(|| panic!("missing {needle} in {stdout}"));
        assert!(index >= last, "field {key} is out of order in {stdout}");
        last = index;
    }
}

/// One `rbd init` placement scenario (I1-I8): the layout, the cwd, where the
/// store belongs, its derived prefix, paths that must stay absent and the
/// project work tree whose `git status` must stay clean.
struct Placement {
    id: &'static str,
    build: BuildFn,
    cwd: &'static str,
    store: &'static str,
    prefix: &'static str,
    forbidden: &'static [&'static str],
    project: Option<&'static str>,
}

const PLACEMENTS: &[Placement] = &[
    Placement {
        id: "I1",
        build: layout_a,
        cwd: "A/sub",
        store: "A/.rbd",
        prefix: "a",
        forbidden: &[],
        project: Some("A"),
    },
    Placement {
        id: "I2",
        build: layout_a,
        cwd: "A-wt",
        store: "A/.rbd",
        prefix: "a",
        forbidden: &["A-wt/.rbd"],
        project: Some("A"),
    },
    Placement {
        id: "I3 (B)",
        build: layout_b,
        cwd: "B",
        store: "B/.rbd",
        prefix: "b",
        forbidden: &["B/main/.rbd", "B/feat/.rbd"],
        project: None,
    },
    Placement {
        id: "I3 (B/main)",
        build: layout_b,
        cwd: "B/main",
        store: "B/.rbd",
        prefix: "b",
        forbidden: &["B/feat/.rbd"],
        project: None,
    },
    Placement {
        id: "I4",
        build: layout_c,
        cwd: "C-wt",
        store: "C.git/.rbd",
        prefix: "cgit",
        forbidden: &["C-wt/.rbd"],
        project: None,
    },
    Placement {
        id: "I5",
        build: layout_j3,
        cwd: "J/ws",
        store: "J/main/.rbd",
        prefix: "main",
        forbidden: &["J/ws/.rbd"],
        project: None,
    },
    Placement {
        id: "I6",
        build: layout_j1,
        cwd: "J",
        store: "J/.rbd",
        prefix: "j",
        forbidden: &[],
        project: Some("J"),
    },
    Placement {
        id: "I7",
        build: layout_x,
        cwd: "X",
        store: "X/.rbd",
        prefix: "x",
        forbidden: &[],
        project: None,
    },
];

#[test]
fn i1_to_i8_placements_create_the_store_and_rerun_cleanly() {
    for placement in PLACEMENTS {
        let f = Fixture::new(placement.id).expect("fixture");
        (placement.build)(&f).unwrap_or_else(|err| panic!("{}: layout: {err}", placement.id));
        let store = canonicalize(&f.path(placement.store));

        let run = run_in(&f, placement.cwd, &["init"]);
        run.ok();
        assert_eq!(
            run.stdout,
            first_run_text(&store, placement.prefix),
            "{}: first-run text",
            placement.id
        );
        assert!(
            run.stderr.trim().is_empty(),
            "{}: no warnings expected: {:?}",
            placement.id,
            run.stderr
        );
        assert_created_store(&f, placement.store, placement.prefix);
        for forbidden in placement.forbidden {
            assert!(
                !f.path(forbidden).exists(),
                "{}: {forbidden} must not be created",
                placement.id
            );
        }
        if let Some(project) = placement.project {
            let status = f
                .git(&f.path(project), &["status", "--porcelain"])
                .unwrap_or_else(|err| panic!("{}: git status: {err}", placement.id));
            assert_eq!(
                status, "",
                "{}: {project} must stay clean after init",
                placement.id
            );
        }

        // I8: the rerun reports the store and writes nothing.
        let before = snapshot(&f, placement.store);
        let rerun = run_in(&f, placement.cwd, &["init"]);
        rerun.ok();
        assert_eq!(
            rerun.stdout,
            rerun_text(&store, None, true),
            "{}: rerun text",
            placement.id
        );
        assert_eq!(
            snapshot(&f, placement.store),
            before,
            "{}: a rerun must not modify the store",
            placement.id
        );

        // I15: the rerun JSON says created false and prefix_source config.
        let json_run = run_in(&f, placement.cwd, &["init", "--json"]);
        let data = json_run.data();
        assert_eq!(data["created"], false, "{}", placement.id);
        assert_eq!(data["prefix_source"], "config", "{}", placement.id);
        assert_eq!(data["prefix"], placement.prefix, "{}", placement.id);
        assert_eq!(
            data["store"],
            store.display().to_string(),
            "{}",
            placement.id
        );
    }
}

#[test]
fn i16_rerun_with_a_different_prefix_is_usage_and_modifies_nothing() {
    let f = Fixture::new("i16").expect("fixture");
    layout_a(&f).expect("layout");
    run_in(&f, "A/sub", &["init"]).ok();
    let before = snapshot(&f, "A/.rbd");

    let run = run_in(&f, "A/sub", &["init", "--prefix", "zzz"]);
    run.failed(2);
    assert_eq!(
        run.error_message(),
        "store exists with prefix a; edit config.yaml to change it"
    );
    assert_eq!(snapshot(&f, "A/.rbd"), before);
    assert!(!f.path("A/sub/.rbd").exists());
}

#[test]
fn i21_explicit_directory_is_created_as_named() {
    // `--dir <missing>` from a repository subdirectory: the store is the named
    // directory itself, with no `.rbd` suffix.
    let f = Fixture::new("i21-dir").expect("fixture");
    layout_a(&f).expect("layout");
    let named = f.path("A/named");
    let run = run_in(
        &f,
        "A/sub",
        &["init", "--dir", &named.display().to_string()],
    );
    run.ok();
    assert_eq!(run.stdout, first_run_text(&canonicalize(&named), "a"));
    assert_created_store(&f, "A/named", "a");
    assert!(!f.path("A/named/.rbd").exists(), "no .rbd suffix for --dir");
    assert!(!f.path("A/.rbd").exists());

    // `RBD_DIR` is the same rule.
    let g = Fixture::new("i21-env").expect("fixture");
    layout_a(&g).expect("layout");
    let named = canonicalize(&g.path("A/named"));
    let named_str = named.display().to_string();
    let env = [("RBD_DIR", named_str.as_str())];
    let run = run_with_home(&g, "A/sub", &g.home, &["init"], &env);
    run.ok();
    assert_eq!(run.stdout, first_run_text(&named, "a"));
    assert_created_store(&g, "A/named", "a");

    // A relative `--dir` is resolved against the cwd.
    let h = Fixture::new("i21-relative").expect("fixture");
    layout_a(&h).expect("layout");
    let run = run_in(&h, "A/sub", &["init", "--dir", "../named2"]);
    run.ok();
    assert_created_store(&h, "A/named2", "a");
}

#[test]
fn i22_explicit_directory_holding_a_store_gets_the_did_you_mean_hint() {
    let f = Fixture::new("i22").expect("fixture");
    layout_a(&f).expect("layout");
    f.store("A/.rbd").expect("store");
    let root = canonicalize(&f.path("A"));
    let expected = format!(
        "no store found at {} (set by --dir); did you mean {}?",
        root.display(),
        root.join(".rbd").display()
    );
    let run = run_in(&f, "A/sub", &["init", "--dir", &root.display().to_string()]);
    run.failed(2);
    assert_eq!(run.error_message(), expected);

    let root_str = root.display().to_string();
    let env = [("RBD_DIR", root_str.as_str())];
    let run = run_with_home(&f, "A/sub", &f.home, &["init"], &env);
    run.failed(2);
    assert_eq!(
        run.error_message(),
        format!(
            "no store found at {} (set by RBD_DIR); did you mean {}?",
            root.display(),
            root.join(".rbd").display()
        )
    );

    // A non-empty non-store explicit directory with no `.rbd` beside it.
    let g = Fixture::new("i22-nonempty").expect("fixture");
    layout_a(&g).expect("layout");
    g.write("A/taken/keep.txt", "keep\n").expect("write");
    let named = canonicalize(&g.path("A/taken"));
    let run = run_in(
        &g,
        "A/sub",
        &["init", "--dir", &named.display().to_string()],
    );
    run.failed(2);
    assert_eq!(
        run.error_message(),
        format!(
            "{} exists and is not an empty directory or an rbd store",
            named.display()
        )
    );
    assert_eq!(
        std::fs::read_to_string(g.path("A/taken/keep.txt")).unwrap(),
        "keep\n"
    );
}

#[test]
fn i23_placement_path_non_store_directory_is_usage_and_untouched() {
    let f = Fixture::new("i23-nonstore").expect("fixture");
    layout_a(&f).expect("layout");
    f.write("A/.rbd/junk.txt", "junk\n").expect("write");
    let target = canonicalize(&f.path("A/.rbd"));
    let run = run_in(&f, "A", &["init"]);
    run.failed(2);
    assert_eq!(
        run.error_message(),
        format!("{} exists and is not an rbd store", target.display())
    );
    assert_eq!(
        std::fs::read_to_string(f.path("A/.rbd/junk.txt")).unwrap(),
        "junk\n"
    );
    assert!(!f.path("A/.rbd/config.yaml").exists());
    assert_no_staging_in(&canonicalize(&f.path("A")));

    // A broken redirect to an existing directory that is not a store.
    let g = Fixture::new("i23-nonstore-target").expect("fixture");
    layout_a(&g).expect("layout");
    g.mkdir("notastore").expect("mkdir");
    g.write("A/.rbd/redirect", "../notastore\n").expect("write");
    let notastore = canonicalize(&g.path("notastore"));
    let run = run_in(&g, "A", &["init"]);
    run.failed(2);
    assert_eq!(
        run.error_message(),
        format!(
            "this directory redirects to {}, which is not a store",
            notastore.display()
        )
    );
    assert_eq!(
        std::fs::read_dir(g.path("notastore")).unwrap().count(),
        0,
        "the redirect target must stay untouched"
    );
    assert_no_staging_in(&canonicalize(&g.path("A")));
}

#[test]
fn i24_leftover_staging_is_ignored_by_resolution_and_cleaned_by_init() {
    let f = Fixture::new("i24-leftovers").expect("fixture");
    layout_a(&f).expect("layout");
    // A complete store in a leftover staging directory: resolution never looks
    // at `<store>.tmp-*`.
    f.store("A/.rbd.tmp-1234").expect("leftover store");
    // Siblings that are not `<store name>.tmp-*` must never be touched.
    f.write("A/other.tmp-1/keep.txt", "keep\n").expect("write");
    f.write("A/.rbd.keep/keep.txt", "keep\n").expect("write");

    let where_run = run_in(&f, "A/sub", &["where", "--json"]);
    where_run.failed(3);
    let message = where_run.json()["error"]["message"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(
        message.starts_with("no rbd store found from"),
        "resolution must ignore .rbd.tmp-*: {message:?}"
    );

    let run = run_in(&f, "A/sub", &["init"]);
    run.ok();
    assert_created_store(&f, "A/.rbd", "a");
    assert!(
        !f.path("A/.rbd.tmp-1234").exists(),
        "the leftover staging directory must be removed by the next init"
    );
    assert_eq!(
        std::fs::read_to_string(f.path("A/other.tmp-1/keep.txt")).unwrap(),
        "keep\n",
        "other.tmp-1 must be untouched"
    );
    assert_eq!(
        std::fs::read_to_string(f.path("A/.rbd.keep/keep.txt")).unwrap(),
        "keep\n",
        ".rbd.keep must be untouched"
    );
}

#[test]
fn i24_a_failing_init_removes_only_its_staging_directory() {
    let f = Fixture::new("i24-failing").expect("fixture");
    layout_x(&f).expect("layout");
    f.write("X/keep.txt", "keep\n").expect("write");
    f.write("X/other.tmp-1/keep.txt", "keep\n").expect("write");
    // An empty PATH means git cannot be spawned, so the staging build fails
    // after the staging directory has been created.
    let empty_path = f.path("empty-path");
    std::fs::create_dir_all(&empty_path).expect("mkdir");
    let empty_path_str = empty_path.display().to_string();
    let env = [("PATH", empty_path_str.as_str())];

    let run = run_with_home(&f, "X", &f.home, &["init"], &env);
    run.failed(1);
    assert!(!f.path("X/.rbd").exists(), "no store after a failed init");
    assert_no_staging_in(&canonicalize(&f.path("X")));
    assert_eq!(
        std::fs::read_to_string(f.path("X/keep.txt")).unwrap(),
        "keep\n",
        "pre-existing content must be untouched"
    );
    assert_eq!(
        std::fs::read_to_string(f.path("X/other.tmp-1/keep.txt")).unwrap(),
        "keep\n"
    );
}

#[test]
fn i24_a_concurrent_init_loser_is_a_clean_rerun() {
    let f = Fixture::new("i24-concurrent").expect("fixture");
    layout_a(&f).expect("layout");
    let cwd = f.path("A/sub");
    let args = vec!["init".to_string(), "--json".to_string()];
    let first = f
        .rbd_command(&args, &cwd, &f.home, &[])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the first init");
    let second = f
        .rbd_command(&args, &cwd, &f.home, &[])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the second init");
    let runs = [
        Run::from_output(first.wait_with_output().expect("wait for the first init")),
        Run::from_output(second.wait_with_output().expect("wait for the second init")),
    ];

    let store = canonicalize(&f.path("A/.rbd"));
    let mut created = 0;
    for run in &runs {
        let data = run.data();
        assert_eq!(data["store"], store.display().to_string());
        if data["created"] == true {
            created += 1;
            assert_eq!(data["prefix_source"], "derived");
        } else {
            assert_eq!(data["prefix_source"], "config");
        }
    }
    assert_eq!(
        created,
        1,
        "exactly one concurrent init creates the store; runs: {:?}",
        runs.iter().map(|run| &run.stdout).collect::<Vec<_>>()
    );
    assert_created_store(&f, "A/.rbd", "a");
    assert_no_staging_in(&canonicalize(&f.path("A")));
}

#[test]
fn i25_two_independent_inits_share_the_literal_root_commit() {
    let f = Fixture::new("i25-independent").expect("fixture");
    layout_a_at(&f, "one").expect("layout one");
    layout_a_at(&f, "two").expect("layout two");
    // The fixture home has no `.gitconfig` and the harness removes every
    // inherited `GIT_*` identity, so neither init has a git identity.
    run_in(&f, "one/sub", &["init"]).ok();
    run_in(&f, "two/sub", &["init"]).ok();

    let one = canonicalize(&f.path("one/.rbd/data"));
    let two = canonicalize(&f.path("two/.rbd/data"));
    let head_one = f.git(&one, &["rev-parse", "HEAD"]).expect("HEAD one");
    let head_two = f.git(&two, &["rev-parse", "HEAD"]).expect("HEAD two");
    assert_eq!(
        head_one, head_two,
        "two independent inits must produce the same root commit"
    );
    assert_eq!(head_one, ROOT_COMMIT, "the deterministic root hash changed");
    assert_eq!(
        f.git(&one, &["rev-list", "--count", "HEAD"]).unwrap(),
        "1",
        "the root commit has no parent"
    );
    assert_eq!(
        f.git(&one, &["ls-tree", "-r", "--name-only", "HEAD"])
            .unwrap(),
        ".gitattributes\n.gitignore",
        "the root commit holds only the data .gitignore and .gitattributes"
    );
    assert_eq!(
        f.git(&one, &["log", "-1", "--format=%an|%ae|%cn|%ce|%at|%ct|%s"])
            .unwrap(),
        "rbd|rbd@localhost|rbd|rbd@localhost|0|0|rbd: initialize data store"
    );
    assert!(
        !f.git(&one, &["cat-file", "commit", "HEAD"])
            .unwrap()
            .contains("gpgsig"),
        "the root commit must not be signed"
    );
}

#[test]
fn i25_init_is_isolated_from_a_hostile_user_git_config() {
    let f = Fixture::new("i25-hostile").expect("fixture");
    layout_a(&f).expect("layout");
    // A failing pre-commit hook, reachable both through `core.hooksPath` and
    // through the init template, plus signing and CRLF conversion.
    f.write("hostile-hooks/pre-commit", "#!/bin/sh\nexit 1\n")
        .expect("write hook");
    f.write("hostile-template/hooks/pre-commit", "#!/bin/sh\nexit 1\n")
        .expect("write template hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for rel in [
            "hostile-hooks/pre-commit",
            "hostile-template/hooks/pre-commit",
        ] {
            std::fs::set_permissions(f.path(rel), std::fs::Permissions::from_mode(0o755))
                .expect("make the hook executable");
        }
    }
    let hooks = f
        .path("hostile-hooks")
        .display()
        .to_string()
        .replace('\\', "/");
    let template = f
        .path("hostile-template")
        .display()
        .to_string()
        .replace('\\', "/");
    f.write(
        "h/.gitconfig",
        &format!(
            "[user]\n\tname = Hostile User\n\temail = hostile@example.com\n\
             [commit]\n\tgpgsign = true\n\
             [gpg]\n\tprogram = /nonexistent/rbd-no-gpg\n\
             [core]\n\tautocrlf = true\n\tsafecrlf = true\n\thookspath = {hooks}\n\
             [init]\n\ttemplatedir = {template}\n"
        ),
    )
    .expect("write hostile git config");

    let run = run_in(&f, "A/sub", &["init"]);
    run.ok();
    assert_created_store(&f, "A/.rbd", "a");
    let data = canonicalize(&f.path("A/.rbd/data"));
    assert_eq!(
        f.git(&data, &["rev-parse", "HEAD"]).unwrap(),
        ROOT_COMMIT,
        "hostile user config must not change the root commit"
    );
    assert_eq!(
        f.git(&data, &["log", "-1", "--format=%an|%ae|%cn|%ce|%at|%s"])
            .unwrap(),
        "rbd|rbd@localhost|rbd|rbd@localhost|0|rbd: initialize data store"
    );
    assert!(
        !f.git(&data, &["cat-file", "commit", "HEAD"])
            .unwrap()
            .contains("gpgsig"),
        "the root commit must not be signed even with commit.gpgsign=true"
    );
}

#[test]
fn i26_explicit_empty_existing_directory_is_created_in_place() {
    let f = Fixture::new("i26").expect("fixture");
    layout_a(&f).expect("layout");
    f.mkdir("A/prepared").expect("mkdir");
    let named = canonicalize(&f.path("A/prepared"));
    let run = run_in(
        &f,
        "A/sub",
        &["init", "--dir", &named.display().to_string()],
    );
    run.ok();
    assert_eq!(run.stdout, first_run_text(&named, "a"));
    assert_created_store(&f, "A/prepared", "a");
    assert!(
        !named.join(".rbd").exists(),
        "the named directory itself is the store"
    );
    assert_no_staging_in(&canonicalize(&f.path("A")));

    let rerun = run_in(
        &f,
        "A/sub",
        &["init", "--dir", &named.display().to_string()],
    );
    rerun.ok();
    assert_eq!(rerun.stdout, rerun_text(&named, None, false));
}

#[test]
fn i27_local_only_text_reports_sync_unavailable() {
    let f = Fixture::new("i27").expect("fixture");
    layout_a(&f).expect("layout");
    let store = canonicalize(&f.path("A/.rbd"));
    let run = run_in(&f, "A/sub", &["init"]);
    run.ok();
    assert_eq!(run.stdout, first_run_text(&store, "a"));
    assert!(
        run.stderr.trim().is_empty(),
        "warnings go to stderr; nothing expected here: {:?}",
        run.stderr
    );
}

#[test]
fn i28_worktree_local_store_is_a_rerun_and_no_shared_store_is_created() {
    let f = Fixture::new("i28").expect("fixture");
    layout_b(&f).expect("layout");
    f.store("B/main/.rbd").expect("store");
    let local = canonicalize(&f.path("B/main/.rbd"));
    let run = run_in(&f, "B/main", &["init"]);
    run.ok();
    assert_eq!(run.stdout, rerun_text(&local, None, true));
    assert!(
        !f.path("B/.rbd").exists(),
        "no shared store may be created beside the worktrees"
    );
    assert!(!f.path("B/feat/.rbd").exists());
}

#[test]
fn i29_existing_store_is_a_rerun_and_no_nested_store_is_created() {
    let f = Fixture::new("i29").expect("fixture");
    layout_a(&f).expect("layout");
    f.store("A/.rbd").expect("store");
    let store = canonicalize(&f.path("A/.rbd"));
    let before = snapshot(&f, "A/.rbd");
    let run = run_in(&f, "A/sub", &["init"]);
    run.ok();
    assert_eq!(run.stdout, rerun_text(&store, None, true));
    assert!(!f.path("A/sub/.rbd").exists());
    assert_eq!(snapshot(&f, "A/.rbd"), before);
}

#[test]
fn i30_working_redirect_is_a_rerun_through_the_resolver() {
    let f = Fixture::new("i30").expect("fixture");
    layout_a(&f).expect("layout");
    f.store("shared/.rbd").expect("store");
    f.write("A/.rbd/redirect", "../shared/.rbd\n")
        .expect("write");
    let shared = canonicalize(&f.path("shared/.rbd"));
    let stub = canonicalize(&f.path("A/.rbd"));

    let run = run_in(&f, "A", &["init"]);
    run.ok();
    assert_eq!(run.stdout, rerun_text(&shared, Some(&stub), true));
    assert!(!shared.join("data").exists(), "a rerun must write nothing");

    let run = run_in(&f, "A", &["init", "--dir", &stub.display().to_string()]);
    run.ok();
    assert_eq!(run.stdout, rerun_text(&shared, Some(&stub), false));
}

#[test]
fn i31_broken_redirect_at_the_placement_path_is_usage() {
    let f = Fixture::new("i31-missing").expect("fixture");
    layout_a(&f).expect("layout");
    f.write("A/.rbd/redirect", "../missing/.rbd\n")
        .expect("write");
    let missing = canonicalize(&f.path("missing/.rbd"));
    let run = run_in(&f, "A", &["init"]);
    run.failed(2);
    assert_eq!(
        run.error_message(),
        format!(
            "this directory redirects to {}, which is not a store",
            missing.display()
        )
    );
    assert!(!f.path("A/.rbd/config.yaml").exists());
    assert!(!missing.exists());
    assert_no_staging_in(&canonicalize(&f.path("A")));

    // The same from a repository subdirectory.
    let g = Fixture::new("i31-missing-sub").expect("fixture");
    layout_a(&g).expect("layout");
    g.write("A/.rbd/redirect", "../missing/.rbd\n")
        .expect("write");
    let run = run_in(&g, "A/sub/deep", &["init"]);
    run.failed(2);
    assert!(run
        .error_message()
        .starts_with("this directory redirects to "));
    assert!(run.error_message().ends_with(", which is not a store"));
    assert!(!g.path("A/.rbd/config.yaml").exists());
}

#[test]
fn t2_init_json_fields_and_prefix_source() {
    let f = Fixture::new("t2").expect("fixture");
    layout_a(&f).expect("layout");
    let store = canonicalize(&f.path("A/.rbd"));
    let run = run_in(&f, "A/sub", &["init", "--json"]);
    run.ok();
    assert_data_field_order(
        &run.stdout,
        &[
            "store",
            "data",
            "prefix",
            "branch",
            "remote",
            "sync_available",
            "created",
            "prefix_source",
        ],
    );
    let data = run.data();
    assert_eq!(
        data.as_object().map(|object| object.len()),
        Some(8),
        "exactly the documented fields: {data}"
    );
    assert_eq!(data["store"], store.display().to_string());
    assert_eq!(
        data["data"],
        canonicalize(&store.join("data")).display().to_string()
    );
    assert_eq!(data["prefix"], "a");
    assert_eq!(data["branch"], "rbd-data");
    assert_eq!(data["remote"], serde_json::Value::Null);
    assert_eq!(data["sync_available"], false);
    assert_eq!(data["created"], true);
    assert_eq!(data["prefix_source"], "derived");

    let rerun = run_in(&f, "A/sub", &["init", "--json"]);
    let data = rerun.data();
    assert_eq!(data["store"], store.display().to_string());
    assert_eq!(data["prefix"], "a");
    assert_eq!(data["branch"], "rbd-data");
    assert_eq!(data["remote"], serde_json::Value::Null);
    assert_eq!(data["sync_available"], false);
    assert_eq!(data["created"], false);
    assert_eq!(data["prefix_source"], "config");
}

#[test]
fn t4_invalid_prefixes_are_usage_and_create_nothing() {
    for (index, prefix) in ["a-b", "AB", "", "abc-", "has space"].iter().enumerate() {
        let f = Fixture::new(&format!("t4-{index}")).expect("fixture");
        layout_a(&f).expect("layout");
        let run = run_in(&f, "A/sub", &["init", "--prefix", prefix]);
        run.failed(2);
        assert!(
            run.error_message().contains("invalid prefix"),
            "prefix {prefix:?}: {:?}",
            run.stderr
        );
        let json = run_in(&f, "A/sub", &["init", "--prefix", prefix, "--json"]);
        json.failed(2);
        assert_eq!(
            json.json()["error"]["code"],
            "usage",
            "prefix {prefix:?} in JSON"
        );
        assert!(
            !f.path("A/.rbd").exists(),
            "prefix {prefix:?} must create nothing"
        );
        assert_no_staging_in(&canonicalize(&f.path("A")));
    }
}

#[test]
fn an_explicit_prefix_longer_than_eight_characters_is_accepted() {
    let f = Fixture::new("long-prefix").expect("fixture");
    layout_a(&f).expect("layout");
    // Within the 64-character id limit; only the derived default is capped at 8.
    let prefix = "abcdefghijklmnop";
    let store = canonicalize(&f.path("A/.rbd"));
    let run = run_in(&f, "A/sub", &["init", "--prefix", prefix]);
    run.ok();
    assert_eq!(run.stdout, first_run_text(&store, prefix));
    assert_created_store(&f, "A/.rbd", prefix);

    let data = run_in(&f, "A/sub", &["init", "--prefix", prefix, "--json"]).data();
    assert_eq!(data["prefix"], prefix);
    assert_eq!(data["prefix_source"], "config");

    // The derived default is still capped at eight characters.
    let g = Fixture::new("long-derived").expect("fixture");
    layout_a_at(&g, "averylongdirectoryname").expect("layout");
    let data = run_in(&g, "averylongdirectoryname/sub/deep", &["init", "--json"]).data();
    assert_eq!(data["prefix"], "averylon");
    assert_eq!(data["prefix_source"], "derived");
}

#[test]
fn staging_cleanup_removes_only_store_tmp_siblings() {
    let f = Fixture::new("cleanup-scope").expect("fixture");
    layout_a(&f).expect("layout");
    f.write("A/.rbd.tmp-99/data/keep.txt", "stale\n")
        .expect("write");
    f.write(
        "A/.rbd.tmp-99/config.yaml",
        "schema_version: 1\nprefix: stale\n",
    )
    .expect("write");
    f.write("A/other.tmp-1/keep.txt", "keep\n").expect("write");
    f.write("A/.rbd.keep/keep.txt", "keep\n").expect("write");
    f.write("A/x.tmp-2/keep.txt", "keep\n").expect("write");

    let run = run_in(&f, "A/sub", &["init"]);
    run.ok();
    assert_created_store(&f, "A/.rbd", "a");
    assert!(
        !f.path("A/.rbd.tmp-99").exists(),
        "a stale staging dir is removed"
    );
    for kept in [
        "A/other.tmp-1/keep.txt",
        "A/.rbd.keep/keep.txt",
        "A/x.tmp-2/keep.txt",
    ] {
        assert!(f.path(kept).is_file(), "{kept} must be untouched");
    }
}
