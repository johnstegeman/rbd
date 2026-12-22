//! Store resolution foundations (D1, D3, D4): the git probe behind a trait,
//! the canonical path helpers and the public resolve types. The resolver
//! algorithm and its `resolve_store` / `resolve_with` entry points arrive in
//! the next step.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::git::git_stdout_allow_failure;

/// What `git rev-parse` reports for a directory, all paths canonical and
/// absolute (D1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitInfo {
    /// The git directory of the checkout (`--git-dir`).
    pub git_dir: PathBuf,
    /// The shared git common directory (`--git-common-dir`).
    pub common_dir: PathBuf,
    /// Whether the repository is bare (`--is-bare-repository`).
    pub is_bare: bool,
    /// The worktree root (`--show-toplevel`); `None` for a bare repository.
    pub toplevel: Option<PathBuf>,
}

/// The probe seam: the resolver asks git through this trait, so tests can
/// substitute a probe without spawning git (D1).
pub trait GitProbe {
    /// Probe git in `dir`; `None` when `dir` is not inside a repository or
    /// git cannot answer.
    fn probe(&self, dir: &Path) -> Option<GitInfo>;
}

/// The real probe: `git rev-parse` as a subprocess with the routing
/// environment scrubbed (D1).
#[derive(Debug, Default, Clone, Copy)]
pub struct GitCliProbe;

impl GitProbe for GitCliProbe {
    fn probe(&self, dir: &Path) -> Option<GitInfo> {
        let output = git_stdout_allow_failure(
            dir,
            &[
                "rev-parse",
                "--git-dir",
                "--git-common-dir",
                "--is-bare-repository",
            ],
        )?;
        let mut lines = output.lines();
        let git_dir = lines.next()?.trim();
        let common_dir = lines.next()?.trim();
        let bare = lines.next()?.trim();
        if git_dir.is_empty() || common_dir.is_empty() {
            return None;
        }
        let git_dir = canonicalize(&resolve_against(dir, Path::new(git_dir)));
        let common_dir = canonicalize(&resolve_against(dir, Path::new(common_dir)));
        let is_bare = bare == "true";
        let toplevel = if is_bare {
            None
        } else {
            git_stdout_allow_failure(dir, &["rev-parse", "--show-toplevel"])
                .map(|line| line.trim().to_string())
                .filter(|line| !line.is_empty())
                .map(|line| canonicalize(&resolve_against(dir, Path::new(&line))))
        };
        Some(GitInfo {
            git_dir,
            common_dir,
            is_bare,
            toplevel,
        })
    }
}

/// Resolve git's output path against the directory the command ran in.
fn resolve_against(dir: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        dir.join(path)
    }
}

/// Canonicalise a path before it is compared (D3): absolutise against the
/// current directory when relative, clean `.` and `..` lexically, resolve
/// symlinks when the path exists, and strip a Windows verbatim prefix
/// (`\\?\` -> ``, `\\?\UNC\` -> `\\`).
pub fn canonicalize(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    };
    let cleaned = lexical_clean(&absolute);
    let resolved = std::fs::canonicalize(&cleaned).unwrap_or(cleaned);
    strip_verbatim_prefix(resolved)
}

/// Drop `.` components and fold `..` into the preceding normal component
/// without touching the filesystem.
fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let last = out.components().next_back();
                let pop_normal = matches!(last, Some(Component::Normal(_)));
                let at_root = matches!(last, Some(Component::RootDir | Component::Prefix(_)));
                if pop_normal {
                    out.pop();
                } else if !at_root {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path;
    };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

/// Compare two paths (D3): byte equality first, then case-insensitive string
/// equality on Windows and macOS, where file systems ignore case.
pub fn path_eq(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}

/// The kind of git layout the store was found in (D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Primary,
    LinkedWorktree,
    BareRepository,
    JjWorkspace,
    OutsideRepo,
}

impl Kind {
    /// The snake_case name used in JSON and text output.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Primary => "primary",
            Kind::LinkedWorktree => "linked_worktree",
            Kind::BareRepository => "bare_repository",
            Kind::JjWorkspace => "jj_workspace",
            Kind::OutsideRepo => "outside_repo",
        }
    }
}

/// The rule that matched during resolution (D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedBy {
    Explicit,
    WalkUp,
    GitCommonDir,
    ExtendedWalk,
    JjPointer,
}

impl ResolvedBy {
    /// The snake_case name used in JSON and text output.
    pub fn as_str(self) -> &'static str {
        match self {
            ResolvedBy::Explicit => "explicit",
            ResolvedBy::WalkUp => "walk_up",
            ResolvedBy::GitCommonDir => "git_common_dir",
            ResolvedBy::ExtendedWalk => "extended_walk",
            ResolvedBy::JjPointer => "jj_pointer",
        }
    }
}

/// The inputs of one resolution (D7): the working directory and the two
/// explicit overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveRequest {
    /// The working directory the command ran in.
    pub cwd: PathBuf,
    /// The `--dir` flag, which wins over `RBD_DIR`.
    pub dir_flag: Option<PathBuf>,
    /// The `RBD_DIR` environment variable.
    pub env_dir: Option<PathBuf>,
}

impl ResolveRequest {
    /// Build a request, converting the environment value to a path.
    pub fn new(cwd: PathBuf, dir_flag: Option<PathBuf>, env_dir: Option<OsString>) -> Self {
        ResolveRequest {
            cwd,
            dir_flag,
            env_dir: env_dir.map(PathBuf::from),
        }
    }
}

/// A resolved store: canonical store and data paths and how it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub store: PathBuf,
    pub data: PathBuf,
    pub prefix: String,
    pub kind: Kind,
    pub resolved_by: ResolvedBy,
    pub redirected_from: Option<PathBuf>,
}

/// The `rbd where` result (D4, section 4): the resolved store plus the
/// working directory. Fields serialize in this order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WhereOutput {
    pub store: PathBuf,
    pub data: PathBuf,
    pub prefix: String,
    pub kind: Kind,
    pub resolved_by: ResolvedBy,
    pub redirected_from: Option<PathBuf>,
    pub cwd: PathBuf,
}

impl WhereOutput {
    /// Pair a resolved store with the working directory it was resolved from.
    pub fn new(resolved: Resolved, cwd: PathBuf) -> Self {
        WhereOutput {
            store: resolved.store,
            data: resolved.data,
            prefix: resolved.prefix,
            kind: resolved.kind,
            resolved_by: resolved.resolved_by,
            redirected_from: resolved.redirected_from,
            cwd,
        }
    }
}
