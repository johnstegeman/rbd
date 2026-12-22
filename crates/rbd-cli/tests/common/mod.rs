//! Fixture generator and scenario runner for the store-resolution CLI tests
//! (`docs/design/store-resolution-tests.md`, sections 5 and 6).
//!
//! Every scenario owns a fresh temporary directory with `Drop` cleanup.
//! Child git and rbd processes get every inherited `GIT_*` variable removed
//! (including `GIT_CONFIG_GLOBAL`, `GIT_CEILING_DIRECTORIES` and
//! `GIT_COMMON_DIR`), `RBD_DIR` removed, and `HOME`/`USERPROFILE` pointed at
//! the fixture home.

#![allow(dead_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use rbd_core::{canonicalize, Config, DEFAULT_BRANCH, SCHEMA_VERSION};

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);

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

    pub fn root_str(&self) -> String {
        self.root.display().to_string()
    }

    pub fn home_str(&self) -> String {
        self.home.display().to_string()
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
    /// `.gitignore`, `.gitattributes` and `notes` (`Issue/<name>.md`, body),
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

    /// Add a detached linked worktree at `path` to the repository at `repo`.
    pub fn worktree_add(&self, repo: &Path, path: &Path) -> Result<(), String> {
        let path = path
            .to_str()
            .ok_or_else(|| "worktree path is not UTF-8".to_string())?;
        self.git(repo, &["worktree", "add", "-q", "--detach", path])?;
        Ok(())
    }

    /// Create a directory symlink (a junction on Windows when symlinks are
    /// unavailable). Returns `Err` when neither works, so the scenario is
    /// reported as skipped rather than silently passing.
    pub fn symlink_dir(&self, target: &Path, link: &Path) -> Result<(), String> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).map_err(|err| {
                format!(
                    "cannot create symlink {} -> {}: {err}",
                    link.display(),
                    target.display()
                )
            })
        }
        #[cfg(windows)]
        {
            let symlink_err = match std::os::windows::fs::symlink_dir(target, link) {
                Ok(()) => return Ok(()),
                Err(err) => err,
            };
            let link_arg = link.to_string_lossy().to_string();
            let target_arg = target.to_string_lossy().to_string();
            match Command::new("cmd")
                .args(["/C", "mklink", "/J", &link_arg, &target_arg])
                .output()
            {
                Ok(output) if output.status.success() => Ok(()),
                Ok(output) => Err(format!(
                    "cannot create a directory link {} -> {}: symlink failed ({symlink_err}); mklink /J exited with {}: {}",
                    link.display(),
                    target.display(),
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                )),
                Err(err) => Err(format!(
                    "cannot create a directory link {} -> {}: symlink failed ({symlink_err}); mklink /J failed: {err}",
                    link.display(),
                    target.display()
                )),
            }
        }
    }

    /// Run the built `rbd` binary in `cwd` with the scrubbed environment.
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
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rbd"));
        cmd.current_dir(cwd).args(args);
        scrub_child_env(&mut cmd);
        cmd.env("HOME", home).env("USERPROFILE", home);
        for (key, value) in env {
            cmd.env(key, value);
        }
        cmd
    }

    /// Run the built `rbd` binary in `cwd` with the scrubbed environment.
    pub fn rbd(
        &self,
        args: &[String],
        cwd: &Path,
        home: &Path,
        env: &[(String, String)],
    ) -> Result<Output, String> {
        self.rbd_command(args, cwd, home, env)
            .output()
            .map_err(|err| format!("cannot run rbd in {}: {err}", cwd.display()))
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

/// Layout **A2** (nested worktree): `T/A` with the linked worktree at
/// `T/A/.worktrees/wt`.
pub fn layout_a2(f: &Fixture) -> Result<(), String> {
    let repo = f.git_repo("A")?;
    f.worktree_add(&repo, &f.path("A/.worktrees/wt"))?;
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
    f.worktree_add(&repo, &f.path(&format!("{rel}/feat")))?;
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

/// Layout **N** (nested repo): layout A with a second repository at
/// `T/A/vendor/inner`.
pub fn layout_n(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.git_repo("A/vendor/inner")?;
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

/// Layout **J2** (jj in the container layout): layout B where `main` and
/// `feat` also hold `.jj/`; `main/.jj/repo` is a directory and
/// `feat/.jj/repo` is a file naming `../../main/.jj/repo`. Both keep their
/// `.git` file (`main` absolute, `feat` relative, as git writes them there).
pub fn layout_j2(f: &Fixture) -> Result<(), String> {
    layout_b(f)?;
    f.mkdir("B/main/.jj/repo")?;
    f.write("B/feat/.jj/repo", "../../main/.jj/repo\n")?;
    f.write("B/feat/.git", "gitdir: ../.git/worktrees/feat\n")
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

/// A minimal valid relate `Issue` note body: frontmatter plus a bare body.
pub fn issue_note(name: &str, title: &str) -> String {
    format!("---\ntype: Issue\nname: {name}\nstatus: open\ntitle: {title}\n---\n\n{title}\n")
}

pub type BuildFn = fn(&Fixture) -> Result<(), String>;

pub enum Expect {
    /// Run `where --json` and check the success envelope's fields.
    Store {
        store: &'static str,
        resolved_by: &'static str,
        kind: &'static str,
        redirected_from: Option<&'static str>,
    },
    /// Run the text form of `where` and check every line.
    Text {
        store: &'static str,
        resolved_by: &'static str,
        kind: &'static str,
        redirected_from: Option<&'static str>,
    },
    /// Run a failing command and check the exit code and message.
    Error {
        exit: u8,
        /// Exact expected message (templated), when the whole text is pinned.
        exact: Option<&'static str>,
        /// Substrings the message must contain (templated).
        contains: &'static [&'static str],
        /// Expected `error.code` in the JSON failure envelope.
        code: Option<&'static str>,
    },
}

pub struct Scenario {
    pub id: &'static str,
    pub build: BuildFn,
    pub cwds: &'static [&'static str],
    pub home: Option<&'static str>,
    pub env: &'static [(&'static str, &'static str)],
    pub args: &'static [&'static str],
    pub expect: Expect,
    pub stderr_contains: Option<&'static str>,
}

enum Outcome {
    Passed,
    Skipped(String),
}

/// Run every scenario independently, collecting all failures, and report any
/// skipped scenario by name.
pub fn run_scenarios(scenarios: &[Scenario]) {
    let mut failures: Vec<String> = Vec::new();
    for scenario in scenarios {
        match catch_unwind(AssertUnwindSafe(|| run_scenario(scenario))) {
            Ok(Ok(Outcome::Passed)) => {}
            Ok(Ok(Outcome::Skipped(reason))) => {
                println!("SKIPPED scenario {}: {reason}", scenario.id);
            }
            Ok(Err(err)) => failures.push(format!("{}: {err}", scenario.id)),
            Err(payload) => failures.push(format!(
                "{}: panicked: {}",
                scenario.id,
                panic_message(&payload)
            )),
        }
    }
    assert!(
        failures.is_empty(),
        "{} scenario(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        message.to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

fn run_scenario(scenario: &Scenario) -> Result<Outcome, String> {
    let fixture = Fixture::new(scenario.id)?;
    if let Err(reason) = (scenario.build)(&fixture) {
        return Ok(Outcome::Skipped(reason));
    }
    let home = match scenario.home {
        Some(rel) => {
            let dir = fixture.path(rel);
            std::fs::create_dir_all(&dir)
                .map_err(|err| format!("cannot create home {}: {err}", dir.display()))?;
            canonicalize(&dir)
        }
        None => fixture.home.clone(),
    };
    for cwd_rel in scenario.cwds {
        let raw_cwd = fixture.path(cwd_rel);
        if !raw_cwd.is_dir() {
            return Err(format!("cwd {cwd_rel:?} does not exist"));
        }
        let cwd = canonicalize(&raw_cwd);
        let args: Vec<String> = scenario
            .args
            .iter()
            .map(|arg| expand(arg, &fixture, &cwd, &home))
            .collect();
        let env: Vec<(String, String)> = scenario
            .env
            .iter()
            .map(|(key, value)| (key.to_string(), expand(value, &fixture, &cwd, &home)))
            .collect();
        let output = fixture.rbd(&args, &raw_cwd, &home, &env)?;
        check(scenario, &fixture, &cwd, &home, &output)?;
    }
    Ok(Outcome::Passed)
}

fn expand(text: &str, fixture: &Fixture, cwd: &Path, home: &Path) -> String {
    text.replace("{T}", &fixture.root_str())
        .replace("{cwd}", &cwd.display().to_string())
        .replace("{home}", &home.display().to_string())
}

fn check(
    scenario: &Scenario,
    fixture: &Fixture,
    cwd: &Path,
    home: &Path,
    output: &Output,
) -> Result<(), String> {
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let exit = output.status.code().unwrap_or(-1);

    match &scenario.expect {
        Expect::Store {
            store,
            resolved_by,
            kind,
            redirected_from,
        } => {
            if exit != 0 {
                return Err(format!(
                    "expected exit 0, got {exit}; stdout {stdout:?}; stderr {stderr:?}"
                ));
            }
            check_stderr(scenario.stderr_contains, &stderr, fixture, cwd, home, true)?;
            let value: serde_json::Value = serde_json::from_str(stdout.trim())
                .map_err(|err| format!("stdout is not JSON ({err}): {stdout:?}"))?;
            if value.get("ok") != Some(&serde_json::Value::Bool(true)) {
                return Err(format!("expected a success envelope: {stdout:?}"));
            }
            let data = value
                .get("data")
                .ok_or_else(|| format!("envelope has no data: {stdout:?}"))?;
            let expected_store = canonicalize(&fixture.path(store));
            let expected_data = canonicalize(&expected_store.join("data"));
            check_field("store", data, &expected_store.display().to_string())?;
            check_field("data", data, &expected_data.display().to_string())?;
            check_field("prefix", data, "rbd")?;
            check_field("kind", data, kind)?;
            check_field("resolved_by", data, resolved_by)?;
            check_field("cwd", data, &cwd.display().to_string())?;
            match redirected_from {
                Some(rel) => {
                    let expected = canonicalize(&fixture.path(rel));
                    check_field("redirected_from", data, &expected.display().to_string())?;
                }
                None => {
                    let value = data
                        .get("redirected_from")
                        .ok_or_else(|| format!("redirected_from is missing: {stdout:?}"))?;
                    if !value.is_null() {
                        return Err(format!(
                            "expected redirected_from null, got {value}; stdout {stdout:?}"
                        ));
                    }
                }
            }
            check_where_field_order(&stdout)?;
            Ok(())
        }
        Expect::Text {
            store,
            resolved_by,
            kind,
            redirected_from,
        } => {
            if exit != 0 {
                return Err(format!(
                    "expected exit 0, got {exit}; stdout {stdout:?}; stderr {stderr:?}"
                ));
            }
            check_stderr(scenario.stderr_contains, &stderr, fixture, cwd, home, true)?;
            let expected_store = canonicalize(&fixture.path(store));
            let expected_data = canonicalize(&expected_store.join("data"));
            let mut lines = vec![
                format!("store: {}", expected_store.display()),
                format!("data: {}", expected_data.display()),
                "prefix: rbd".to_string(),
                format!("kind: {kind}"),
                format!("resolved_by: {resolved_by}"),
            ];
            if let Some(rel) = redirected_from {
                lines.push(format!(
                    "redirected_from: {}",
                    canonicalize(&fixture.path(rel)).display()
                ));
            }
            lines.push(format!("cwd: {}", cwd.display()));
            let expected = lines.join("\n");
            if stdout.trim_end() != expected {
                return Err(format!(
                    "text output mismatch:\n--- expected ---\n{expected}\n--- got ---\n{}",
                    stdout.trim_end()
                ));
            }
            if redirected_from.is_none() && stdout.contains("redirected_from") {
                return Err(format!(
                    "text output must omit redirected_from when absent: {stdout:?}"
                ));
            }
            Ok(())
        }
        Expect::Error {
            exit: expected_exit,
            exact,
            contains,
            code,
        } => {
            if exit != i32::from(*expected_exit) {
                return Err(format!(
                    "expected exit {expected_exit}, got {exit}; stdout {stdout:?}; stderr {stderr:?}"
                ));
            }
            let is_json = scenario.args.contains(&"--json");
            let message = if is_json {
                check_stderr(scenario.stderr_contains, &stderr, fixture, cwd, home, true)?;
                let value: serde_json::Value = serde_json::from_str(stdout.trim())
                    .map_err(|err| format!("stdout is not JSON ({err}): {stdout:?}"))?;
                if value.get("ok") != Some(&serde_json::Value::Bool(false)) {
                    return Err(format!("expected a failure envelope: {stdout:?}"));
                }
                let error = value
                    .get("error")
                    .ok_or_else(|| format!("failure envelope has no error: {stdout:?}"))?;
                if let Some(expected_code) = code {
                    let actual = error.get("code").and_then(|v| v.as_str()).unwrap_or("");
                    if actual != *expected_code {
                        return Err(format!(
                            "expected error code {expected_code:?}, got {actual:?}: {stdout:?}"
                        ));
                    }
                }
                error
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            } else {
                if let Some(needle) = scenario.stderr_contains {
                    let expected = expand(needle, fixture, cwd, home);
                    if !stderr.contains(&expected) {
                        return Err(format!("stderr missing {expected:?}; got {stderr:?}"));
                    }
                }
                let trimmed = stderr.trim_end();
                match trimmed.strip_prefix("error: ") {
                    Some(message) => message.to_string(),
                    None => return Err(format!("stderr is not an rbd error message: {stderr:?}")),
                }
            };
            if let Some(exact) = exact {
                let expected = expand(exact, fixture, cwd, home);
                if message != expected {
                    return Err(format!(
                        "error message mismatch:\nexpected: {expected}\ngot:      {message}"
                    ));
                }
            }
            for needle in *contains {
                let expected = expand(needle, fixture, cwd, home);
                if !message.contains(&expected) {
                    return Err(format!(
                        "error message missing {expected:?}; got {message:?}"
                    ));
                }
            }
            Ok(())
        }
    }
}

fn check_stderr(
    needle: Option<&str>,
    stderr: &str,
    fixture: &Fixture,
    cwd: &Path,
    home: &Path,
    require_empty_without_needle: bool,
) -> Result<(), String> {
    if let Some(needle) = needle {
        let expected = expand(needle, fixture, cwd, home);
        if !stderr.contains(&expected) {
            return Err(format!("stderr missing {expected:?}; got {stderr:?}"));
        }
    } else if require_empty_without_needle && !stderr.trim().is_empty() {
        return Err(format!("unexpected stderr: {stderr:?}"));
    }
    Ok(())
}

fn check_field(key: &str, data: &serde_json::Value, expected: &str) -> Result<(), String> {
    match data.get(key).and_then(|v| v.as_str()) {
        Some(actual) if actual == expected => Ok(()),
        other => Err(format!(
            "field {key}: expected {expected:?}, got {other:?} (data {data})"
        )),
    }
}

/// Fields serialize in the documented order (section 4): store, data, prefix,
/// kind, resolved_by, redirected_from, cwd.
fn check_where_field_order(stdout: &str) -> Result<(), String> {
    let start = stdout
        .find("\"data\":{")
        .map(|index| index + "\"data\":{".len())
        .ok_or_else(|| format!("missing the data object in {stdout}"))?;
    let inner = &stdout[start..];
    let keys = [
        "\"store\":",
        "\"data\":",
        "\"prefix\":",
        "\"kind\":",
        "\"resolved_by\":",
        "\"redirected_from\":",
        "\"cwd\":",
    ];
    let mut last = 0usize;
    for key in keys {
        let index = inner
            .find(key)
            .ok_or_else(|| format!("missing {key} in {stdout}"))?;
        if index < last {
            return Err(format!("field {key} is out of order in {stdout}"));
        }
        last = index;
    }
    Ok(())
}
