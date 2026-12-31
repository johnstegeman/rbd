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
//!
//! The sync suites' harness lives here too: `two_clones` and `assert_converged`,
//! the `issue_note_with` note builder and the `Job` child-process harness whose
//! waits are all bounded (a gated invocation is released through the
//! `rbd-git-service-helper` example with `service_env`).

#![allow(dead_code)] // shared by several test binaries, each using a subset

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use rbd_core::{
    canonicalize, quote_shell_word, render_note, Config, Note, Prop, DEFAULT_BRANCH, SCHEMA_VERSION,
};

use relate::Value;

use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);

/// The actor of clone A.
pub const ACTOR_A: &str = "ada";
/// The actor of clone B.
pub const ACTOR_B: &str = "grace";
/// The actor of clone C.
pub const ACTOR_C: &str = "heidi";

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

    /// The text form of an error: stderr after rbd's `error: ` prefix.
    pub fn error_message(&self) -> String {
        let trimmed = self.stderr.trim_end();
        trimmed
            .strip_prefix("error: ")
            .unwrap_or_else(|| panic!("stderr is not an rbd error message: {:?}", self.stderr))
            .to_string()
    }
}

// --- the MCP test harness --------------------------------------------------
//
// `mcp_protocol.rs` and `mcp_molecules.rs` drive the `rbd mcp` server over
// stdio through a real rmcp client: start the child, open the handshake, call
// one tool.

/// The `rbd mcp` child for `f` with extra server arguments and environment.
pub fn mcp_command(
    f: &Fixture,
    cwd: &Path,
    extra: &[&str],
    env: &[(&str, &str)],
) -> tokio::process::Command {
    let mut args: Vec<String> = vec!["mcp".to_string()];
    args.extend(extra.iter().map(|a| a.to_string()));
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    tokio::process::Command::from(f.rbd_command(&args, cwd, &f.home, &env))
}

/// Start an `rbd mcp` child with `extra` server arguments and `env`, and open
/// the handshake.
pub async fn connect_env(
    f: &Fixture,
    cwd: &Path,
    extra: &[&str],
    env: &[(&str, &str)],
) -> RunningService<RoleClient, ()> {
    let transport = TokioChildProcess::new(mcp_command(f, cwd, extra, env)).expect("spawn rbd mcp");
    ().serve(transport).await.expect("MCP handshake")
}

/// Start an `rbd mcp` child for `f` as actor `ada` with extra server arguments.
pub async fn connect(f: &Fixture, cwd: &Path, extra: &[&str]) -> RunningService<RoleClient, ()> {
    connect_env(f, cwd, extra, &[("RBD_ACTOR", ACTOR_A)]).await
}

/// Call one tool by name with a JSON object of arguments.
pub async fn call(
    client: &RunningService<RoleClient, ()>,
    name: &str,
    args: serde_json::Value,
) -> CallToolResult {
    let mut params = CallToolRequestParams::new(name.to_string());
    if let serde_json::Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    client.call_tool(params).await.expect("tools/call")
}

/// The `structuredContent` of a successful tool result, panicking on an error
/// result.
pub fn data(result: &CallToolResult) -> serde_json::Value {
    assert_eq!(
        result.is_error,
        Some(false),
        "tool error: {:?}",
        result.structured_content
    );
    result
        .structured_content
        .clone()
        .expect("structuredContent")
}

/// Run `rbd` in `cwd` as `actor`.
pub fn run_as(f: &Fixture, cwd: &Path, args: &[&str], actor: &str) -> Run {
    run_as_env(f, cwd, args, actor, &[])
}

/// Run `rbd` in `cwd` as `actor` with extra environment `pairs` (for example
/// `RBD_FORMULA_PATH`).
pub fn run_as_env(
    f: &Fixture,
    cwd: &Path,
    args: &[&str],
    actor: &str,
    extra: &[(String, String)],
) -> Run {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let mut env = vec![("RBD_ACTOR".to_string(), actor.to_string())];
    env.extend_from_slice(extra);
    let output = f.rbd(&args, cwd, &f.home, &env).expect("run rbd");
    Run::from_output(output)
}

/// Run `rbd` in `cwd` as `actor` with `input` piped to its stdin.
pub fn run_with_stdin(f: &Fixture, cwd: &Path, args: &[&str], actor: &str, input: &str) -> Run {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let env = [("RBD_ACTOR".to_string(), actor.to_string())];
    let mut child = f
        .rbd_command(&args, cwd, &f.home, &env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rbd");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    Run::from_output(child.wait_with_output().expect("wait rbd"))
}

/// Run `rbd --json <args>` in `cwd` as [`ACTOR_A`], expect exit 0 and return
/// the parsed JSON envelope.
pub fn ok_json(f: &Fixture, cwd: &Path, args: &[&str]) -> serde_json::Value {
    let mut full = vec!["--json"];
    full.extend_from_slice(args);
    let run = run_as(f, cwd, &full, ACTOR_A);
    run.ok();
    run.json()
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

/// Create an issue in `cwd` as `actor` with extra `create` flags (for example
/// `--set-metadata k=v`) and return its id.
pub fn create_with_metadata(
    f: &Fixture,
    cwd: &Path,
    title: &str,
    flags: &[&str],
    actor: &str,
) -> String {
    let mut args = vec!["--json", "create", title];
    args.extend_from_slice(flags);
    let run = run_as(f, cwd, &args, actor);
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

/// Run `rbd` in `cwd` with no actor set.
pub fn run_in(f: &Fixture, cwd: &str, args: &[&str]) -> Run {
    let cwd_path = f.path(cwd);
    assert!(cwd_path.is_dir(), "cwd {cwd:?} does not exist");
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let output = f.rbd(&args, &cwd_path, &f.home, &[]).expect("run rbd");
    Run::from_output(output)
}

/// Run `rbd sync` in `cwd` as `actor`, expecting exit 0.
pub fn sync_ok(f: &Fixture, cwd: &Path, actor: &str) -> Run {
    let run = run_as(f, cwd, &["sync"], actor);
    run.ok();
    run
}

/// `rbd --json list --all` in `cwd`: the digest array of the whole store.
pub fn list_all(f: &Fixture, cwd: &Path) -> serde_json::Value {
    let args = vec![
        "--json".to_string(),
        "list".to_string(),
        "--all".to_string(),
    ];
    let output = f.rbd(&args, cwd, &f.home, &[]).expect("run rbd list");
    let run = Run::from_output(output);
    run.ok();
    run.json()["data"].clone()
}

/// The gate objects of `rbd --json gate list <extra...>`, in order.
pub fn gate_list(f: &Fixture, cwd: &Path, extra: &[&str]) -> Vec<serde_json::Value> {
    let mut args = vec!["gate", "list"];
    args.extend_from_slice(extra);
    ok_json(f, cwd, &args)["data"]
        .as_array()
        .unwrap_or_else(|| panic!("gate list data is not an array"))
        .clone()
}

/// Two clones of one store, both synced with one local bare remote.
pub struct TwoClones {
    /// A's working directory (`<repo>/sub`), where `rbd` runs.
    pub a: PathBuf,
    /// B's working directory (`<repo>/sub`), where `rbd` runs.
    pub b: PathBuf,
    /// The bare remote both clones sync with.
    pub bare: PathBuf,
    /// A's store directory (`<repo>/.rbd`).
    pub store_a: PathBuf,
    /// B's store directory (`<repo>/.rbd`).
    pub store_b: PathBuf,
    /// A's data work tree (`<store>/data`), the repository git merges in.
    pub data_a: PathBuf,
    /// B's data work tree (`<store>/data`).
    pub data_b: PathBuf,
}

impl TwoClones {
    /// Every check a scenario ends with; see [`assert_converged`].
    pub fn assert_converged(&self, f: &Fixture, context: &str) {
        assert_converged(f, &self.a, &self.b, &self.data_a, &self.data_b, context);
    }
}

/// Create two clones at `A-<tag>` and `B-<tag>` against one bare remote at
/// `remotes/<tag>.git`, both with the store prefix `rbd`: A runs
/// `init --remote <bare>` and syncs (publishing the orphan branch), B runs the
/// same `init` and syncs (fetching it).
pub fn two_clones(f: &Fixture, tag: &str) -> TwoClones {
    two_clones_with_prefix(f, tag, "rbd")
}

/// [`two_clones`] with the store prefix `prefix` instead of `rbd`: every clone
/// is initialised with `init --remote <bare> --prefix <prefix>`.
pub fn two_clones_with_prefix(f: &Fixture, tag: &str, prefix: &str) -> TwoClones {
    let a_rel = format!("A-{tag}");
    let b_rel = format!("B-{tag}");
    layout_a_at(f, &a_rel).expect("layout A");
    layout_a_at(f, &b_rel).expect("layout B");
    let bare = bare_remote(f, &format!("remotes/{tag}.git")).expect("bare remote");
    let a = f.path(&format!("{a_rel}/sub"));
    let b = f.path(&format!("{b_rel}/sub"));
    let store_a = f.path(&format!("{a_rel}/.rbd"));
    let store_b = f.path(&format!("{b_rel}/.rbd"));
    let data_a = store_a.join("data");
    let data_b = store_b.join("data");
    let bare_arg = bare
        .to_str()
        .expect("the bare remote path is UTF-8")
        .to_string();

    run_as(
        f,
        &a,
        &["init", "--remote", &bare_arg, "--prefix", prefix],
        ACTOR_A,
    )
    .ok();
    sync_ok(f, &a, ACTOR_A);
    run_as(
        f,
        &b,
        &["init", "--remote", &bare_arg, "--prefix", prefix],
        ACTOR_B,
    )
    .ok();
    sync_ok(f, &b, ACTOR_B);

    TwoClones {
        a,
        b,
        bare,
        store_a,
        store_b,
        data_a,
        data_b,
    }
}

/// Every check a scenario ends with (design section 7): byte-identical data
/// trees, clean git status in both clones, no conflict markers in any note,
/// and `rbd list` agreeing in both stores.
pub fn assert_converged(
    f: &Fixture,
    a: &Path,
    b: &Path,
    data_a: &Path,
    data_b: &Path,
    context: &str,
) {
    let tree_a = read_tree(data_a);
    let tree_b = read_tree(data_b);
    assert_eq!(
        tree_a, tree_b,
        "{context}: the two clones' data trees must be byte-identical"
    );
    for (name, data) in [("A", data_a), ("B", data_b)] {
        assert_eq!(
            f.git(data, &["status", "--porcelain"]).expect("git status"),
            "",
            "{context}: {name}'s data work tree must be clean"
        );
    }
    for (name, tree) in [("A", &tree_a), ("B", &tree_b)] {
        for (path, bytes) in tree {
            if !path.ends_with(".md") {
                continue;
            }
            let text = String::from_utf8_lossy(bytes);
            for (index, line) in text.lines().enumerate() {
                assert!(
                    !line.starts_with("<<<<<<<") && !line.starts_with(">>>>>>>"),
                    "{context}: {name}: {path} line {} is a conflict marker: {line:?}",
                    index + 1
                );
            }
        }
    }
    assert_eq!(
        list_all(f, a),
        list_all(f, b),
        "{context}: `rbd list` must agree in both clones"
    );
}

/// The canonical note relate writes for one Issue with the given identity,
/// title and clock, every other property equal (what `rbd create` writes for
/// a plain issue).
pub fn issue_note_with(
    name: &str,
    created_at: &str,
    created_by: &str,
    title: &str,
    updated_at: &str,
) -> Vec<u8> {
    let mut props = BTreeMap::new();
    props.insert("created_at".to_string(), Prop::Text(created_at.to_string()));
    props.insert("created_by".to_string(), Prop::Text(created_by.to_string()));
    props.insert("priority".to_string(), Prop::Int(2));
    props.insert("status".to_string(), Prop::Text("open".to_string()));
    props.insert("title".to_string(), Prop::Text(title.to_string()));
    props.insert("type".to_string(), Prop::Text("task".to_string()));
    props.insert("updated_at".to_string(), Prop::Text(updated_at.to_string()));
    let note = Note {
        label: "Issue".to_string(),
        name: name.to_string(),
        props,
        edges: BTreeMap::new(),
    };
    render_note(&note).expect("render the canonical note")
}

/// The longest any bounded wait for a child process runs: long enough for a
/// slow machine, far shorter than any CI timeout.
pub const JOB_DEADLINE: Duration = Duration::from_secs(60);

/// How often a bounded wait looks at the file system or a child process.
pub const JOB_POLL: Duration = Duration::from_millis(10);

static NEXT_JOB: AtomicUsize = AtomicUsize::new(0);

/// A running `rbd` child whose output goes to files (so neither side can block
/// on a pipe) and whose waits are all bounded.
pub struct Job {
    child: Child,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Job {
    /// Spawn `rbd` in `cwd` with `env`, writing its stdout and stderr to fresh
    /// files under the fixture.
    pub fn spawn(f: &Fixture, cwd: &Path, args: &[&str], env: &[(String, String)]) -> Job {
        assert!(cwd.is_dir(), "cwd {} does not exist", cwd.display());
        let out_dir = f.path("out");
        std::fs::create_dir_all(&out_dir).expect("create the output directory");
        let index = NEXT_JOB.fetch_add(1, Ordering::SeqCst);
        let stdout = out_dir.join(format!("{index}.out"));
        let stderr = out_dir.join(format!("{index}.err"));
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let child = f
            .rbd_command(&args, cwd, &f.home, env)
            .stdin(Stdio::null())
            .stdout(Stdio::from(
                File::create(&stdout).expect("create the stdout file"),
            ))
            .stderr(Stdio::from(
                File::create(&stderr).expect("create the stderr file"),
            ))
            .spawn()
            .expect("spawn rbd");
        Job {
            child,
            stdout,
            stderr,
        }
    }

    /// Run `rbd` to completion, bounded.
    pub fn run(f: &Fixture, cwd: &Path, args: &[&str], env: &[(String, String)]) -> Run {
        Job::spawn(f, cwd, args, env).finish()
    }

    /// Wait until a gated invocation other than `previous` is waiting at the
    /// gate, bounded; returns the new gate token.
    pub fn wait_for_gate(&mut self, ready: &Path, previous: Option<&str>, what: &str) -> String {
        let mut token = None;
        self.wait_until(
            || match ready_token(ready) {
                Some(current) if previous != Some(current.as_str()) => {
                    token = Some(current);
                    true
                }
                _ => false,
            },
            what,
            &format!("no new invocation waited at {}", ready.display()),
        );
        token.expect("the gate token was recorded")
    }

    /// Wait until `done` holds, bounded; on timeout kill the child and fail
    /// with `detail` and the child's captured output.
    pub fn wait_until(&mut self, mut done: impl FnMut() -> bool, what: &str, detail: &str) {
        let deadline = Instant::now() + JOB_DEADLINE;
        while !done() {
            if Instant::now() >= deadline {
                self.abandon(&format!(
                    "timed out after {} s waiting for {what}: {detail}",
                    JOB_DEADLINE.as_secs()
                ));
            }
            sleep(JOB_POLL);
        }
    }

    /// Kill the child and fail with its captured output, so a blocked wait is
    /// diagnosable.
    pub fn abandon(&mut self, message: &str) -> ! {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let stdout = std::fs::read_to_string(&self.stdout).unwrap_or_default();
        let stderr = std::fs::read_to_string(&self.stderr).unwrap_or_default();
        panic!("{message}\nchild stdout: {stdout:?}\nchild stderr: {stderr:?}");
    }

    /// Wait for the child to exit, bounded.
    pub fn finish(mut self) -> Run {
        let deadline = Instant::now() + JOB_DEADLINE;
        loop {
            match self.child.try_wait().expect("poll the rbd child") {
                Some(status) => {
                    return Run {
                        code: status.code().unwrap_or(-1),
                        stdout: std::fs::read_to_string(&self.stdout).unwrap_or_default(),
                        stderr: std::fs::read_to_string(&self.stderr).unwrap_or_default(),
                    };
                }
                None => {
                    if Instant::now() >= deadline {
                        self.abandon(&format!(
                            "the rbd child did not exit within {} s",
                            JOB_DEADLINE.as_secs()
                        ));
                    }
                    sleep(JOB_POLL);
                }
            }
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // A job dropped without `finish` (an assertion failed while the child
        // was blocked at the gate) must not leave the child behind.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The `<signal-file>.ready` sidecar the git service helper creates while it
/// waits at the gate.
pub fn ready_of(signal: &Path) -> PathBuf {
    let mut name = signal.as_os_str().to_os_string();
    name.push(".ready");
    PathBuf::from(name)
}

/// The token the waiting helper wrote into `<signal-file>.ready`, or `None`
/// while no invocation is waiting at the gate.
pub fn ready_token(ready: &Path) -> Option<String> {
    let token = std::fs::read_to_string(ready).ok()?;
    let token = token.trim().to_string();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Release one gated invocation. The helper consumes the signal, so each gate
/// needs its own write.
pub fn touch(path: &Path) {
    std::fs::write(path, b"")
        .unwrap_or_else(|err| panic!("cannot touch {}: {err}", path.display()));
}

/// `(key, value)` pairs as the `env` slices the fixture runners take.
pub fn env_pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|&(key, value)| (key.to_string(), value.to_string()))
        .collect()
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
/// (`.git/`), relate's local cache (`.relate/`, `.relate.lock`,
/// `.relate.writer`) and the paths the vault's `.gitignore` ignores (`Wisp/`,
/// `index.md`, `log.md`, `**/index.md`) are skipped.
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
    matches!(name, ".git" | ".relate" | "Wisp")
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

/// A text parameter value for a raw relate query.
pub fn text_param(value: &str) -> Value {
    Value::String(value.into())
}

/// The parameter map for a raw relate query.
pub fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

/// Insert one fixed-name `Issue` node with fixed timestamps, straight into the
/// graph (issue ids carry a random nonce, so a seeded golden store's ids are
/// fixed by inserting them rather than by `create_issue`).
#[allow(clippy::too_many_arguments)]
pub fn insert_issue(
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

/// The golden file's path under `tests/golden/`.
pub fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden")
        .join(name)
}

/// Compare `actual` against the golden file `name`, or write it when
/// `bless_env` is set in the environment (`RBD_BLESS_PRIME`,
/// `RBD_BLESS_EXPORT`). `test` names the CLI test binary for the regeneration
/// hint.
pub fn compare_golden(bless_env: &str, test: &str, name: &str, actual: &str) {
    let path = golden_path(name);
    let regenerate = format!("{bless_env}=1 cargo test -p rbd-cli --test {test}");
    if std::env::var_os(bless_env).is_some() {
        std::fs::create_dir_all(path.parent().expect("golden dir")).expect("create golden dir");
        std::fs::write(&path, actual).expect("write golden file");
        eprintln!("blessed {}", path.display());
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "read {}: {err} (regenerate with {regenerate})",
            path.display()
        )
    });
    assert_eq!(
        actual,
        expected,
        "{} differs from the golden file (regenerate with {regenerate})",
        path.display()
    );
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
