//! `rbd init` scenarios (docs/design/store-resolution-tests.md section 6) and
//! the review-focus tests owned by this step.
//!
//! Covered here: I1-I35 (I9-I14, I17-I20 and I32-I35 are the remote
//! handling and rerun-comparison scenarios; every remote is a local bare
//! repository inside the fixture; I36, the rerun comparison with credentials
//! in the recorded URL, is a unit test in `rbd-core`), I23 and I24 (leftover
//! staging, a failing init, a lost rename), I25 (the deterministic root
//! commit, two independent inits and a hostile user git config), I26, I27,
//! T2, T3, T4, T5 and T6, plus the prefix matrix (dashed prefixes accepted, reserved,
//! malformed and over-32-character prefixes refused, and a reserved prefix in
//! `config.yaml` failing every command that opens the store) and staging cleanup
//! that touches only `<store name>.tmp-*`, plus I37 (a user git config `url.insteadOf` rewrite honoured by `ls-remote` and `fetch`).

mod common;

use common::*;

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use rbd_core::{canonicalize, Config};

/// The literal deterministic root commit hash (ADR 0004, decision 5).
///
/// Read once from `git rev-parse HEAD` of a store created by `rbd init` and
/// pinned here: fixed author and committer `rbd <rbd@localhost>`, fixed date
/// `1970-01-01T00:00:00Z` (`0 +0000`), fixed message `rbd: initialize data
/// store`, no parent, and exactly three files (`data/.gitignore`,
/// `data/.gitattributes` and `data/ontology.yaml`), isolated from user git
/// config. Two independent inits, and an init under a hostile user config,
/// must produce this exact hash. Changing it is a deliberate change to the
/// on-disk store format.
const ROOT_COMMIT: &str = "22d0ca597cd25b7535d1835ff419829f45e3a070";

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
    first_run_remote_text_opt(store, prefix, None)
}

/// The text form of a first run with a remote: the created line, then the
/// sync line carrying the redacted remote URL.
fn first_run_remote_text(store: &Path, prefix: &str, remote: &str) -> String {
    first_run_remote_text_opt(store, prefix, Some(remote))
}

fn first_run_remote_text_opt(store: &Path, prefix: &str, remote: Option<&str>) -> String {
    match remote {
        Some(url) => format!(
            "initialized rbd store at {} (prefix {prefix})\nsync is available via {url}\n",
            store.display()
        ),
        None => format!(
            "initialized rbd store at {} (prefix {prefix})\nsync is unavailable (no remote configured)\n",
            store.display()
        ),
    }
}

/// The text form of a rerun: the store line, an optional redirect suffix and
/// the `--dir` hint when the store was found by resolution.
fn rerun_text(store: &Path, redirected_from: Option<&Path>, hint: bool) -> String {
    let mut line = format!("store already exists at {}", store.display());
    if let Some(stub) = redirected_from {
        line.push_str(&format!(" (redirected from {})", stub.display()));
    }
    if hint {
        line.push_str("; use --dir to create a separate store elsewhere");
    }
    line.push('\n');
    line
}

/// Everything a created store must contain: the store files, the data
/// repository on `rbd-data`, its merge driver, its root commit and no staging
/// leftovers beside it.
fn assert_created_store(f: &Fixture, store_rel: &str, prefix: &str) {
    assert_created_store_with_remote(f, store_rel, prefix, "");
}

/// [`assert_created_store`] for a store created with a remote, whose
/// `config.yaml` records the remote name only.
fn assert_created_store_with_remote(
    f: &Fixture,
    store_rel: &str,
    prefix: &str,
    expected_remote: &str,
) {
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
    assert_eq!(config.remote, expected_remote);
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
        std::fs::read_to_string(data.join(rbd_core::ONTOLOGY_FILE)).unwrap(),
        rbd_core::DATA_ONTOLOGY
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
    // The registered driver is the built rbd binary with the driver arguments.
    // The exact quoting is pinned by the `driver_command_for` unit test in
    // rbd-core; here a quoted forward-slash path naming the binary is enough
    // (on Windows `current_exe()` may return a different spelling of the same
    // file than `CARGO_BIN_EXE_rbd`).
    let driver = f
        .git(&data, &["config", "merge.rbd.driver"])
        .expect("merge driver");
    let exe = driver
        .strip_suffix(" merge-driver %O %A %B %P")
        .unwrap_or_else(|| panic!("the driver arguments are missing: {driver:?}"));
    assert!(
        exe.starts_with('"') && exe.ends_with('"') && !exe.contains('\\'),
        "the driver path is a quoted forward-slash word: {driver:?}"
    );
    assert_eq!(
        Path::new(&exe[1..exe.len() - 1]).file_name(),
        Path::new(env!("CARGO_BIN_EXE_rbd")).file_name(),
        "the driver command is the built rbd binary: {driver:?}"
    );
    assert_eq!(
        f.git(&data, &["config", "core.autocrlf"])
            .expect("autocrlf config"),
        "false",
        "the data repository keeps core.autocrlf=false"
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
        "data/ontology.yaml",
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
    /// The remote URL inferred from the layout, relative to `T`, when the
    /// project repository has an `origin` remote.
    remote: Option<&'static str>,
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
        remote: None,
        project: Some("A"),
    },
    Placement {
        id: "I2",
        build: layout_a,
        cwd: "A-wt",
        store: "A/.rbd",
        prefix: "a",
        forbidden: &["A-wt/.rbd"],
        remote: None,
        project: Some("A"),
    },
    Placement {
        id: "I3 (B)",
        build: layout_b,
        cwd: "B",
        store: "B/.rbd",
        prefix: "b",
        forbidden: &["B/main/.rbd", "B/feat/.rbd"],
        remote: None,
        project: None,
    },
    Placement {
        id: "I3 (B/main)",
        build: layout_b,
        cwd: "B/main",
        store: "B/.rbd",
        prefix: "b",
        forbidden: &["B/feat/.rbd"],
        remote: None,
        project: None,
    },
    Placement {
        id: "I4",
        build: layout_c,
        cwd: "C-wt",
        store: "C.git/.rbd",
        prefix: "cgit",
        forbidden: &["C-wt/.rbd"],
        // `layout_c` clones a bare copy of `T/src`, so the bare repository
        // carries `remote.origin.url` = that source repository and init infers it.
        remote: Some("src"),
        project: None,
    },
    Placement {
        id: "I5",
        build: layout_j3,
        cwd: "J/ws",
        store: "J/main/.rbd",
        prefix: "main",
        forbidden: &["J/ws/.rbd"],
        remote: None,
        project: None,
    },
    Placement {
        id: "I5 (primary sub)",
        build: layout_j3,
        cwd: "J/main/sub",
        store: "J/main/.rbd",
        prefix: "main",
        forbidden: &["J/main/sub/.rbd"],
        remote: None,
        project: None,
    },
    Placement {
        id: "I6",
        build: layout_j1,
        cwd: "J",
        store: "J/.rbd",
        prefix: "j",
        forbidden: &[],
        remote: None,
        project: Some("J"),
    },
    Placement {
        id: "I7",
        build: layout_x,
        cwd: "X",
        store: "X/.rbd",
        prefix: "x",
        forbidden: &[],
        remote: None,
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
        let expected_first_run = match placement.remote {
            Some(rel) => first_run_remote_text(
                &store,
                placement.prefix,
                &canonicalize(&f.path(rel)).display().to_string(),
            ),
            None => first_run_text(&store, placement.prefix),
        };
        assert_eq!(
            run.stdout, expected_first_run,
            "{}: first-run text",
            placement.id
        );
        assert!(
            run.stderr.trim().is_empty(),
            "{}: no warnings expected: {:?}",
            placement.id,
            run.stderr
        );
        match placement.remote {
            Some(_) => {
                assert_created_store_with_remote(&f, placement.store, placement.prefix, "origin")
            }
            None => assert_created_store(&f, placement.store, placement.prefix),
        }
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
        ".gitattributes\n.gitignore\nontology.yaml",
        "the root commit holds only the data .gitignore, .gitattributes and ontology"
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
fn ontology_file_carries_the_version_header_as_its_first_line() {
    let f = Fixture::new("ontology-header").expect("fixture");
    layout_a_at(&f, "one").expect("layout");
    let init = run_in(&f, "one/sub", &["init"]);
    init.ok();
    let text = std::fs::read_to_string(f.path("one/.rbd/data/ontology.yaml")).unwrap();
    assert_eq!(
        text.lines().next(),
        Some(format!("# rbd-ontology: {}", rbd_core::ONTOLOGY_VERSION).as_str())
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
fn a_first_run_with_an_explicit_prefix_reports_the_flag_source() {
    let f = Fixture::new("flag-source").expect("fixture");
    layout_a(&f).expect("layout");
    // Longer than the eight-character derived default: stored verbatim.
    let prefix = "abcdefghijklmnop";
    let store = canonicalize(&f.path("A/.rbd"));
    let run = run_in(&f, "A/sub", &["init", "--prefix", prefix, "--json"]);
    let data = run.data();
    assert_eq!(data["prefix"], prefix);
    assert_eq!(data["prefix_source"], "flag");
    assert_eq!(data["created"], true);
    assert_eq!(data["branch"], "rbd-data");
    assert_eq!(data["remote"], serde_json::Value::Null);
    assert_eq!(
        std::fs::read_to_string(store.join("config.yaml")).expect("read config.yaml"),
        format!("schema_version: 1\nprefix: {prefix}\nremote: \"\"\nbranch: rbd-data\n"),
        "the explicit prefix is stored verbatim and the other keys keep their defaults"
    );
    assert_eq!(run.stderr, "", "a clean first run prints no warning");
}

#[test]
fn t4_invalid_prefixes_are_usage_and_create_nothing() {
    for (index, prefix) in [
        "gate",
        "cmt",
        "w",
        "foo-w",
        "AB",
        "",
        "abc-",
        "has space",
        "a--b",
    ]
    .iter()
    .enumerate()
    {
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
fn dashed_prefixes_are_accepted_and_create_the_store() {
    for (index, prefix) in [
        "pi-rex",
        "my-proj",
        "a-b-c",
        "snow",
        "show",
        "gate-x",
        "foo-w-bar",
    ]
    .iter()
    .enumerate()
    {
        let f = Fixture::new(&format!("dashed-{index}")).expect("fixture");
        layout_a(&f).expect("layout");
        let run = run_in(&f, "A/sub", &["init", "--prefix", prefix, "--json"]);
        let data = run.data();
        assert_eq!(data["prefix"], *prefix);
        assert_eq!(data["prefix_source"], "flag");
    }
    let long = "a".repeat(33);
    let f = Fixture::new("dashed-long").expect("fixture");
    layout_a(&f).expect("layout");
    let run = run_in(&f, "A/sub", &["init", "--prefix", &long]);
    run.failed(2);
    assert!(run.error_message().contains("invalid prefix"));
}

#[test]
fn a_reserved_prefix_in_config_is_exit_2_on_open() {
    let f = Fixture::new("reserved-config").expect("fixture");
    layout_a(&f).expect("layout");
    let init = run_in(&f, "A/sub", &["init", "--prefix", "pi-rex"]);
    init.ok();
    let config = f.path("A/.rbd/config.yaml");
    std::fs::write(
        &config,
        "schema_version: 1\nprefix: gate\nremote: \"\"\nbranch: rbd-data\n",
    )
    .expect("write config");
    let run = run_in(&f, "A/sub", &["ready"]);
    run.failed(2);
    assert!(
        run.error_message().contains("invalid prefix"),
        "{:?}",
        run.stderr
    );
    let json = run_in(&f, "A/sub", &["ready", "--json"]);
    json.failed(2);
    assert_eq!(json.json()["error"]["code"], "usage");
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
    let config_text = std::fs::read_to_string(store.join("config.yaml")).expect("read config.yaml");
    assert!(
        config_text.contains(&format!("prefix: {prefix}\n")),
        "an explicit prefix longer than 8 characters is stored verbatim: {config_text:?}"
    );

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

// ---------------------------------------------------------------------------
// Remote handling (I9-I14, I17-I20, I32-I35, T3, T5, T6): every remote is a
// local bare repository inside the fixture; no network is touched.
// ---------------------------------------------------------------------------

/// A store fixture with a recorded remote URL in `data/.git` config
/// (`config.yaml` says `remote: origin`, no notes) for the rerun and output
/// scenarios that must never reach the network.
fn store_with_recorded_remote(f: &Fixture, store_rel: &str, url: &str) {
    let store = f.path(store_rel);
    std::fs::create_dir_all(&store).expect("create store dir");
    f.write(
        &format!("{store_rel}/config.yaml"),
        "schema_version: 1\nprefix: rbd\nremote: origin\nbranch: rbd-data\n",
    )
    .expect("write config.yaml");
    let data = store.join("data");
    std::fs::create_dir_all(&data).expect("create data dir");
    f.git(&data, &["init", "-q", "-b", "rbd-data"])
        .expect("init data repo");
    f.git(&data, &["config", "remote.origin.url", url])
        .expect("record the remote url");
}

#[test]
fn i9_unreachable_remote_is_remote_unavailable_and_creates_nothing() {
    let f = Fixture::new("i9").expect("fixture");
    layout_a(&f).expect("layout");
    let missing = canonicalize(&f.path("missing-remote.git"));
    let missing_arg = missing.display().to_string();

    let run = run_in(&f, "A/sub", &["init", "--remote", &missing_arg]);
    run.failed(7);
    let message = run.error_message();
    // Git's wording for an unreachable path depends on the locale and version,
    // so only the stable frame and that a non-empty stderr was included.
    remote_unavailable_detail(&message, &missing_arg);
    assert!(
        message.ends_with("; use `rbd init --local` to create a store without a remote"),
        "{message:?}"
    );
    assert!(!f.path("A/.rbd").exists(), "no store directory is left");
    assert_no_staging_in(&canonicalize(&f.path("A")));

    let json = run_in(&f, "A/sub", &["init", "--remote", &missing_arg, "--json"]);
    json.failed(7);
    let value = json.json();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "remote_unavailable");
    assert_eq!(value["error"]["retryable"], true);
    let message = value["error"]["message"].as_str().unwrap_or("");
    remote_unavailable_detail(message, &missing_arg);
    assert!(!f.path("A/.rbd").exists());
    assert_no_staging_in(&canonicalize(&f.path("A")));
}

/// Assert `message` is the `remote_unavailable` frame for `url` with a
/// non-empty git stderr detail and the `--local` hint, returning the detail.
/// Git's stderr text itself is locale- and version-dependent, so it is never
/// matched by content.
fn remote_unavailable_detail(message: &str, url: &str) -> String {
    let prefix = format!("cannot reach remote {url}: ");
    let suffix = "; use `rbd init --local` to create a store without a remote";
    let detail = message
        .strip_prefix(&prefix)
        .unwrap_or_else(|| panic!("missing `{prefix}` in {message:?}"));
    let detail = detail
        .strip_suffix(suffix)
        .unwrap_or_else(|| panic!("missing the `--local` hint in {message:?}"));
    assert!(
        !detail.trim().is_empty(),
        "git's stderr must be included: {message:?}"
    );
    detail.to_string()
}

#[test]
fn i37_remote_git_config_url_rewrite_is_honoured_by_ls_remote_and_fetch() {
    let f = Fixture::new("i37-remote-config").expect("fixture");
    layout_a(&f).expect("layout");
    let note = issue_note("abc-1", "One");
    let real = f
        .bare_remote_with_branch("remotes/real.git", &[("abc-1.md", &note)])
        .expect("bare remote with branch");
    let real_arg = canonicalize(&real).display().to_string();
    // An alias that does not exist on its own: only the user's git config
    // rewrite (`url.<real>.insteadOf = <alias>`) makes it reach the real remote.
    let alias = canonicalize(&f.path("remotes/alias.git"))
        .display()
        .to_string();
    assert!(
        !f.path("remotes/alias.git").exists(),
        "the alias path must not exist"
    );
    let key = format!("url.{real_arg}.insteadOf");
    let env = [
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", key.as_str()),
        ("GIT_CONFIG_VALUE_0", alias.as_str()),
    ];

    let run = run_with_home(
        &f,
        "A/sub",
        &f.home,
        &["init", "--remote", &alias, "--json"],
        &env,
    );
    let data = run.data();
    assert_eq!(data["prefix"], "abc");
    assert_eq!(data["prefix_source"], "adopted");
    assert_eq!(data["remote"], alias.as_str());
    assert_eq!(data["sync_available"], true);
    assert_eq!(data["created"], true);

    let store = canonicalize(&f.path("A/.rbd"));
    assert_eq!(
        std::fs::read_to_string(store.join(".gitignore")).expect("store .gitignore"),
        "*\n"
    );
    let config = Config::load(&store).expect("config.yaml loads");
    assert_eq!(config.prefix, "abc");
    assert_eq!(config.remote, "origin");
    assert_eq!(config.branch, "rbd-data");
    let data_dir = store.join("data");
    assert_eq!(
        f.git(&data_dir, &["config", "--get", "remote.origin.url"])
            .expect("origin url"),
        alias,
        "the data repository records the URL as given; the rewrite is the user's"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("Issue").join("abc-1.md")).expect("fetched note"),
        note,
        "fetch reached the remote through the rewritten URL"
    );
}

#[test]
fn i10_a_remote_without_the_branch_keeps_the_orphan_branch_and_never_pushes() {
    let f = Fixture::new("i10").expect("fixture");
    layout_a(&f).expect("layout");
    let remote = f.bare_repo("remotes/data.git").expect("bare remote");
    let remote_arg = canonicalize(&remote).display().to_string();

    let run = run_in(&f, "A/sub", &["init", "--remote", &remote_arg, "--json"]);
    let data = run.data();
    assert_eq!(data["prefix"], "a");
    assert_eq!(data["branch"], "rbd-data");
    assert_eq!(data["prefix_source"], "derived");
    assert_eq!(data["sync_available"], true);
    assert_eq!(data["remote"], remote_arg.as_str());
    assert_eq!(data["created"], true);

    assert_created_store_with_remote(&f, "A/.rbd", "a", "origin");
    let store = canonicalize(&f.path("A/.rbd"));
    let data_dir = store.join("data");
    assert_eq!(
        f.git(&data_dir, &["rev-parse", "HEAD"]).expect("HEAD"),
        ROOT_COMMIT,
        "the orphan branch has the deterministic root commit"
    );
    assert_eq!(
        f.git(&data_dir, &["config", "--get", "remote.origin.url"])
            .expect("origin url"),
        remote_arg
    );
    assert_eq!(
        f.git(&data_dir, &["config", "--get", "remote.origin.fetch"])
            .expect("fetch refspec"),
        "+refs/heads/rbd-data:refs/remotes/origin/rbd-data"
    );
    let config_text = std::fs::read_to_string(store.join("config.yaml")).expect("config");
    assert!(config_text.contains("remote: origin"), "{config_text:?}");
    assert!(
        !config_text.contains(&remote_arg),
        "the URL stays out of config.yaml: {config_text:?}"
    );
    // `init` never pushes: the remote still has no branches.
    assert_eq!(
        f.git(&remote, &["for-each-ref", "refs/heads"])
            .expect("remote refs"),
        ""
    );

    // The text form carries the remote and its sync line.
    let g = Fixture::new("i10-text").expect("fixture");
    layout_a(&g).expect("layout");
    let remote = g.bare_repo("remotes/data.git").expect("bare remote");
    let remote_arg = canonicalize(&remote).display().to_string();
    let run = run_in(&g, "A/sub", &["init", "--remote", &remote_arg]);
    run.ok();
    let store = canonicalize(&g.path("A/.rbd"));
    assert_eq!(run.stdout, first_run_remote_text(&store, "a", &remote_arg));
    assert!(
        run.stderr.trim().is_empty(),
        "no warnings: {:?}",
        run.stderr
    );
}

#[test]
fn i11_a_branch_with_one_prefix_is_adopted_with_its_notes_and_history() {
    let f = Fixture::new("i11").expect("fixture");
    layout_a(&f).expect("layout");
    let one = issue_note("abc-1", "One");
    let two = issue_note("abc-2", "Two");
    let remote = f
        .bare_remote_with_branch(
            "remotes/data.git",
            &[("abc-1.md", &one), ("abc-2.md", &two)],
        )
        .expect("remote with branch");
    let remote_arg = canonicalize(&remote).display().to_string();
    let remote_head = f
        .git(&remote, &["rev-parse", "refs/heads/rbd-data"])
        .expect("remote head");

    let run = run_in(&f, "A/sub", &["init", "--remote", &remote_arg, "--json"]);
    let data = run.data();
    assert_eq!(data["prefix"], "abc");
    assert_eq!(data["prefix_source"], "adopted");
    assert_eq!(data["sync_available"], true);
    assert!(run.stderr.trim().is_empty(), "no warning: {:?}", run.stderr);

    let store = canonicalize(&f.path("A/.rbd"));
    let data_dir = store.join("data");
    let config = Config::load(&store).expect("config");
    assert_eq!(config.prefix, "abc");
    assert_eq!(config.remote, "origin");
    assert_eq!(
        f.git(&data_dir, &["rev-parse", "HEAD"]).expect("HEAD"),
        remote_head,
        "the remote branch commit is checked out, with no new commit"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("Issue").join("abc-1.md")).expect("note"),
        one,
        "the branch notes are preserved byte for byte"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("Issue").join("abc-2.md")).expect("note"),
        two
    );
}

#[test]
fn i12_mixed_prefixes_warn_with_counts_and_adopt_the_most_common() {
    let f = Fixture::new("i12-common").expect("fixture");
    layout_a(&f).expect("layout");
    let one = issue_note("abc-1", "One");
    let two = issue_note("abc-2", "Two");
    let other = issue_note("xyz-1", "Three");
    let remote = f
        .bare_remote_with_branch(
            "remotes/data.git",
            &[("abc-1.md", &one), ("abc-2.md", &two), ("xyz-1.md", &other)],
        )
        .expect("remote");
    let remote_arg = canonicalize(&remote).display().to_string();
    let run = run_in(&f, "A/sub", &["init", "--remote", &remote_arg, "--json"]);
    let data = run.data();
    assert_eq!(data["prefix"], "abc");
    assert_eq!(data["prefix_source"], "adopted");
    let stderr = &run.stderr;
    assert!(stderr.contains("warning:"), "{stderr:?}");
    assert!(stderr.contains("abc: 2"), "{stderr:?}");
    assert!(stderr.contains("xyz: 1"), "{stderr:?}");
    assert!(stderr.contains("adopting abc"), "{stderr:?}");
    // The warned run still writes the ordinary config: schema_version 1, the
    // adopted prefix, the remote name and the default branch; a local-only run
    // keeps the `remote: ""` default.
    assert_eq!(
        std::fs::read_to_string(canonicalize(&f.path("A/.rbd")).join("config.yaml"))
            .expect("read config.yaml"),
        "schema_version: 1\nprefix: abc\nremote: origin\nbranch: rbd-data\n"
    );

    // A one-each tie adopts the alphabetically first prefix.
    let g = Fixture::new("i12-tie").expect("fixture");
    layout_a(&g).expect("layout");
    let one = issue_note("abc-1", "One");
    let other = issue_note("xyz-1", "Two");
    let remote = g
        .bare_remote_with_branch(
            "remotes/data.git",
            &[("xyz-1.md", &other), ("abc-1.md", &one)],
        )
        .expect("remote");
    let remote_arg = canonicalize(&remote).display().to_string();
    let json = run_in(&g, "A/sub", &["init", "--remote", &remote_arg, "--json"]);
    let data = json.data();
    assert_eq!(data["prefix"], "abc");
    assert_eq!(data["prefix_source"], "adopted");
    assert!(json.stderr.contains("abc: 1"), "{:?}", json.stderr);
    assert!(json.stderr.contains("xyz: 1"), "{:?}", json.stderr);
}

#[test]
fn i13_a_remote_branch_without_issue_notes_derives_the_prefix() {
    let f = Fixture::new("i13").expect("fixture");
    layout_a(&f).expect("layout");
    let remote = f
        .bare_remote_with_branch("remotes/data.git", &[])
        .expect("remote");
    let remote_arg = canonicalize(&remote).display().to_string();
    let run = run_in(&f, "A/sub", &["init", "--remote", &remote_arg, "--json"]);
    let data = run.data();
    assert_eq!(data["prefix"], "a");
    assert_eq!(data["prefix_source"], "derived");
    assert_eq!(data["sync_available"], true);
    assert!(run.stderr.trim().is_empty(), "no warning: {:?}", run.stderr);
    let store = canonicalize(&f.path("A/.rbd"));
    assert_eq!(
        f.git(&store.join("data"), &["symbolic-ref", "--short", "HEAD"])
            .expect("data branch"),
        "rbd-data"
    );
}

#[test]
fn i14_and_t3_a_disagreeing_prefix_warns_and_wins() {
    let f = Fixture::new("i14").expect("fixture");
    layout_a(&f).expect("layout");
    let one = issue_note("abc-1", "One");
    let two = issue_note("abc-2", "Two");
    let remote = f
        .bare_remote_with_branch(
            "remotes/data.git",
            &[("abc-1.md", &one), ("abc-2.md", &two)],
        )
        .expect("remote");
    let remote_arg = canonicalize(&remote).display().to_string();

    // T3: the warning goes to stderr, the JSON result to stdout, exit 0.
    let json = run_in(
        &f,
        "A/sub",
        &["init", "--prefix", "zzz", "--remote", &remote_arg, "--json"],
    );
    let data = json.data();
    assert_eq!(data["prefix"], "zzz");
    assert_eq!(data["prefix_source"], "flag");
    assert!(json.stderr.contains("warning:"), "{:?}", json.stderr);
    assert!(json.stderr.contains("zzz"), "{:?}", json.stderr);
    assert!(json.stderr.contains("abc"), "{:?}", json.stderr);

    let store = canonicalize(&f.path("A/.rbd"));
    let data_dir = store.join("data");
    assert_eq!(Config::load(&store).expect("config").prefix, "zzz");
    assert_eq!(
        std::fs::read_to_string(data_dir.join("Issue/abc-1.md")).expect("note"),
        one
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("Issue/abc-2.md")).expect("note"),
        two
    );

    // The text form keeps the same split: result on stdout, warning on stderr.
    let g = Fixture::new("i14-text").expect("fixture");
    layout_a(&g).expect("layout");
    let remote = g
        .bare_remote_with_branch("remotes/data.git", &[("abc-1.md", &one)])
        .expect("remote");
    let remote_arg = canonicalize(&remote).display().to_string();
    let run = run_in(
        &g,
        "A/sub",
        &["init", "--prefix", "zzz", "--remote", &remote_arg],
    );
    run.ok();
    let store = canonicalize(&g.path("A/.rbd"));
    assert_eq!(
        run.stdout,
        first_run_remote_text(&store, "zzz", &remote_arg)
    );
    assert!(run.stderr.contains("warning:"), "{:?}", run.stderr);
}

#[test]
fn i17_rerun_with_a_differing_remote_or_local_is_usage_and_modifies_nothing() {
    let f = Fixture::new("i17").expect("fixture");
    layout_a(&f).expect("layout");
    let remote = f.bare_repo("remotes/one.git").expect("bare remote");
    let remote_arg = canonicalize(&remote).display().to_string();
    run_in(&f, "A/sub", &["init", "--remote", &remote_arg]).ok();
    let before = snapshot(&f, "A/.rbd");
    let data = canonicalize(&f.path("A/.rbd")).join("data");
    let expected = format!(
        "store exists with remote {remote_arg}; change the data repository's origin remote and config.yaml's remote to change it"
    );

    let other = f.bare_repo("remotes/two.git").expect("bare remote");
    let other_arg = canonicalize(&other).display().to_string();
    let run = run_in(&f, "A/sub", &["init", "--remote", &other_arg]);
    run.failed(2);
    assert_eq!(run.error_message(), expected);
    assert_eq!(snapshot(&f, "A/.rbd"), before);

    let run = run_in(&f, "A/sub", &["init", "--local"]);
    run.failed(2);
    assert_eq!(run.error_message(), expected);
    assert_eq!(snapshot(&f, "A/.rbd"), before);
    assert_eq!(
        f.git(&data, &["config", "--get", "remote.origin.url"])
            .expect("origin url"),
        remote_arg
    );
}

#[test]
fn i18_local_overrides_an_inferred_origin_remote() {
    let f = Fixture::new("i18").expect("fixture");
    layout_a(&f).expect("layout");
    let origin = f.bare_repo("remotes/origin.git").expect("bare remote");
    let origin_arg = canonicalize(&origin).display().to_string();
    f.git(&f.path("A"), &["remote", "add", "origin", &origin_arg])
        .expect("add origin");

    let run = run_in(&f, "A/sub", &["init", "--local", "--json"]);
    let data = run.data();
    assert_eq!(data["remote"], serde_json::Value::Null);
    assert_eq!(data["sync_available"], false);
    assert_eq!(data["created"], true);
    let store = canonicalize(&f.path("A/.rbd"));
    assert_eq!(Config::load(&store).expect("config").remote, "");
    let data_dir = store.join("data");
    assert!(
        f.git(&data_dir, &["config", "--get", "remote.origin.url"])
            .is_err(),
        "a local-only store must have no data remote"
    );
    assert_eq!(f.git(&data_dir, &["remote"]).expect("remotes"), "");
    assert_eq!(
        f.git(&origin, &["for-each-ref", "refs/heads"])
            .expect("refs"),
        ""
    );

    // The text form prints the local-only sync line.
    let g = Fixture::new("i18-text").expect("fixture");
    layout_a(&g).expect("layout");
    let origin = g.bare_repo("remotes/origin.git").expect("bare remote");
    let origin_arg = canonicalize(&origin).display().to_string();
    g.git(&g.path("A"), &["remote", "add", "origin", &origin_arg])
        .expect("add origin");
    let run = run_in(&g, "A/sub", &["init", "--local"]);
    run.ok();
    let store = canonicalize(&g.path("A/.rbd"));
    assert_eq!(run.stdout, first_run_text(&store, "a"));
}

#[test]
fn i19_remote_beats_an_inferred_origin_and_relative_paths_resolve_from_the_project_root() {
    let f = Fixture::new("i19").expect("fixture");
    layout_a(&f).expect("layout");
    let inferred = f.bare_repo("remotes/inferred.git").expect("bare remote");
    let inferred_arg = canonicalize(&inferred).display().to_string();
    f.git(&f.path("A"), &["remote", "add", "origin", &inferred_arg])
        .expect("add origin");
    let chosen = f.bare_repo("remotes/data.git").expect("bare remote");
    let chosen_arg = canonicalize(&chosen).display().to_string();

    // `../remotes/data.git` is relative to the project root `T/A` even though
    // init runs from `A/sub`.
    let run = run_in(
        &f,
        "A/sub",
        &["init", "--remote", "../remotes/data.git", "--json"],
    );
    let data = run.data();
    assert_eq!(data["remote"], chosen_arg.as_str());
    assert_eq!(data["sync_available"], true);
    let store = canonicalize(&f.path("A/.rbd"));
    let data_dir = store.join("data");
    assert_eq!(
        f.git(&data_dir, &["config", "--get", "remote.origin.url"])
            .expect("origin url"),
        chosen_arg,
        "--remote beats the inferred origin"
    );
    let config_text = std::fs::read_to_string(store.join("config.yaml")).expect("config");
    assert!(config_text.contains("remote: origin"), "{config_text:?}");
    assert!(
        !config_text.contains("remotes"),
        "config.yaml records the remote name only: {config_text:?}"
    );
    assert_eq!(
        f.git(&inferred, &["for-each-ref", "refs/heads"])
            .expect("refs"),
        ""
    );

    // An explicit URL wins the same way.
    let g = Fixture::new("i19-url").expect("fixture");
    layout_a(&g).expect("layout");
    let inferred = g.bare_repo("remotes/inferred.git").expect("bare remote");
    let inferred_arg = canonicalize(&inferred).display().to_string();
    g.git(&g.path("A"), &["remote", "add", "origin", &inferred_arg])
        .expect("add origin");
    let chosen = g.bare_repo("remotes/chosen.git").expect("bare remote");
    let chosen_arg = canonicalize(&chosen).display().to_string();
    let run = run_in(&g, "A/sub", &["init", "--remote", &chosen_arg]);
    run.ok();
    assert_eq!(
        g.git(
            &canonicalize(&g.path("A/.rbd")).join("data"),
            &["config", "--get", "remote.origin.url"]
        )
        .expect("url"),
        chosen_arg
    );
}

#[test]
fn i19_the_inferred_origin_is_read_through_the_probe_common_directory() {
    // A plain repository, from a subdirectory.
    let f = Fixture::new("i19-inferred").expect("fixture");
    layout_a(&f).expect("layout");
    let origin = f.bare_repo("remotes/origin.git").expect("bare remote");
    let origin_arg = canonicalize(&origin).display().to_string();
    f.git(&f.path("A"), &["remote", "add", "origin", &origin_arg])
        .expect("add origin");
    let run = run_in(&f, "A/sub", &["init", "--json"]);
    let data = run.data();
    assert_eq!(data["remote"], origin_arg.as_str());
    assert_eq!(data["sync_available"], true);
    assert_eq!(data["prefix_source"], "derived");
    assert_eq!(
        f.git(
            &canonicalize(&f.path("A/.rbd")).join("data"),
            &["config", "--get", "remote.origin.url"]
        )
        .expect("url"),
        origin_arg
    );

    // The same for a store named with `--dir` (I21's inferred remote).
    let g = Fixture::new("i19-dir").expect("fixture");
    layout_a(&g).expect("layout");
    let origin = g.bare_repo("remotes/origin.git").expect("bare remote");
    let origin_arg = canonicalize(&origin).display().to_string();
    g.git(&g.path("A"), &["remote", "add", "origin", &origin_arg])
        .expect("add origin");
    let named = canonicalize(&g.path("A/named"));
    let run = run_in(
        &g,
        "A/sub",
        &["init", "--dir", &named.display().to_string(), "--json"],
    );
    let data = run.data();
    assert_eq!(data["remote"], origin_arg.as_str());
    assert_eq!(
        g.git(
            &named.join("data"),
            &["config", "--get", "remote.origin.url"]
        )
        .expect("url"),
        origin_arg
    );

    // A bare container (layout B): the origin lives in the common `.git` dir,
    // not in the worktree `B/main` init ran in.
    let h = Fixture::new("i19-bare").expect("fixture");
    layout_b(&h).expect("layout");
    let origin = h.bare_repo("remotes/origin.git").expect("bare remote");
    let origin_arg = canonicalize(&origin).display().to_string();
    h.git(&h.path("B"), &["remote", "add", "origin", &origin_arg])
        .expect("add origin");
    let run = run_in(&h, "B/main", &["init", "--json"]);
    let data = run.data();
    assert_eq!(data["remote"], origin_arg.as_str());
    assert_eq!(data["sync_available"], true);
    assert_eq!(
        h.git(
            &canonicalize(&h.path("B/.rbd")).join("data"),
            &["config", "--get", "remote.origin.url"]
        )
        .expect("url"),
        origin_arg
    );
}

#[test]
fn i20_local_and_remote_together_is_usage_and_creates_nothing() {
    let f = Fixture::new("i20").expect("fixture");
    layout_a(&f).expect("layout");
    let url = "https://example.invalid/rbd.git";
    let run = run_in(&f, "A/sub", &["init", "--local", "--remote", url]);
    run.failed(2);
    let message = run.error_message();
    assert!(message.contains("--local"), "{message:?}");
    assert!(message.contains("--remote"), "{message:?}");
    assert!(!f.path("A/.rbd").exists(), "nothing is created");
    assert_no_staging_in(&canonicalize(&f.path("A")));

    let json = run_in(&f, "A/sub", &["init", "--local", "--remote", url, "--json"]);
    json.failed(2);
    assert_eq!(json.json()["error"]["code"], "usage");
    assert_eq!(json.json()["error"]["retryable"], false);
    assert!(!f.path("A/.rbd").exists());
    assert_no_staging_in(&canonicalize(&f.path("A")));
}

#[test]
fn i32_a_rerun_with_no_flags_never_infers_a_remote() {
    let f = Fixture::new("i32").expect("fixture");
    layout_a(&f).expect("layout");
    let origin = f.bare_repo("remotes/origin.git").expect("bare remote");
    let origin_arg = canonicalize(&origin).display().to_string();
    f.git(&f.path("A"), &["remote", "add", "origin", &origin_arg])
        .expect("add origin");
    run_in(&f, "A/sub", &["init", "--local"]).ok();
    let store = canonicalize(&f.path("A/.rbd"));
    let before = snapshot(&f, "A/.rbd");

    let run = run_in(&f, "A/sub", &["init"]);
    run.ok();
    assert_eq!(run.stdout, rerun_text(&store, None, true));
    assert_eq!(snapshot(&f, "A/.rbd"), before);

    let data = run_in(&f, "A/sub", &["init", "--json"]).data();
    assert_eq!(data["remote"], serde_json::Value::Null);
    assert_eq!(data["sync_available"], false);
    assert_eq!(data["prefix_source"], "config");
    assert_eq!(data["created"], false);
    assert_eq!(snapshot(&f, "A/.rbd"), before);
}

#[test]
fn i33_a_rerun_with_the_same_relative_remote_is_clean() {
    let f = Fixture::new("i33").expect("fixture");
    layout_a(&f).expect("layout");
    let remote = f.bare_repo("remotes/data.git").expect("bare remote");
    let remote_arg = canonicalize(&remote).display().to_string();
    run_in(&f, "A/sub", &["init", "--remote", "../remotes/data.git"]).ok();
    let store = canonicalize(&f.path("A/.rbd"));
    let before = snapshot(&f, "A/.rbd");

    for flag in [
        "../remotes/data.git",
        "../remotes/data.git/",
        "./../remotes/data.git",
        remote_arg.as_str(),
    ] {
        let run = run_in(&f, "A/sub", &["init", "--remote", flag]);
        run.ok();
        assert_eq!(run.stdout, rerun_text(&store, None, true), "flag {flag:?}");
        assert_eq!(snapshot(&f, "A/.rbd"), before, "flag {flag:?}");
    }

    let data = run_in(
        &f,
        "A/sub",
        &["init", "--remote", "../remotes/data.git", "--json"],
    )
    .data();
    assert_eq!(data["remote"], remote_arg.as_str());
    assert_eq!(data["created"], false);
    assert_eq!(data["sync_available"], true);
    assert_eq!(data["prefix_source"], "config");
}

#[test]
fn i34_and_t5_rerun_compares_unredacted_urls_and_redacts_what_it_shows() {
    let f = Fixture::new("i34").expect("fixture");
    layout_a(&f).expect("layout");
    let url = "https://token@host/repo.git";
    store_with_recorded_remote(&f, "A/.rbd", url);
    let before = snapshot(&f, "A/.rbd");
    let data_dir = canonicalize(&f.path("A/.rbd")).join("data");

    // A trailing slash on a non-path URL is trimmed once: clean rerun.
    let run = run_in(
        &f,
        "A/sub",
        &["init", "--remote", "https://token@host/repo.git/", "--json"],
    );
    let data = run.data();
    assert_eq!(data["created"], false);
    assert_eq!(data["remote"], "https://***@host/repo.git");
    assert_eq!(data["sync_available"], true);
    assert_eq!(data["prefix_source"], "config");
    assert!(
        !run.stdout.contains("token"),
        "no credentials in output: {:?}",
        run.stdout
    );
    assert_eq!(snapshot(&f, "A/.rbd"), before);
    assert_eq!(
        f.git(&data_dir, &["config", "--get", "remote.origin.url"])
            .expect("origin url"),
        url,
        "the data repository keeps the real URL"
    );

    // A differing URL exits 2 with the remote message, redacted.
    let run = run_in(
        &f,
        "A/sub",
        &["init", "--remote", "https://other@host/repo.git"],
    );
    run.failed(2);
    assert_eq!(
        run.error_message(),
        "store exists with remote https://***@host/repo.git; change the data repository's origin remote and config.yaml's remote to change it"
    );
    assert!(
        !run.stderr.contains("token"),
        "no credentials in the error: {:?}",
        run.stderr
    );
    assert_eq!(snapshot(&f, "A/.rbd"), before);

    // Only one trailing slash is trimmed: two make the URL differ.
    let run = run_in(
        &f,
        "A/sub",
        &["init", "--remote", "https://token@host/repo.git//"],
    );
    run.failed(2);
    assert!(
        run.error_message().contains("https://***@host/repo.git"),
        "{:?}",
        run.stderr
    );
    assert_eq!(snapshot(&f, "A/.rbd"), before);
}

#[test]
fn t5_a_user_and_password_remote_is_redacted_in_json_and_error_output() {
    let f = Fixture::new("t5").expect("fixture");
    layout_a(&f).expect("layout");
    let url = "https://user:password@host/repo.git";
    store_with_recorded_remote(&f, "A/.rbd", url);
    let data_dir = canonicalize(&f.path("A/.rbd")).join("data");

    let json = run_in(&f, "A/sub", &["init", "--remote", url, "--json"]);
    let data = json.data();
    assert_eq!(data["remote"], "https://***@host/repo.git");
    assert!(!json.stdout.contains("password"), "{:?}", json.stdout);
    assert_eq!(
        f.git(&data_dir, &["config", "--get", "remote.origin.url"])
            .expect("origin url"),
        url,
        "the data repository keeps the real URL"
    );

    let run = run_in(
        &f,
        "A/sub",
        &["init", "--remote", "https://user:password@host/other.git"],
    );
    run.failed(2);
    assert!(
        run.error_message().contains("https://***@host/repo.git"),
        "{:?}",
        run.stderr
    );
    assert!(!run.stderr.contains("password"), "{:?}", run.stderr);
}

#[test]
fn t6_ssh_remote_forms_are_shown_unchanged() {
    for (index, url) in ["git@host:path", "ssh://git@host/path"].iter().enumerate() {
        let f = Fixture::new(&format!("t6-{index}")).expect("fixture");
        layout_a(&f).expect("layout");
        store_with_recorded_remote(&f, "A/.rbd", url);

        let data = run_in(&f, "A/sub", &["init", "--remote", url, "--json"]).data();
        assert_eq!(data["remote"], *url, "ssh forms are shown unchanged");
        assert_eq!(data["created"], false);

        let run = run_in(&f, "A/sub", &["init", "--remote", "ssh://git@host/other"]);
        run.failed(2);
        assert_eq!(
            run.error_message(),
            format!(
                "store exists with remote {url}; change the data repository's origin remote and config.yaml's remote to change it"
            )
        );
    }
}

#[test]
fn i35_rerun_local_against_a_remote_store_and_remote_against_a_local_store_are_usage() {
    let f = Fixture::new("i35-remote").expect("fixture");
    layout_a(&f).expect("layout");
    let remote = f.bare_repo("remotes/data.git").expect("bare remote");
    let remote_arg = canonicalize(&remote).display().to_string();
    run_in(&f, "A/sub", &["init", "--remote", &remote_arg]).ok();
    let before = snapshot(&f, "A/.rbd");
    let run = run_in(&f, "A/sub", &["init", "--local"]);
    run.failed(2);
    assert_eq!(
        run.error_message(),
        format!(
            "store exists with remote {remote_arg}; change the data repository's origin remote and config.yaml's remote to change it"
        )
    );
    assert_eq!(snapshot(&f, "A/.rbd"), before);

    let g = Fixture::new("i35-local").expect("fixture");
    layout_a(&g).expect("layout");
    run_in(&g, "A/sub", &["init", "--local"]).ok();
    let before = snapshot(&g, "A/.rbd");
    let remote = g.bare_repo("remotes/data.git").expect("bare remote");
    let remote_arg = canonicalize(&remote).display().to_string();
    let run = run_in(&g, "A/sub", &["init", "--remote", &remote_arg]);
    run.failed(2);
    assert_eq!(
        run.error_message(),
        "store exists with remote none; change the data repository's origin remote and config.yaml's remote to change it"
    );
    assert_eq!(snapshot(&g, "A/.rbd"), before);
}

#[test]
fn init_remote_empty_whitespace_or_option_like_is_usage_and_creates_nothing() {
    let cases: &[(&str, &[&str])] = &[
        ("empty", &["init", "--remote", ""]),
        ("whitespace", &["init", "--remote", "   "]),
        ("leading-dash", &["init", "--remote=-x"]),
        ("git-option", &["init", "--remote=--upload-pack=evil"]),
    ];
    for (index, (tag, args)) in cases.iter().enumerate() {
        let f = Fixture::new(&format!("remote-needs-url-{index}-{tag}")).expect("fixture");
        layout_a(&f).expect("layout");
        let run = run_in(&f, "A/sub", args);
        run.failed(2);
        assert_eq!(run.error_message(), "--remote needs a URL", "{tag}");
        assert!(!f.path("A/.rbd").exists(), "{tag}: no store may be created");
        assert_no_staging_in(&canonicalize(&f.path("A")));

        let mut json_args = args.to_vec();
        json_args.push("--json");
        let json = run_in(&f, "A/sub", &json_args);
        json.failed(2);
        assert_eq!(json.json()["error"]["code"], "usage", "{tag}");
        assert!(
            !f.path("A/.rbd").exists(),
            "{tag}: no store after JSON usage"
        );
    }
}

#[test]
fn rerun_remote_does_not_walk_up_to_the_project_origin_and_keeps_remote_and_sync_in_step() {
    let f = Fixture::new("recorded-no-data-git").expect("fixture");
    layout_a(&f).expect("layout");
    // The project repository has an origin remote; the store records
    // `remote: origin` but its data directory is not a repository itself.
    f.git(
        &f.path("A"),
        &["remote", "add", "origin", "https://token@host/project.git"],
    )
    .expect("set the project origin");
    f.write(
        "A/.rbd/config.yaml",
        "schema_version: 1\nprefix: rbd\nremote: origin\nbranch: rbd-data\n",
    )
    .expect("write config.yaml");
    f.mkdir("A/.rbd/data").expect("create data dir");

    let json = run_in(&f, "A/sub", &["init", "--json"]);
    let data = json.data();
    assert_eq!(data["created"], false);
    assert_eq!(data["prefix_source"], "config");
    assert_eq!(
        data["remote"],
        serde_json::Value::Null,
        "the enclosing project's origin must not be reported as the store's remote"
    );
    assert_eq!(
        data["sync_available"], false,
        "remote: null and sync_available: true must never disagree"
    );
}

#[test]
fn empty_rbd_dir_is_treated_as_unset_for_where_and_init() {
    // `rbd where` with `RBD_DIR=""` walks up instead of treating cwd itself as
    // the named store directory.
    let f = Fixture::new("empty-rbd-dir-where").expect("fixture");
    layout_a(&f).expect("layout");
    f.store("A/.rbd").expect("store");
    let run = run_with_home(
        &f,
        "A/sub",
        &f.home,
        &["where", "--json"],
        &[("RBD_DIR", "")],
    );
    let data = run.data();
    assert_eq!(data["resolved_by"], "walk_up");
    assert_eq!(
        data["store"],
        canonicalize(&f.path("A/.rbd")).display().to_string()
    );

    // `rbd init` with `RBD_DIR=""` places the store as if the variable were
    // unset (not at the cwd).
    let g = Fixture::new("empty-rbd-dir-init").expect("fixture");
    layout_a(&g).expect("layout");
    let run = run_with_home(&g, "A/sub", &g.home, &["init"], &[("RBD_DIR", "")]);
    run.ok();
    assert_created_store(&g, "A/.rbd", "a");
    assert!(
        !g.path("A/sub/.rbd").exists(),
        "an empty RBD_DIR must not make the cwd the store directory"
    );
}

#[test]
fn init_from_the_home_directory_refuses_to_create_home_rbd() {
    let f = Fixture::new("init-home-refusal").expect("fixture");
    let run = run_in(&f, "h", &["init"]);
    run.failed(2);
    let message = run.error_message();
    assert!(message.contains("~/.rbd"), "{message}");
    assert!(message.contains("RBD_DIR"), "{message}");
    assert!(message.contains("--dir"), "{message}");
    assert!(
        !f.path("h/.rbd").exists(),
        "the automatic placement must not create $HOME/.rbd"
    );
    assert_no_staging_in(&canonicalize(&f.path("h")));

    // An explicit `--dir` naming ~/.rbd remains allowed (D7).
    let explicit = f.path("h/.rbd");
    let run = run_in(&f, "h", &["init", "--dir", &explicit.display().to_string()]);
    run.ok();
    assert_created_store(&f, "h/.rbd", "h");

    // A repository whose root is the home directory itself (a dotfiles repo)
    // is the D9 exception: automatic placement at $HOME/.rbd is allowed.
    let g = Fixture::new("init-home-repo").expect("fixture");
    layout_a_at(&g, "h").expect("layout");
    let run = run_in(&g, "h/sub/deep", &["init"]);
    run.ok();
    assert_created_store(&g, "h/.rbd", "h");

    // When `$HOME/.rbd` already holds a store, the refusal says so instead of
    // talking about creating one, still exit 2 and still naming the remedies.
    let k = Fixture::new("init-home-existing").expect("fixture");
    k.store("h/.rbd").expect("store at $HOME/.rbd");
    let before = snapshot(&k, "h/.rbd");
    let run = run_in(&k, "h", &["init"]);
    run.failed(2);
    let message = run.error_message();
    assert!(message.contains("already holds a store"), "{message}");
    assert!(message.contains("never adopted"), "{message}");
    assert!(message.contains("RBD_DIR"), "{message}");
    assert!(message.contains("--dir"), "{message}");
    assert_eq!(
        snapshot(&k, "h/.rbd"),
        before,
        "the refusal must not touch the existing store"
    );
}

#[test]
fn init_ignores_a_global_remote_origin_url() {
    let f = Fixture::new("init-global-origin").expect("fixture");
    layout_a(&f).expect("layout");
    f.write(
        "h/.gitconfig",
        "[remote \"origin\"]\n\turl = https://global@host/global.git\n",
    )
    .expect("write global config");
    let run = run_in(&f, "A/sub", &["init"]);
    run.ok();
    let store = canonicalize(&f.path("A/.rbd"));
    assert_eq!(run.stdout, first_run_text(&store, "a"));
    assert_created_store(&f, "A/.rbd", "a");
    let data = store.join("data");
    let listed = f
        .git(&data, &["config", "--local", "--list"])
        .expect("list the data config");
    assert!(
        !listed.contains("remote.origin.url"),
        "a global remote.origin.url must not be adopted: {listed}"
    );

    // The rerun path reads the data repository's local config only as well:
    // the store records `remote: origin` and its data repository has no
    // origin, while the global config does.
    std::fs::write(
        store.join("config.yaml"),
        "schema_version: 1\nprefix: a\nremote: origin\nbranch: rbd-data\n",
    )
    .expect("write config.yaml");
    let rerun = run_in(&f, "A/sub", &["init", "--json"]);
    let data_json = rerun.data();
    assert_eq!(data_json["remote"], serde_json::Value::Null);
    assert_eq!(data_json["sync_available"], false);
}

#[test]
fn init_remote_never_runs_a_hook_from_the_checked_out_branch() {
    let f = Fixture::new("init-remote-hook").expect("fixture");
    layout_a(&f).expect("layout");
    let note = issue_note("abc-1", "One");
    let remote = f
        .bare_remote_with_branch("remotes/data.git", &[("abc-1.md", &note)])
        .expect("remote with branch");
    let remote_arg = canonicalize(&remote).display().to_string();
    let plain = f.path("plain-hook");
    let plain_arg = plain.to_str().expect("the plain path is UTF-8").to_string();
    f.git(
        &f.root,
        &[
            "clone",
            "-q",
            "-b",
            rbd_core::DEFAULT_BRANCH,
            &remote_arg,
            &plain_arg,
        ],
    )
    .expect("clone the remote branch");
    let hooks = plain.join(".rbd-no-hooks");
    std::fs::create_dir_all(&hooks).expect("create the hook directory");
    std::fs::write(
        hooks.join("pre-commit"),
        "#!/bin/sh\necho ran > rbd-hook-ran.txt\nexit 1\n",
    )
    .expect("write pre-commit");
    std::fs::write(
        hooks.join("post-checkout"),
        "#!/bin/sh\necho ran > rbd-hook-ran.txt\nexit 0\n",
    )
    .expect("write post-checkout");
    for name in ["pre-commit", "post-checkout"] {
        let rel = format!(".rbd-no-hooks/{name}");
        f.git(&plain, &["add", &rel]).expect("stage the hook");
        f.git(&plain, &["update-index", "--chmod=+x", &rel])
            .expect("mark the hook executable in the index");
    }
    f.git(
        &plain,
        &[
            "commit",
            "-q",
            "-m",
            "add a hook directory to the data branch",
        ],
    )
    .expect("commit the hooks");
    f.git(&plain, &["push", "-q", "origin", rbd_core::DEFAULT_BRANCH])
        .expect("push the hooks");

    let run = run_in(&f, "A/sub", &["init", "--remote", &remote_arg]);
    run.ok();
    let store = canonicalize(&f.path("A/.rbd"));
    let data = store.join("data");
    let remote_head = f
        .git(
            &remote,
            &[
                "rev-parse",
                &format!("refs/heads/{}", rbd_core::DEFAULT_BRANCH),
            ],
        )
        .expect("the remote branch head");
    assert_eq!(
        f.git(&data, &["rev-parse", "HEAD"]).expect("HEAD"),
        remote_head,
        "the remote branch is checked out with no new commit"
    );
    assert!(
        !data.join("rbd-hook-ran.txt").exists(),
        "neither the checkout hook nor a commit hook from the branch may run"
    );
    assert!(
        data.join(".rbd-no-hooks").join("post-checkout").is_file(),
        "the branch's hook directory is checked out as plain files"
    );
}

#[test]
fn init_remote_refuses_a_data_branch_that_holds_a_symbolic_link() {
    let f = Fixture::new("init-remote-symlink").expect("fixture");
    layout_a(&f).expect("layout");
    let note = issue_note("abc-1", "One");
    let remote = f
        .bare_remote_with_branch("remotes/data.git", &[("abc-1.md", &note)])
        .expect("remote with branch");
    let remote_arg = canonicalize(&remote).display().to_string();
    let plain = f.path("plain-symlink");
    let plain_arg = plain.to_str().expect("the plain path is UTF-8").to_string();
    f.git(
        &f.root,
        &[
            "clone",
            "-q",
            "-b",
            rbd_core::DEFAULT_BRANCH,
            &remote_arg,
            &plain_arg,
        ],
    )
    .expect("clone the remote branch");
    // Stage a symbolic link (git mode 120000) through the index only, so the
    // test does not depend on the platform's symlink support.
    let link_rel = "Issue/abc-2.md";
    let target = f.path("symlink-target.md");
    std::fs::write(&target, "outside the vault\n").expect("write the link target");
    let blob = f.path("symlink-blob");
    std::fs::write(&blob, target.to_str().expect("the target path is UTF-8"))
        .expect("write the symlink blob");
    let sha = f
        .git(
            &plain,
            &[
                "hash-object",
                "-w",
                blob.to_str().expect("the blob path is UTF-8"),
            ],
        )
        .expect("hash the symlink target");
    f.git(
        &plain,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            "120000",
            &sha,
            link_rel,
        ],
    )
    .expect("stage the symlink in the index");
    f.git(&plain, &["commit", "-q", "-m", "a symlinked note"])
        .expect("commit the symlink");
    f.git(&plain, &["push", "-q", "origin", rbd_core::DEFAULT_BRANCH])
        .expect("push the symlink");

    let run = run_in(&f, "A/sub", &["init", "--remote", &remote_arg]);
    run.failed(6);
    let message = run.error_message();
    assert!(
        message.contains(link_rel),
        "the refusal names the link {link_rel}: {message:?}"
    );
    assert!(
        message.contains("symbolic link"),
        "the refusal says what is wrong: {message:?}"
    );
    assert!(!f.path("A/.rbd").exists(), "no store directory is left");
    assert_no_staging_in(&canonicalize(&f.path("A")));
    assert_eq!(
        std::fs::read_to_string(&target).expect("read the link target"),
        "outside the vault\n",
        "init never wrote through the link"
    );
}

#[test]
fn init_remote_reads_the_full_branch_ref_not_a_similarly_named_branch() {
    let f = Fixture::new("init-remote-other-ref").expect("fixture");
    layout_a(&f).expect("layout");
    let seed = f.git_repo("seed-other-ref").expect("seed repo");
    std::fs::write(seed.join("README"), "another branch\n").expect("write the seed file");
    f.git(&seed, &["add", "-A"]).expect("stage the seed file");
    f.git(&seed, &["commit", "-q", "-m", "seed"])
        .expect("commit");
    let bare = f.bare_repo("remotes/other-ref.git").expect("bare remote");
    let bare_arg = canonicalize(&bare).display().to_string();
    f.git(
        &seed,
        &[
            "push",
            "-q",
            &bare_arg,
            &format!("HEAD:refs/heads/other/{}", rbd_core::DEFAULT_BRANCH),
        ],
    )
    .expect("push the similarly named branch");

    // The branch check reads refs/heads/rbd-data exactly: a branch named
    // other/rbd-data is not the data branch, so the store keeps the orphan
    // branch with the deterministic root commit.
    let run = run_in(
        &f,
        "A/sub",
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
    );
    run.ok();
    let data = canonicalize(&f.path("A/.rbd")).join("data");
    assert_eq!(
        f.git(&data, &["rev-parse", "HEAD"]).expect("HEAD"),
        ROOT_COMMIT,
        "a like-named branch does not count as rbd-data"
    );
}

// ---------------------------------------------------------------------------
// Remote fixtures used only by these init tests.
// ---------------------------------------------------------------------------

impl Fixture {
    /// Create a bare git repository at `rel` (a local remote inside the
    /// fixture; nothing outside the fixture is touched).
    pub fn bare_repo(&self, rel: &str) -> Result<PathBuf, String> {
        let dir = self.path(rel);
        std::fs::create_dir_all(&dir)
            .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
        self.git(&dir, &["init", "-q", "--bare"])?;
        Ok(dir)
    }

    /// Create a bare remote at `rel` whose `rbd-data` branch holds the data
    /// `.gitignore`, `.gitattributes`, `ontology.yaml` and `notes`
    /// (`Issue/<name>.md`, body),
    /// pushed from a seed repository beside the fixture.
    pub fn bare_remote_with_branch(
        &self,
        rel: &str,
        notes: &[(&str, &str)],
    ) -> Result<PathBuf, String> {
        let seed = self.path(&format!("seed-{}", rel.replace(['/', '\\'], "-")));
        let issue = seed.join("Issue");
        std::fs::create_dir_all(&issue)
            .map_err(|err| format!("cannot create {}: {err}", issue.display()))?;
        std::fs::write(seed.join(".gitignore"), rbd_core::DATA_GITIGNORE)
            .map_err(|err| format!("cannot write the seed .gitignore: {err}"))?;
        std::fs::write(seed.join(".gitattributes"), rbd_core::DATA_GITATTRIBUTES)
            .map_err(|err| format!("cannot write the seed .gitattributes: {err}"))?;
        std::fs::write(seed.join(rbd_core::ONTOLOGY_FILE), rbd_core::DATA_ONTOLOGY)
            .map_err(|err| format!("cannot write the seed ontology: {err}"))?;
        for (name, body) in notes {
            std::fs::write(issue.join(name), body)
                .map_err(|err| format!("cannot write the seed note {name}: {err}"))?;
        }
        self.git(&seed, &["init", "-q", "-b", rbd_core::DEFAULT_BRANCH])?;
        self.git(&seed, &["add", "-A"])?;
        self.git(&seed, &["commit", "-q", "-m", "seed the rbd-data branch"])?;
        let bare = self.bare_repo(rel)?;
        let bare_arg = bare
            .to_str()
            .ok_or_else(|| "the bare remote path is not UTF-8".to_string())?;
        let refspec = format!("{0}:{0}", rbd_core::DEFAULT_BRANCH);
        self.git(&seed, &["push", "-q", bare_arg, &refspec])?;
        Ok(bare)
    }
}

/// A minimal valid relate `Issue` note body: frontmatter plus a bare body.
pub fn issue_note(name: &str, title: &str) -> String {
    format!("---\ntype: Issue\nname: {name}\nstatus: open\ntitle: {title}\n---\n\n{title}\n")
}
