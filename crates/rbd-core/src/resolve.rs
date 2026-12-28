//! Store resolution (D1-D10): the git probe behind a trait, the canonical path
//! helpers, the public resolve types and the resolver algorithm
//! (`docs/design/store-resolution-tests.md`, section 3).

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::config::{is_store, Config};
use crate::error::{Error, Result};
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
    #[cfg(any(windows, target_os = "macos"))]
    {
        a == b || a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        a == b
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
            env_dir: env_dir.filter(|value| !value.is_empty()).map(PathBuf::from),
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
    #[serde(serialize_with = "crate::envelope::serialize_path")]
    pub store: PathBuf,
    #[serde(serialize_with = "crate::envelope::serialize_path")]
    pub data: PathBuf,
    pub prefix: String,
    pub kind: Kind,
    pub resolved_by: ResolvedBy,
    #[serde(serialize_with = "crate::envelope::serialize_optional_path")]
    pub redirected_from: Option<PathBuf>,
    #[serde(serialize_with = "crate::envelope::serialize_path")]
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

/// How a candidate `.rbd` path (or an explicit `--dir`/`RBD_DIR` directory)
/// classifies (section 2): a store, a pointer stub, broken, or absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RbdDir {
    /// A directory holding `config.yaml`.
    Store,
    /// A directory without `config.yaml` but with a usable `redirect` file;
    /// the target is the resolved redirect path.
    Stub(PathBuf),
    /// The path exists but is neither a store nor a usable stub.
    Broken,
    /// The path does not exist.
    Absent,
}

/// Classify `dir` (section 2).
pub(crate) fn classify_rbd(dir: &Path) -> RbdDir {
    if is_store(dir) {
        return RbdDir::Store;
    }
    if dir.is_dir() {
        if let Some(target) = redirect_target(dir) {
            return RbdDir::Stub(target);
        }
    }
    if dir.exists() {
        RbdDir::Broken
    } else {
        RbdDir::Absent
    }
}

/// Read the one path in `dir/redirect` (D10): blank lines and lines whose
/// first non-space character is `#` are ignored; the first other line is the
/// path, resolved from the parent of `dir` (the project root).
pub(crate) fn redirect_target(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join("redirect")).ok()?;
    let raw = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))?;
    let base = dir.parent().unwrap_or(dir);
    let path = Path::new(raw);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    Some(canonicalize(&joined))
}

/// Follow a redirect from `stub` to `target` (D10): the target must be a
/// store. A redirect inside the target is ignored with a warning on stderr
/// (chains are not allowed).
pub(crate) fn follow_redirect(target: &Path, stub: &Path) -> Result<PathBuf> {
    let target = canonicalize(target);
    if !target.exists() {
        return Err(Error::NotFound(format!(
            "redirect target does not exist: {} (redirect from {})",
            target.display(),
            stub.display()
        )));
    }
    if !is_store(&target) {
        return Err(Error::NotFound(format!(
            "redirect target is not a store: {} (redirect from {})",
            target.display(),
            stub.display()
        )));
    }
    if target.join("redirect").is_file() {
        eprintln!(
            "warning: ignoring redirect in {} (redirect chains are not allowed)",
            target.display()
        );
    }
    Ok(target)
}

/// The D7 error prefix when an explicit `--dir`/`RBD_DIR` directory is not a
/// store: `no store found at <dir> (set by <source>)`.
pub(crate) fn explicit_no_store_prefix(named: &Path, source: &str) -> String {
    format!("no store found at {} (set by {source})", named.display())
}

/// The D7 `did you mean <dir>/.rbd?` hint when an explicit directory names a
/// project root that holds a `.rbd` store or pointer stub.
pub(crate) fn explicit_root_hint(named: &Path) -> Option<String> {
    let dot_rbd = named.join(".rbd");
    matches!(classify_rbd(&dot_rbd), RbdDir::Store | RbdDir::Stub(_))
        .then(|| format!("; did you mean {}?", dot_rbd.display()))
}

/// True when the directory `dir` is named `.git`, case-insensitively on
/// Windows and macOS where file systems ignore case (D3).
pub(crate) fn is_git_dir_name(dir: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    #[cfg(any(windows, target_os = "macos"))]
    {
        name == ".git" || name.eq_ignore_ascii_case(".git")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        name == ".git"
    }
}

/// The shared store location from a git answer (step 3): `<parent>/.rbd` when
/// the common directory is named `.git`, otherwise `<common>/.rbd` (a true
/// bare repository).
pub(crate) fn shared_store_from_git(info: &GitInfo) -> PathBuf {
    let common = &info.common_dir;
    if is_git_dir_name(common) {
        common.parent().unwrap_or(common).join(".rbd")
    } else {
        common.join(".rbd")
    }
}

/// The account home directory: `HOME`, else `USERPROFILE` on Windows,
/// canonicalized.
pub(crate) fn account_home_dir() -> Option<PathBuf> {
    let raw = std::env::var_os("HOME").filter(|value| !value.is_empty());
    #[cfg(windows)]
    let raw = raw.or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()));
    let raw = raw?;
    Some(canonicalize(Path::new(&raw)))
}

/// Resolve the store for the current process: canonicalise the working
/// directory, use the real git probe and the account home directory, and load
/// the prefix from `config.yaml` (so an invalid or newer config is a
/// validation error).
pub fn resolve_store(request: &ResolveRequest) -> Result<WhereOutput> {
    let cwd = canonicalize(&request.cwd);
    let request = ResolveRequest {
        cwd: cwd.clone(),
        dir_flag: request.dir_flag.clone(),
        env_dir: request.env_dir.clone(),
    };
    let home = account_home_dir();
    let resolved = resolve_with(&request, &GitCliProbe, home.as_deref())?;
    Ok(WhereOutput::new(resolved, cwd))
}

/// How resolution ended (internal): a found store, or one of the two
/// "nothing found" outcomes `init` may act on.
enum Outcome {
    Found(Resolved),
    /// Step 7: nothing was found anywhere.
    NothingFound {
        message: String,
    },
    /// Step 1 (D7): the explicit `--dir`/`RBD_DIR` directory is not a store.
    ExplicitMissing {
        message: String,
    },
}

/// What resolving for `init` produced (D13): a found store, nothing found
/// (which licenses placing and creating a new store), or a `NotFound`
/// resolution failure `init` reports after its own placement checks.
pub(crate) enum InitResolution {
    Found(Resolved),
    NothingFound,
    /// A `NotFound` resolution failure (a broken redirect reached in the walk,
    /// an unresolvable jj pointer). `init` still classifies the placement path
    /// first, so a broken redirect stub there gets its own usage error (D13).
    Failed(Error),
}

/// Resolve for `init` (D13): a structured "nothing found" signal instead of
/// error-text matching.
pub(crate) fn resolve_for_init(
    request: &ResolveRequest,
    probe: &dyn GitProbe,
    home: Option<&Path>,
) -> Result<InitResolution> {
    match resolve_outcome(request, probe, home) {
        Ok(Outcome::Found(resolved)) => Ok(InitResolution::Found(resolved)),
        Ok(Outcome::NothingFound { .. }) | Ok(Outcome::ExplicitMissing { .. }) => {
            Ok(InitResolution::NothingFound)
        }
        Err(Error::NotFound(message)) => Ok(InitResolution::Failed(Error::NotFound(message))),
        Err(other) => Err(other),
    }
}

/// Resolve the store against an injected git probe and home directory (the
/// test seam). Implements the algorithm of section 3.
pub fn resolve_with(
    request: &ResolveRequest,
    probe: &dyn GitProbe,
    home: Option<&Path>,
) -> Result<Resolved> {
    match resolve_outcome(request, probe, home)? {
        Outcome::Found(resolved) => Ok(resolved),
        Outcome::NothingFound { message } | Outcome::ExplicitMissing { message } => {
            Err(Error::NotFound(message))
        }
    }
}

fn resolve_outcome(
    request: &ResolveRequest,
    probe: &dyn GitProbe,
    home: Option<&Path>,
) -> Result<Outcome> {
    let cwd = canonicalize(&request.cwd);
    let home = home.map(canonicalize);
    let context = Context::new(&cwd, probe);
    let kind = context.kind;

    // Step 1: explicit (D7). Authoritative; no walk or fallback.
    if let Some((raw, source)) = request
        .dir_flag
        .as_deref()
        .map(|path| (path, "--dir"))
        .or_else(|| {
            request
                .env_dir
                .as_deref()
                .filter(|path| !path.as_os_str().is_empty())
                .map(|path| (path, "RBD_DIR"))
        })
    {
        let named = canonicalize(&join_cwd(&cwd, raw));
        match classify_rbd(&named) {
            RbdDir::Store => {
                return finish(Found {
                    store: named,
                    kind,
                    resolved_by: ResolvedBy::Explicit,
                    redirected_from: None,
                });
            }
            RbdDir::Stub(target) => {
                let store = follow_redirect(&target, &named)?;
                return finish(Found {
                    store,
                    kind,
                    resolved_by: ResolvedBy::Explicit,
                    redirected_from: Some(named),
                });
            }
            RbdDir::Broken | RbdDir::Absent => {}
        }
        let mut message = explicit_no_store_prefix(&named, source);
        if let Some(hint) = explicit_root_hint(&named) {
            message.push_str(&hint);
        }
        return Ok(Outcome::ExplicitMissing { message });
    }

    let mut skipped: Vec<PathBuf> = Vec::new();
    let allow_home_store = match (&context.boundary, home.as_deref()) {
        (Some(boundary), Some(home)) => path_eq(boundary, home),
        _ => false,
    };
    let is_home_rbd = |candidate: &Path| -> bool {
        home.as_deref()
            .is_some_and(|home| path_eq(candidate, &home.join(".rbd")))
    };
    let mut home_skipped = false;

    // Step 2, first part (D5): cwd or any ancestor named `.rbd` that is a
    // store, regardless of the boundary. D9 still applies to `~/.rbd`.
    let mut dir = Some(cwd.as_path());
    while let Some(d) = dir {
        if d.file_name() == Some(OsStr::new(".rbd")) && is_store(d) {
            if !is_home_rbd(d) || allow_home_store {
                // The kind comes from the store's project directory (the
                // parent of `.rbd`), not from `cwd`: inside the store the data
                // clone's own git repository must not make a primary project
                // read as `primary` (W14).
                let store_kind = match d.parent() {
                    Some(project) => Context::new(&canonicalize(project), probe).kind,
                    None => kind,
                };
                return finish(Found {
                    store: canonicalize(d),
                    kind: store_kind,
                    resolved_by: ResolvedBy::WalkUp,
                    redirected_from: None,
                });
            }
            home_skipped = true;
        }
        dir = d.parent();
    }

    // Step 2, second part: walk from cwd to the boundary inclusive, stopping
    // early where D9 says.
    let mut dir = Some(cwd.as_path());
    while let Some(d) = dir {
        let at_blocked_home = home
            .as_deref()
            .is_some_and(|home| !allow_home_store && path_eq(d, home));
        if at_blocked_home {
            let candidate = d.join(".rbd");
            match classify_rbd(&candidate) {
                RbdDir::Store | RbdDir::Stub(_) => home_skipped = true,
                RbdDir::Broken => {
                    let path = canonicalize(&candidate);
                    if !skipped.contains(&path) {
                        skipped.push(path);
                    }
                }
                RbdDir::Absent => {}
            }
            // Nothing above the home directory is adopted.
            break;
        }
        let candidate = d.join(".rbd");
        if let Some(found) = check_candidate(&candidate, kind, ResolvedBy::WalkUp, &mut skipped)? {
            return finish(found);
        }
        if let Some(boundary) = context.boundary.as_deref() {
            if path_eq(d, boundary) {
                break;
            }
        }
        dir = d.parent();
    }

    // Step 3: the git common directory.
    if let Some(info) = &context.git {
        let shared = shared_store_from_git(info);
        if let Some(found) = check_candidate(&shared, kind, ResolvedBy::GitCommonDir, &mut skipped)?
        {
            return finish(found);
        }
    }

    // Step 4: extended walk, only for a linked worktree and only when the
    // primary root is a strict ancestor of the worktree root.
    if let Some(info) = &context.git {
        if is_linked_worktree(info) && is_git_dir_name(&info.common_dir) {
            if let (Some(primary_root), Some(toplevel)) =
                (info.common_dir.parent(), info.toplevel.as_deref())
            {
                // The walk starts at the first ancestor above the worktree
                // root (step 2 checked the root itself and everything below it)
                // and runs only while that ancestor still sits strictly below
                // the primary root, so it can never climb above it.
                if toplevel.starts_with(primary_root) && !path_eq(toplevel, primary_root) {
                    let mut cur = toplevel.parent();
                    while let Some(d) = cur {
                        if path_eq(d, primary_root) || !d.starts_with(primary_root) {
                            break;
                        }
                        let candidate = d.join(".rbd");
                        if let Some(found) = check_candidate(
                            &candidate,
                            kind,
                            ResolvedBy::ExtendedWalk,
                            &mut skipped,
                        )? {
                            return finish(found);
                        }
                        cur = d.parent();
                    }
                }
            }
        }
    }

    // Step 5: jj pointer resolution (D2), for a secondary workspace when git
    // did not win (no answer, or a bare-container/plain-repository answer
    // ignored by Context). The pointer names the primary workspace; apply
    // step 3 by probing git from the primary root, falling back to
    // `<primary root>/.rbd`.
    if context.git.is_none() {
        if let Some(ws) = context.jj.as_ref().filter(|ws| ws.is_secondary) {
            let primary = resolve_jj_primary(ws)?;
            let shared = match probe.probe(&primary) {
                Some(info) => shared_store_from_git(&info),
                None => primary.join(".rbd"),
            };
            if let Some(found) = check_candidate(
                &shared,
                Kind::JjWorkspace,
                ResolvedBy::JjPointer,
                &mut skipped,
            )? {
                return finish(found);
            }
        }
    }

    // Step 7: nothing found.
    let mut message = format!("no rbd store found from {}; run rbd init", cwd.display());
    for path in &skipped {
        message.push_str(&format!("; skipped {} (not a store)", path.display()));
    }
    if home_skipped {
        if let Some(home) = home.as_deref() {
            message.push_str(&format!(
                "; skipped {} ({})",
                home.join(".rbd").display(),
                home_store_hint()
            ));
        }
    }
    Ok(Outcome::NothingFound { message })
}

struct Found {
    store: PathBuf,
    kind: Kind,
    resolved_by: ResolvedBy,
    redirected_from: Option<PathBuf>,
}

/// The git and jj context of the working directory, computed before the walk.
struct Context {
    /// The effective git answer: `None` when git gave no answer or when its
    /// bare-container or plain-repository answer came from inside a jj
    /// secondary workspace (D2).
    git: Option<GitInfo>,
    /// Where the walk-up stops, if anywhere (section 2).
    boundary: Option<PathBuf>,
    /// The layout kind reported by `where` (D4).
    kind: Kind,
    /// The jj workspace containing the working directory, if any (D2).
    jj: Option<JjWorkspace>,
}

impl Context {
    fn new(cwd: &Path, probe: &dyn GitProbe) -> Context {
        let raw_git = probe.probe(cwd);
        let jj = find_jj_workspace(cwd);
        let jj_secondary = jj.as_ref().is_some_and(|ws| ws.is_secondary);
        let git = match raw_git {
            Some(info) if jj_secondary && !is_linked_worktree(&info) => None,
            other => other,
        };
        let kind = match &git {
            Some(info) if is_linked_worktree(info) => Kind::LinkedWorktree,
            Some(info) if info.is_bare => Kind::BareRepository,
            Some(_) => Kind::Primary,
            None if jj.is_some() => Kind::JjWorkspace,
            None => Kind::OutsideRepo,
        };
        let boundary = match &git {
            Some(info) => info.toplevel.clone(),
            None => jj.as_ref().map(|ws| ws.root.clone()),
        };
        Context {
            git,
            boundary,
            kind,
            jj,
        }
    }
}

pub(crate) fn is_linked_worktree(info: &GitInfo) -> bool {
    !info.is_bare && !path_eq(&info.git_dir, &info.common_dir)
}

/// Whether D9 allows adopting `~/.rbd` from `cwd`: only when the repository
/// (or jj workspace) root is the account home directory itself (a dotfiles
/// repository). Mirrors the resolver's own rule so `init` does not create a
/// store the resolver would never adopt.
pub(crate) fn home_store_allowed(cwd: &Path, probe: &dyn GitProbe, home: &Path) -> bool {
    let cwd = canonicalize(cwd);
    let home = canonicalize(home);
    Context::new(&cwd, probe)
        .boundary
        .as_deref()
        .is_some_and(|boundary| path_eq(boundary, &home))
}

/// A jj workspace found from the working directory (D2): the nearest
/// ancestor holding a `.jj` directory, and whether that workspace is a
/// secondary one (its `.jj/repo` entry exists and is not a directory, so it
/// is a pointer file naming the primary's `.jj/repo` directory).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JjWorkspace {
    pub(crate) root: PathBuf,
    pub(crate) is_secondary: bool,
}

/// Walk ancestors of `cwd` (including `cwd`) for the nearest `.jj` directory
/// (D2). rbd never runs jj and reads no jj file other than `.jj/repo`. The
/// nearest `.jj` decides `is_secondary` on its own, so a nested `.jj` without
/// a `repo` entry inside a secondary workspace reads as a primary one.
pub(crate) fn find_jj_workspace(cwd: &Path) -> Option<JjWorkspace> {
    let mut dir = Some(cwd);
    while let Some(d) = dir {
        if d.join(".jj").is_dir() {
            let root = canonicalize(d);
            let repo = root.join(".jj/repo");
            let is_secondary = repo.exists() && !repo.is_dir();
            return Some(JjWorkspace { root, is_secondary });
        }
        dir = d.parent();
    }
    None
}

/// Resolve the primary workspace root of a jj secondary workspace from the
/// `.jj/repo` pointer (step 5, D2): the pointer names the primary's
/// `.jj/repo` directory, relative to `<root>/.jj` or absolute, and the primary
/// root is two levels above it. A pointer that cannot be read or resolved, or
/// a missing primary directory, is `Error::NotFound` naming the pointer and
/// hinting at `jj git colocation enable` or `RBD_DIR`.
pub(crate) fn resolve_jj_primary(jj: &JjWorkspace) -> Result<PathBuf> {
    let pointer = jj.root.join(".jj/repo");
    let text = std::fs::read_to_string(&pointer).map_err(|_| jj_pointer_error(&pointer, None))?;
    let raw = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| jj_pointer_error(&pointer, None))?;
    let raw_path = Path::new(raw);
    let joined = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        jj.root.join(".jj").join(raw_path)
    };
    let target = canonicalize(&joined);
    if !target.is_dir() {
        return Err(jj_pointer_error(&pointer, Some(&target)));
    }
    let primary = target
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .filter(|root| root.is_dir())
        .ok_or_else(|| jj_pointer_error(&pointer, Some(&target)))?;
    Ok(primary)
}

fn jj_pointer_error(pointer: &Path, target: Option<&Path>) -> Error {
    let detail = match target {
        Some(target) => format!("pointer names {}", target.display()),
        None => "the pointer cannot be read".to_string(),
    };
    Error::NotFound(format!(
        "this is a jj workspace whose primary workspace cannot be found: {} ({detail}); run jj git colocation enable (jj 0.46 or later), or set RBD_DIR",
        pointer.display()
    ))
}

/// Resolve a relative explicit path (`--dir`, `RBD_DIR`) against the working
/// directory; an absolute path is kept as it is.
pub(crate) fn join_cwd(cwd: &Path, raw: &Path) -> PathBuf {
    if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    }
}

/// The D9 prose shared by the resolver's skip note and `init`'s refusal, so
/// the two cannot drift: `~/.rbd` is never adopted from the home directory,
/// and the remedy is `RBD_DIR` or `--dir`.
pub(crate) fn home_store_hint() -> &'static str {
    "~/.rbd is never adopted from the home directory; set RBD_DIR or pass --dir to name a store"
}

/// Check one `.rbd` candidate for a store or a pointer stub, recording a
/// broken candidate as skipped (deduplicated).
fn check_candidate(
    candidate: &Path,
    kind: Kind,
    resolved_by: ResolvedBy,
    skipped: &mut Vec<PathBuf>,
) -> Result<Option<Found>> {
    let candidate = canonicalize(candidate);
    match classify_rbd(&candidate) {
        RbdDir::Store => Ok(Some(Found {
            store: candidate,
            kind,
            resolved_by,
            redirected_from: None,
        })),
        RbdDir::Stub(target) => {
            let store = follow_redirect(&target, &candidate)?;
            Ok(Some(Found {
                store,
                kind,
                resolved_by,
                redirected_from: Some(candidate),
            }))
        }
        RbdDir::Broken => {
            if !skipped.contains(&candidate) {
                skipped.push(candidate);
            }
            Ok(None)
        }
        RbdDir::Absent => Ok(None),
    }
}

/// Load the prefix from the store's `config.yaml` and build the result.
fn finish(found: Found) -> Result<Outcome> {
    let config = Config::load(&found.store)?;
    Ok(Outcome::Found(Resolved {
        data: canonicalize(&found.store.join("data")),
        store: found.store,
        prefix: config.prefix,
        kind: found.kind,
        resolved_by: found.resolved_by,
        redirected_from: found.redirected_from,
    }))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{canonicalize, find_jj_workspace, is_git_dir_name, resolve_jj_primary};
    use crate::error::Error;

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let index = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("rbd-resolve-{tag}-{}-{index}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn an_empty_jj_repo_pointer_is_not_found_naming_the_pointer() {
        let root = temp_dir("jj-empty-pointer");
        let ws = root.join("ws");
        std::fs::create_dir_all(ws.join(".jj")).expect("create .jj");
        std::fs::write(ws.join(".jj").join("repo"), "\n").expect("write an empty pointer");

        let workspace = find_jj_workspace(&canonicalize(&ws)).expect("a jj workspace");
        assert!(
            workspace.is_secondary,
            "a `.jj/repo` file makes the workspace secondary"
        );
        let err = resolve_jj_primary(&workspace).expect_err("an empty pointer cannot resolve");
        match err {
            Error::NotFound(message) => {
                let pointer = canonicalize(&ws).join(".jj").join("repo");
                let expected = pointer.display().to_string().replace('\\', "/");
                assert!(
                    message.replace('\\', "/").contains(&expected),
                    "the pointer path is named: {message}"
                );
                assert!(message.contains("jj git colocation enable"), "{message}");
                assert!(message.contains("RBD_DIR"), "{message}");
            }
            other => panic!("expected Error::NotFound, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_a_git_directory_name_counts() {
        assert!(is_git_dir_name(Path::new("/repo/.git")));
        assert!(!is_git_dir_name(Path::new("/repo/.gitt")));
        assert!(!is_git_dir_name(Path::new("/repo")));
    }
}
