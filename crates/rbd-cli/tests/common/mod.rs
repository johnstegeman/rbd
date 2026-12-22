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

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use rbd_core::{canonicalize, Config, DEFAULT_BRANCH, SCHEMA_VERSION};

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
