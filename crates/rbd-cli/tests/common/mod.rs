//! Fixture generator for the store-resolution CLI tests
//! (`docs/design/store-resolution-tests.md`, sections 5 and 6). What the test
//! binaries share lives here; the scenario runner and the scenario-only layouts
//! live in `scenarios.rs`, and the init-only remote fixtures in `init.rs`. Each
//! test binary uses a subset of the helpers here and ignores the rest.
//!
//! Every scenario owns a fresh temporary directory with `Drop` cleanup.
//! Child git and rbd processes get every inherited `GIT_*` variable removed
//! (including `GIT_CONFIG_GLOBAL`, `GIT_CEILING_DIRECTORIES` and
//! `GIT_COMMON_DIR`), `RBD_DIR` removed, and `HOME`/`USERPROFILE` pointed at
//! the fixture home.

#![allow(dead_code)] // shared by several test binaries, each using a subset

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use rbd_core::{canonicalize, quote_shell_word, Config, DEFAULT_BRANCH, SCHEMA_VERSION};

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);

pub type BuildFn = fn(&Fixture) -> Result<(), String>;

/// One scenario's temporary directory `T` and its account home `T/h`.
pub struct Fixture {
    pub root: PathBuf,
    pub home: PathBuf,
}

impl Fixture {
    pub fn new(tag: &str) -> Result<Fixture, String> {
        let base = std::env::temp_dir()
            .canonicalize()
            .map_err(|err| format!("cannot canonicalize the temp dir: {err}"))?;
        let index = NEXT_FIXTURE.fetch_add(1, Ordering::SeqCst);
        let sanitized: String = tag
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        let root = base.join(format!(
            "rbd-scn-{}-{index}-{sanitized}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("h"))
            .map_err(|err| format!("cannot create the fixture dir: {err}"))?;
        let root = canonicalize(&root);
        let home = root.join("h");
        Ok(Fixture { root, home })
    }

    /// An absolute path inside the fixture, relative to `T`.
    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub fn mkdir(&self, rel: &str) -> Result<(), String> {
        let dir = self.path(rel);
        std::fs::create_dir_all(&dir)
            .map_err(|err| format!("cannot create {}: {err}", dir.display()))
    }

    pub fn write(&self, rel: &str, content: &str) -> Result<(), String> {
        let path = self.path(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
        }
        std::fs::write(&path, content)
            .map_err(|err| format!("cannot write {}: {err}", path.display()))
    }

    /// Create a store at `rel` through `Config::write()` with prefix `rbd`.
    pub fn store(&self, rel: &str) -> Result<(), String> {
        let dir = self.path(rel);
        std::fs::create_dir_all(&dir)
            .map_err(|err| format!("cannot create store dir {}: {err}", dir.display()))?;
        Config {
            schema_version: SCHEMA_VERSION,
            prefix: "rbd".to_string(),
            remote: String::new(),
            branch: DEFAULT_BRANCH.to_string(),
            unknown: Vec::new(),
        }
        .write(&dir)
        .map_err(|err| format!("cannot write config in {}: {err}", dir.display()))
    }

    /// Run git in `dir` with all inherited routing variables scrubbed and the
    /// fixture home in place. Returns trimmed stdout on success.
    pub fn git(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir).args(args);
        scrub_child_env(&mut cmd);
        cmd.env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "rbd test")
            .env("GIT_AUTHOR_EMAIL", "rbd-test@localhost")
            .env("GIT_COMMITTER_NAME", "rbd test")
            .env("GIT_COMMITTER_EMAIL", "rbd-test@localhost");
        let output = cmd
            .output()
            .map_err(|err| format!("cannot run git in {}: {err}", dir.display()))?;
        if !output.status.success() {
            return Err(format!(
                "git {args:?} in {} failed: {}",
                dir.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// Create an ordinary repository with one commit at `rel`.
    pub fn git_repo(&self, rel: &str) -> Result<PathBuf, String> {
        let dir = self.path(rel);
        std::fs::create_dir_all(&dir)
            .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
        self.git(&dir, &["init", "-q", "-b", "main"])?;
        self.git(&dir, &["commit", "-q", "--allow-empty", "-m", "init"])?;
        Ok(dir)
    }

    /// Add a detached linked worktree at `path` to the repository at `repo`.
    pub fn worktree_add(&self, repo: &Path, path: &Path) -> Result<(), String> {
        let path = path
            .to_str()
            .ok_or_else(|| "worktree path is not UTF-8".to_string())?;
        self.git(repo, &["worktree", "add", "-q", "--detach", path])?;
        Ok(())
    }

    /// Add a linked worktree at `path` on a new branch named after it (plain
    /// `git worktree add <path>`), as the layout B documentation has it.
    pub fn worktree_add_branch(&self, repo: &Path, path: &Path) -> Result<(), String> {
        let path = path
            .to_str()
            .ok_or_else(|| "worktree path is not UTF-8".to_string())?;
        self.git(repo, &["worktree", "add", "-q", path])?;
        Ok(())
    }

    /// Build a command for `binary` in `cwd` with the scrubbed environment; a
    /// test that wants to run it without waiting (the concurrent init
    /// scenario) spawns it itself.
    pub fn rbd_binary_command(
        &self,
        binary: &Path,
        args: &[String],
        cwd: &Path,
        home: &Path,
        env: &[(String, String)],
    ) -> Command {
        let mut cmd = Command::new(binary);
        cmd.current_dir(cwd).args(args);
        scrub_child_env(&mut cmd);
        cmd.env("HOME", home).env("USERPROFILE", home);
        for (key, value) in env {
            cmd.env(key, value);
        }
        cmd
    }

    /// Build the `rbd` command for `cwd` with the scrubbed environment; a test
    /// that wants to run it without waiting (the concurrent init scenario)
    /// spawns it itself.
    pub fn rbd_command(
        &self,
        args: &[String],
        cwd: &Path,
        home: &Path,
        env: &[(String, String)],
    ) -> Command {
        self.rbd_binary_command(Path::new(env!("CARGO_BIN_EXE_rbd")), args, cwd, home, env)
    }

    /// Run the `rbd` binary at `binary` in `cwd` with the scrubbed
    /// environment.
    pub fn run_rbd_binary(
        &self,
        binary: &Path,
        args: &[String],
        cwd: &Path,
        home: &Path,
        env: &[(String, String)],
    ) -> Result<Output, String> {
        self.rbd_binary_command(binary, args, cwd, home, env)
            .output()
            .map_err(|err| format!("cannot run rbd in {}: {err}", cwd.display()))
    }

    /// Run the built `rbd` binary in `cwd` with the scrubbed environment.
    pub fn rbd(
        &self,
        args: &[String],
        cwd: &Path,
        home: &Path,
        env: &[(String, String)],
    ) -> Result<Output, String> {
        self.run_rbd_binary(Path::new(env!("CARGO_BIN_EXE_rbd")), args, cwd, home, env)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Remove every inherited `GIT_*`, `RBD_DIR`, `HOME` and `USERPROFILE` from a
/// child process so the harness controls what it sees.
fn scrub_child_env(cmd: &mut Command) {
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("GIT_") || name == "RBD_DIR" || name == "HOME" || name == "USERPROFILE"
        {
            cmd.env_remove(&key);
        }
    }
}

/// The result of one finished `rbd` child: exit code and both streams.
pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    pub fn from_output(output: Output) -> Run {
        Run {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        }
    }

    pub fn ok(&self) -> &Run {
        assert_eq!(
            self.code, 0,
            "expected exit 0, got {}\nstdout: {:?}\nstderr: {:?}",
            self.code, self.stdout, self.stderr
        );
        self
    }

    pub fn failed(&self, code: i32) -> &Run {
        assert_eq!(
            self.code, code,
            "expected exit {code}, got {}\nstdout: {:?}\nstderr: {:?}",
            self.code, self.stdout, self.stderr
        );
        self
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|err| {
            panic!(
                "stdout is not JSON ({err}): {:?}; stderr {:?}",
                self.stdout, self.stderr
            )
        })
    }
}

/// Run `rbd` in `cwd` as `actor`.
pub fn run_as(f: &Fixture, cwd: &Path, args: &[&str], actor: &str) -> Run {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let env = [("RBD_ACTOR".to_string(), actor.to_string())];
    let output = f.rbd(&args, cwd, &f.home, &env).expect("run rbd");
    Run::from_output(output)
}

/// Run the `rbd` binary at `binary` in `cwd` as `actor`.
pub fn run_as_binary(f: &Fixture, binary: &Path, cwd: &Path, args: &[&str], actor: &str) -> Run {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let env = [("RBD_ACTOR".to_string(), actor.to_string())];
    let output = f
        .run_rbd_binary(binary, &args, cwd, &f.home, &env)
        .expect("run rbd");
    Run::from_output(output)
}

/// Create an issue in `cwd` and return its id.
pub fn create_issue(f: &Fixture, cwd: &Path, title: &str, actor: &str) -> String {
    let run = run_as(f, cwd, &["--json", "create", title], actor);
    run.ok();
    run.json()["data"]["id"]
        .as_str()
        .expect("the created issue id")
        .to_string()
}

/// `rbd show <id> --json` in `cwd`: the issue's data object.
pub fn show(f: &Fixture, cwd: &Path, id: &str) -> serde_json::Value {
    let args = vec!["--json".to_string(), "show".to_string(), id.to_string()];
    let output = f.rbd(&args, cwd, &f.home, &[]).expect("run rbd show");
    let run = Run::from_output(output);
    run.ok();
    run.json()["data"].clone()
}

/// Layout **A** (ordinary): `T/A` with `.git/` and `sub/deep/`, plus the
/// linked worktree at `T/A-wt` (with `A-wt/sub`).
pub fn layout_a(f: &Fixture) -> Result<(), String> {
    let repo = f.git_repo("A")?;
    f.mkdir("A/sub/deep")?;
    f.worktree_add(&repo, &f.path("A-wt"))?;
    f.mkdir("A-wt/sub")?;
    Ok(())
}

/// An ordinary repository at `T/<rel>` with `sub/deep/` and no worktree.
pub fn layout_a_at(f: &Fixture, rel: &str) -> Result<(), String> {
    f.git_repo(rel)?;
    f.mkdir(&format!("{rel}/sub/deep"))?;
    Ok(())
}

/// Layout **B** (bare container) at `T/<rel>`: `.git` with `core.bare=true`
/// and linked worktrees `<rel>/main` and `<rel>/feat`.
pub fn layout_b_at(f: &Fixture, rel: &str) -> Result<(), String> {
    let repo = f.path(rel);
    std::fs::create_dir_all(&repo)
        .map_err(|err| format!("cannot create {}: {err}", repo.display()))?;
    f.git(&repo, &["init", "-q", "-b", "main"])?;
    f.git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"])?;
    f.git(&repo, &["config", "core.bare", "true"])?;
    f.worktree_add(&repo, &f.path(&format!("{rel}/main")))?;
    // The documented layout has `feat` on its own branch, not detached.
    f.worktree_add_branch(&repo, &f.path(&format!("{rel}/feat")))?;
    Ok(())
}

/// Layout **B** at `T/B`.
pub fn layout_b(f: &Fixture) -> Result<(), String> {
    layout_b_at(f, "B")
}

/// Layout **C** (true bare): `T/C.git` (bare) and the linked worktree
/// `T/C-wt`.
pub fn layout_c(f: &Fixture) -> Result<(), String> {
    let source = f.git_repo("src")?;
    let bare = f.path("C.git");
    let args = [
        "clone",
        "-q",
        "--bare",
        source.to_str().ok_or("non-UTF-8 source path")?,
        bare.to_str().ok_or("non-UTF-8 bare path")?,
    ];
    f.git(&f.root, &args)?;
    f.worktree_add(&bare, &f.path("C-wt"))?;
    Ok(())
}

/// Layout **X** (no repository): the plain directory `T/X`.
pub fn layout_x(f: &Fixture) -> Result<(), String> {
    f.mkdir("X")
}

/// Layout **J1** (colocated jj): layout A at `T/J` plus an empty `.jj/`
/// beside `.git/`.
pub fn layout_j1(f: &Fixture) -> Result<(), String> {
    layout_a_at(f, "J")?;
    f.worktree_add(&f.path("J"), &f.path("J-wt"))?;
    f.mkdir("J-wt/sub")?;
    f.mkdir("J/.jj")
}

/// Layout **J3** (jj without git): `T/J/main/.jj/repo` is a directory and
/// `T/J/ws/.jj/repo` is a file naming `../../main/.jj/repo`; no `.git`
/// anywhere.
pub fn layout_j3(f: &Fixture) -> Result<(), String> {
    f.mkdir("J/main/.jj/repo")?;
    f.mkdir("J/main/sub")?;
    f.mkdir("J/ws/sub")?;
    f.write("J/ws/.jj/repo", "../../main/.jj/repo\n")
}

/// Add one `created_by: 'bulk'` edge between two seeded Issues, for the scale
/// fixtures.
pub fn seed_edge(
    conn: &mut relate::Connection,
    from: &str,
    to: &str,
    label: &str,
    at: &str,
) -> Result<(), rbd_core::Error> {
    let mut params = std::collections::BTreeMap::new();
    params.insert("from".to_string(), relate::Value::String(from.into()));
    params.insert("to".to_string(), relate::Value::String(to.into()));
    params.insert("at".to_string(), relate::Value::String(at.into()));
    conn.query_with_params(
        &format!(
            "MATCH (a:Issue {{name: $from}}), (b:Issue {{name: $to}}) \
             CREATE (a)-[:{label} {{created_at: $at, created_by: 'bulk'}}]->(b)"
        ),
        params,
    )
    .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
    Ok(())
}

/// Seed the step 4 scale fixture in one transaction: 2,000 issues and 2,500
/// edges (1,000 `BLOCKS`, 500 `WAITS_FOR`, 1,000 `PARENT_OF`). The fixture
/// leaves 500 issues ready.
pub fn seed_scale_graph(conn: &mut relate::Connection, now: &str) -> Result<(), rbd_core::Error> {
    for index in 0..2_000 {
        let mut params = std::collections::BTreeMap::new();
        params.insert(
            "name".to_string(),
            relate::Value::String(format!("rbd-{index:04x}").as_str().into()),
        );
        params.insert(
            "title".to_string(),
            relate::Value::String(format!("Issue number {index}").as_str().into()),
        );
        params.insert("at".to_string(), relate::Value::String(now.into()));
        conn.query_with_params(
            "CREATE (:Issue {name: $name, title: $title, status: 'open', priority: 2, \
             type: 'task', created_at: $at, updated_at: $at, created_by: 'bulk'})",
            params,
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
    }
    for index in 0..1_000 {
        seed_edge(
            conn,
            &format!("rbd-{index:04x}"),
            &format!("rbd-{:04x}", index + 1000),
            "BLOCKS",
            now,
        )?;
    }
    for index in 0..500 {
        seed_edge(
            conn,
            &format!("rbd-{index:04x}"),
            &format!("rbd-{:04x}", index + 1500),
            "WAITS_FOR",
            now,
        )?;
    }
    for index in 0..1_000 {
        seed_edge(
            conn,
            &format!("rbd-{index:04x}"),
            &format!("rbd-{:04x}", index + 1000),
            "PARENT_OF",
            now,
        )?;
    }
    Ok(())
}

/// A free-standing bare repository at `rel`, usable as the `origin` remote of
/// a sync (local bare remotes in temp directories only; no network).
pub fn bare_remote(f: &Fixture, rel: &str) -> Result<PathBuf, String> {
    let dir = f.path(rel);
    std::fs::create_dir_all(&dir)
        .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
    f.git(&dir, &["init", "-q", "--bare"])?;
    Ok(dir)
}

/// Every non-ignored file under the data work tree `data` — notes,
/// `.gitignore`, `.gitattributes`, `ontology.yaml` — as vault-relative path
/// (forward slashes) to bytes, for byte-identity assertions. The repository
/// (`.git/`), `init`'s hooks directory (`.rbd-no-hooks`), relate's local cache
/// (`.relate/`, `.relate.lock`, `.relate.writer`) and the paths the vault's
/// `.gitignore` ignores (`Wisp/`, `index.md`, `log.md`, `**/index.md`) are
/// skipped.
pub fn read_tree(data: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut tree = BTreeMap::new();
    walk_tree(data, "", &mut tree);
    tree
}

fn walk_tree(root: &Path, rel: &str, out: &mut BTreeMap<String, Vec<u8>>) {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    let entries = std::fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|err| panic!("cannot list {}: {err}", dir.display()));
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let path = entry.path();
        if path.is_dir() {
            if is_ignored_dir(&name) {
                continue;
            }
            walk_tree(root, &child, out);
        } else if path.is_file() {
            if is_ignored_file(&name) {
                continue;
            }
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
            out.insert(child, bytes);
        }
    }
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(name, ".git" | ".relate" | ".rbd-no-hooks" | "Wisp")
}

fn is_ignored_file(name: &str) -> bool {
    matches!(
        name,
        ".relate.lock" | ".relate.writer" | "index.md" | "log.md"
    )
}

/// The `rbd-git-service-helper` example binary, in the `examples/` directory
/// beside the built `rbd` binary, whatever directory cargo placed the test
/// binary in.
pub fn service_helper() -> PathBuf {
    let mut exe = PathBuf::from(env!("CARGO_BIN_EXE_rbd"));
    exe.pop(); // the profile directory
    exe.push("examples");
    exe.push(format!(
        "rbd-git-service-helper{}",
        std::env::consts::EXE_SUFFIX
    ));
    assert!(
        exe.is_file(),
        "the git service helper example is missing at {}; build the examples with `cargo build -p rbd-cli --examples` or run `cargo test --workspace`",
        exe.display()
    );
    exe
}

/// The `GIT_CONFIG_*` environment pairs that point `remote.origin.<service>`
/// (`uploadpack` for fetch and ls-remote, `receivepack` for push) at the git
/// service helper, gated on `signal`. `git_remote_command` leaves
/// `GIT_CONFIG*` alone, so the env reaches the rbd child's git calls.
pub fn service_env(service: &str, signal: &Path) -> Vec<(String, String)> {
    let mode = match service {
        "uploadpack" => "upload-pack",
        "receivepack" => "receive-pack",
        other => panic!("unknown git service {other:?}"),
    };
    let helper = service_helper();
    let helper = helper
        .to_str()
        .unwrap_or_else(|| panic!("the helper path is not UTF-8: {}", helper.display()));
    let signal = signal
        .to_str()
        .unwrap_or_else(|| panic!("the signal path is not UTF-8: {}", signal.display()));
    let command = format!(
        "{} {} {mode}",
        quote_shell_word(helper),
        quote_shell_word(signal)
    );
    vec![
        ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
        (
            "GIT_CONFIG_KEY_0".to_string(),
            format!("remote.origin.{service}"),
        ),
        ("GIT_CONFIG_VALUE_0".to_string(), command),
    ]
}

/// The vault's `.gitignore` patterns and the predicates `read_tree` uses must
/// stay in step: a pattern added to `DATA_GITIGNORE` without its name in
/// `is_ignored_dir` or `is_ignored_file` fails here instead of silently
/// leaking an ignored file into a tree comparison.
#[test]
fn read_tree_ignores_every_vault_gitignore_pattern() {
    for line in rbd_core::DATA_GITIGNORE.lines() {
        let pattern = line.trim();
        if pattern.is_empty() || pattern.starts_with('#') {
            continue;
        }
        let (pattern, dir_only) = match pattern.strip_suffix('/') {
            Some(dir) => (dir, true),
            None => (pattern, false),
        };
        // `**/index.md` matches by file name at any depth, like `index.md`.
        let name = pattern.rsplit('/').next().expect("a pattern has a name");
        if dir_only {
            assert!(
                is_ignored_dir(name),
                "the vault .gitignore directory pattern {pattern:?} is not covered by is_ignored_dir"
            );
        } else {
            assert!(
                is_ignored_file(name),
                "the vault .gitignore file pattern {pattern:?} is not covered by is_ignored_file"
            );
        }
    }
}
