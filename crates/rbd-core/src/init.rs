//! Store creation: `rbd init` (design doc sections 3.2, 4b and 6; ADR 0004).
//!
//! `init` resolves first: a store found by the resolver (or by the explicit
//! `--dir`/`RBD_DIR` directory) is a rerun and nothing is written. Only when
//! resolution finds nothing is the placement path computed and the store built
//! in `<store>.tmp-<pid>` beside the target, then renamed into place last.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::{
    default_prefix, is_store, validate_prefix, Config, DEFAULT_BRANCH, SCHEMA_VERSION,
};
use crate::error::{Error, Result};
use crate::git::git_command;
use crate::resolve::{
    account_home_dir, canonicalize, classify_rbd, find_jj_workspace, resolve_jj_primary,
    resolve_with, shared_store_from_git, GitCliProbe, GitProbe, RbdDir, ResolveRequest,
};
use crate::store::{open_store, OpenMode};

/// The store's own `.gitignore`: everything inside the store is invisible to
/// the project's git and jj.
pub const STORE_GITIGNORE: &str = "*\n";

/// The data vault's `.gitignore`: relate's sidecar, its lock files, and the
/// generated views (`**/index.md` covers the per-label indexes).
pub const DATA_GITIGNORE: &str =
    ".relate/\n.relate.lock\n.relate.writer\nWisp/\nindex.md\nlog.md\n**/index.md\n";

/// The data vault's `.gitattributes`: every note goes through the rbd merge
/// driver and is stored with LF line endings.
pub const DATA_GITATTRIBUTES: &str = "*.md merge=rbd -text eol=lf\n";

/// The deterministic root commit's message (ADR 0004, decision 5).
pub const COMMIT_MESSAGE: &str = "rbd: initialize data store";

/// The merge driver command registered in the data repository's git config.
pub fn merge_driver_command() -> String {
    "rbd merge-driver %O %A %B %P".to_string()
}

/// Fixed identity and date for the deterministic root commit (ADR 0004,
/// decision 5), isolated from whatever identity the machine has.
const COMMIT_ENV: &[(&str, &str)] = &[
    ("GIT_AUTHOR_NAME", "rbd"),
    ("GIT_AUTHOR_EMAIL", "rbd@localhost"),
    ("GIT_COMMITTER_NAME", "rbd"),
    ("GIT_COMMITTER_EMAIL", "rbd@localhost"),
    ("GIT_AUTHOR_DATE", "1970-01-01T00:00:00Z"),
    ("GIT_COMMITTER_DATE", "1970-01-01T00:00:00Z"),
];

/// Where the store's prefix came from (never stored in `config.yaml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrefixSource {
    /// An explicit `--prefix`.
    Flag,
    /// Adopted from the issues already on the data branch.
    Adopted,
    /// Derived from the store's parent directory name.
    Derived,
    /// The recorded prefix of an existing store (a rerun).
    Config,
}

/// The inputs of one `rbd init`.
#[derive(Debug, Clone)]
pub struct InitOptions {
    /// The working directory the command ran in.
    pub cwd: PathBuf,
    /// The `--dir` flag, which names the store directory itself.
    pub dir_flag: Option<PathBuf>,
    /// The `RBD_DIR` environment variable.
    pub env_dir: Option<OsString>,
    /// The `--prefix` flag.
    pub prefix: Option<String>,
    /// The `--remote` flag. Remote selection is a later step; `init` ignores
    /// both this and [`InitOptions::local`] and creates a local-only store.
    pub remote: Option<String>,
    /// The `--local` flag. Ignored for now, like [`InitOptions::remote`].
    pub local: bool,
}

/// The `rbd init` result (section 4b). Serialized as the JSON data block;
/// `redirected_from` is only needed for the text form and never serialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InitOutcome {
    pub store: PathBuf,
    pub data: PathBuf,
    pub prefix: String,
    pub branch: String,
    pub remote: Option<String>,
    pub sync_available: bool,
    pub created: bool,
    pub prefix_source: PrefixSource,
    /// The pointer stub a rerun followed, when a redirect was followed.
    #[serde(skip)]
    pub redirected_from: Option<PathBuf>,
}

/// Create the store for `options`, or report the store resolution already
/// found (design doc sections 3.2 and 4b). Uses the real git probe.
pub fn init_store(options: &InitOptions) -> Result<InitOutcome> {
    init_store_with(options, &GitCliProbe)
}

/// [`init_store`] against an injected git probe (the test seam).
pub fn init_store_with(options: &InitOptions, probe: &dyn GitProbe) -> Result<InitOutcome> {
    // An explicit prefix is checked before anything is resolved or written.
    if let Some(prefix) = options.prefix.as_deref() {
        validate_prefix(prefix)?;
    }
    let cwd = canonicalize(&options.cwd);
    let env_dir: Option<PathBuf> = options.env_dir.clone().map(PathBuf::from);
    let request = ResolveRequest {
        cwd: cwd.clone(),
        dir_flag: options.dir_flag.clone(),
        env_dir: env_dir.clone(),
    };
    let home = account_home_dir();
    let missing = match resolve_with(&request, probe, home.as_deref()) {
        Ok(resolved) => {
            return rerun_outcome(options, &resolved.store, resolved.redirected_from);
        }
        Err(Error::NotFound(message)) => message,
        Err(other) => return Err(other),
    };

    let explicit: Option<&str> = if options.dir_flag.is_some() {
        Some("--dir")
    } else if env_dir.is_some() {
        Some("RBD_DIR")
    } else {
        None
    };
    let target = init_placement(options, &cwd, probe)?;
    let target_kind = classify_rbd(&target);

    // A `.rbd` redirect stub whose target is missing or not a store (a working
    // redirect was followed by the resolver above and was a rerun).
    if let RbdDir::Stub(redirect) = &target_kind {
        if is_store(redirect) {
            return rerun_outcome(options, redirect, Some(target));
        }
        return Err(Error::Usage(format!(
            "this directory redirects to {}, which is not a store",
            redirect.display()
        )));
    }

    // Only a plain "nothing found" answer licenses creating a store; any other
    // resolution failure (a broken redirect reached during the walk, an
    // unresolvable jj pointer) is reported as it is.
    if !missing.starts_with("no rbd store found from") && !missing.starts_with("no store found at ")
    {
        return Err(Error::NotFound(missing));
    }

    match target_kind {
        RbdDir::Store => return rerun_outcome(options, &target, None),
        RbdDir::Absent => {}
        RbdDir::Stub(_) => unreachable!("the redirect stub was handled above"),
        RbdDir::Broken => {
            if !is_empty_dir(&target) {
                if let Some(source) = explicit {
                    let dot_rbd = target.join(".rbd");
                    if matches!(classify_rbd(&dot_rbd), RbdDir::Store | RbdDir::Stub(_)) {
                        return Err(Error::Usage(format!(
                            "no store found at {} (set by {}); did you mean {}?",
                            target.display(),
                            source,
                            dot_rbd.display()
                        )));
                    }
                    return Err(Error::Usage(format!(
                        "{} exists and is not an empty directory or an rbd store",
                        target.display()
                    )));
                }
                return Err(Error::Usage(format!(
                    "{} exists and is not an rbd store",
                    target.display()
                )));
            }
        }
    }

    create_store(options, &target)
}

/// The placement path for a new store (D13, section 3.2): the explicit
/// `--dir`/`RBD_DIR` directory itself, the shared store of the git repository
/// found from `cwd`, `<primary>/.rbd` for a jj secondary workspace, or
/// `<cwd>/.rbd` outside any repository.
pub(crate) fn init_placement(
    options: &InitOptions,
    cwd: &Path,
    probe: &dyn GitProbe,
) -> Result<PathBuf> {
    if let Some(raw) = options
        .dir_flag
        .as_deref()
        .or_else(|| options.env_dir.as_deref().map(Path::new))
    {
        // The named directory is the store itself: no `.rbd` suffix and no
        // layout lookup; a relative path is resolved against the cwd.
        return Ok(canonicalize(&join_cwd(cwd, raw)));
    }
    if let Some(info) = probe.probe(cwd) {
        return Ok(shared_store_from_git(&info));
    }
    if let Some(workspace) = find_jj_workspace(cwd) {
        if workspace.is_secondary {
            let primary = resolve_jj_primary(&workspace)?;
            return Ok(match probe.probe(&primary) {
                Some(info) => shared_store_from_git(&info),
                None => primary.join(".rbd"),
            });
        }
    }
    Ok(cwd.join(".rbd"))
}

/// The rerun body: the found store's recorded configuration, unchanged.
fn rerun_outcome(
    options: &InitOptions,
    store: &Path,
    redirected_from: Option<PathBuf>,
) -> Result<InitOutcome> {
    let config = Config::load(store)?;
    if let Some(prefix) = options.prefix.as_deref() {
        if prefix != config.prefix {
            return Err(Error::Usage(format!(
                "store exists with prefix {}; edit config.yaml to change it",
                config.prefix
            )));
        }
    }
    let remote = if config.remote.is_empty() {
        None
    } else {
        Some(config.remote)
    };
    let sync_available = remote.is_some();
    Ok(InitOutcome {
        store: canonicalize(store),
        data: canonicalize(&store.join("data")),
        prefix: config.prefix,
        branch: config.branch,
        remote,
        sync_available,
        created: false,
        prefix_source: PrefixSource::Config,
        redirected_from,
    })
}

/// Build the store in `<store>.tmp-<pid>` beside `target` and rename it into
/// place (D13). Any failure removes only the staging directory.
fn create_store(options: &InitOptions, target: &Path) -> Result<InitOutcome> {
    let (prefix, prefix_source) = match options.prefix.as_deref() {
        Some(prefix) => (prefix.to_string(), PrefixSource::Flag),
        None => (default_prefix(target), PrefixSource::Derived),
    };
    let parent = target.parent().ok_or_else(|| {
        Error::Unexpected(format!(
            "the store path {} has no parent directory",
            target.display()
        ))
    })?;
    let store_name = target.file_name().ok_or_else(|| {
        Error::Unexpected(format!(
            "the store path {} has no file name",
            target.display()
        ))
    })?;
    if !parent.is_dir() {
        std::fs::create_dir_all(parent).map_err(|err| {
            Error::Unexpected(format!("cannot create {}: {err}", parent.display()))
        })?;
    }
    clean_leftovers(parent, store_name)?;
    let mut staging = Staging::begin(parent, store_name)?;
    build_staged_store(&staging.stage, &prefix)?;

    if target.exists() {
        if is_store(target) {
            // Another init won while this one was staging: a rerun.
            return rerun_outcome(options, target, None);
        }
        // An existing empty directory (the `--dir` case) is removed first, so
        // the rename never has to replace a directory (Windows refuses that).
        if let Err(err) = std::fs::remove_dir(target) {
            if err.kind() != io::ErrorKind::NotFound {
                return Err(Error::Unexpected(format!(
                    "cannot replace the empty directory {}: {err}",
                    target.display()
                )));
            }
        }
    }
    match std::fs::rename(&staging.stage, target) {
        Ok(()) => staging.committed = true,
        Err(err) => {
            if is_store(target) {
                // A concurrent init took the rename: that is a rerun.
                return rerun_outcome(options, target, None);
            }
            return Err(Error::Unexpected(format!(
                "cannot move the staged store to {}: {err}",
                target.display()
            )));
        }
    }
    drop(staging);

    let store = canonicalize(target);
    let data = canonicalize(&store.join("data"));
    Ok(InitOutcome {
        store,
        data,
        prefix,
        branch: DEFAULT_BRANCH.to_string(),
        remote: None,
        sync_available: false,
        created: true,
        prefix_source,
        redirected_from: None,
    })
}

/// Build the store's files inside `stage`: `config.yaml`, `lock`,
/// `conflicts.jsonl`, `.gitignore` and `data/` with its deterministic root
/// commit (D15).
fn build_staged_store(stage: &Path, prefix: &str) -> Result<()> {
    std::fs::create_dir(stage).map_err(|err| {
        Error::Unexpected(format!(
            "cannot create the staging directory {}: {err}",
            stage.display()
        ))
    })?;
    Config {
        schema_version: SCHEMA_VERSION,
        prefix: prefix.to_string(),
        remote: String::new(),
        branch: DEFAULT_BRANCH.to_string(),
        unknown: Vec::new(),
    }
    .write(stage)?;
    write_file(&stage.join("lock"), "")?;
    write_file(&stage.join("conflicts.jsonl"), "")?;
    write_file(&stage.join(".gitignore"), STORE_GITIGNORE)?;

    let data = stage.join("data");
    std::fs::create_dir(&data)
        .map_err(|err| Error::Unexpected(format!("cannot create {}: {err}", data.display())))?;
    run_git(
        &data,
        &["init", "-q", &format!("--initial-branch={DEFAULT_BRANCH}")],
        &[],
    )?;
    write_file(&data.join(".gitignore"), DATA_GITIGNORE)?;
    write_file(&data.join(".gitattributes"), DATA_GITATTRIBUTES)?;
    run_git(
        &data,
        &["config", "merge.rbd.driver", &merge_driver_command()],
        &[],
    )?;
    open_store(&data, OpenMode::Writable)?.close()?;
    // Every behavior that could come from the user's git config is overridden
    // on each git call in the data repository, so init works with no identity
    // configured, hostile config cannot block it and independent inits hash
    // the same.
    let hooks = format!("core.hooksPath={}", data.join(".rbd-no-hooks").display());
    let hooks_arg = hooks.as_str();
    run_git(
        &data,
        &[
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.safecrlf=false",
            "-c",
            hooks_arg,
            "add",
            "-A",
        ],
        &[],
    )?;
    run_git(
        &data,
        &[
            "-c",
            "user.name=rbd",
            "-c",
            "user.email=rbd@localhost",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.safecrlf=false",
            "-c",
            hooks_arg,
            "commit",
            "-q",
            "-m",
            COMMIT_MESSAGE,
        ],
        COMMIT_ENV,
    )?;
    Ok(())
}

/// Run git in `dir` (routing environment scrubbed) with extra `env` pairs;
/// any non-zero exit is an `Unexpected` error carrying git's stderr.
fn run_git(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String> {
    let mut command = git_command(dir, args);
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command
        .output()
        .map_err(|err| Error::Unexpected(format!("cannot run git in {}: {err}", dir.display())))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let detail = if stderr.is_empty() {
        output.status.to_string()
    } else {
        stderr
    };
    Err(Error::Unexpected(format!(
        "git {} failed in {}: {detail}",
        args.join(" "),
        dir.display()
    )))
}

fn write_file(path: &Path, contents: &str) -> Result<()> {
    std::fs::write(path, contents)
        .map_err(|err| Error::Unexpected(format!("cannot write {}: {err}", path.display())))
}

fn join_cwd(cwd: &Path, raw: &Path) -> PathBuf {
    if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    }
}

fn is_empty_dir(path: &Path) -> bool {
    match std::fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => false,
    }
}

/// The staging directory's lock file: `<stage>.lock`, a sibling of the
/// staging directory so it never ends up inside the store.
fn lock_path_for_stage(stage: &Path) -> PathBuf {
    let mut name = stage
        .file_name()
        .map(OsStr::to_os_string)
        .unwrap_or_default();
    name.push(".lock");
    stage.with_file_name(name)
}

/// Remove the leftover staging directories `<store_name>.tmp-*` beside the
/// target (D13). Only entries whose name starts with that prefix are touched,
/// and a staging directory whose lock is held by a running init is left alone.
fn clean_leftovers(parent: &Path, store_name: &OsStr) -> Result<()> {
    let prefix = format!("{}.tmp-", store_name.to_string_lossy());
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(Error::Unexpected(format!(
                "cannot read {}: {err}",
                parent.display()
            )))
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(&prefix) {
            continue;
        }
        let path = entry.path();
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        if is_dir {
            if lock_in_use(&lock_path_for_stage(&path)) {
                continue;
            }
            if let Err(err) = std::fs::remove_dir_all(&path) {
                if err.kind() != io::ErrorKind::NotFound {
                    return Err(Error::Unexpected(format!(
                        "cannot remove the leftover staging directory {}: {err}",
                        path.display()
                    )));
                }
            }
            remove_unlocked_file(&lock_path_for_stage(&path));
        } else if name.ends_with(".lock") && !lock_in_use(&path) {
            let _ = std::fs::remove_file(&path);
        }
    }
    Ok(())
}

/// True when another process holds the lock on `lock`; an unreadable or
/// unlocked lock file is not in use, a file that cannot be opened for locking
/// is treated as in use so a live staging directory is never removed.
fn lock_in_use(lock: &Path) -> bool {
    let file = match OpenOptions::new().read(true).write(true).open(lock) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(_) => true,
    }
}

fn remove_unlocked_file(path: &Path) {
    if path.exists() && !lock_in_use(path) {
        let _ = std::fs::remove_file(path);
    }
}

/// One init's staging directory and its lock. Dropping an unfinished staging
/// removes the staging directory and the lock file, never anything else.
struct Staging {
    stage: PathBuf,
    lock: PathBuf,
    lock_file: Option<File>,
    committed: bool,
}

impl Staging {
    fn begin(parent: &Path, store_name: &OsStr) -> Result<Staging> {
        let stage = parent.join(format!(
            "{}.tmp-{}",
            store_name.to_string_lossy(),
            std::process::id()
        ));
        let lock = lock_path_for_stage(&stage);
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock)
            .map_err(|err| {
                Error::Unexpected(format!(
                    "cannot create the staging lock {}: {err}",
                    lock.display()
                ))
            })?;
        match lock_file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(Error::Unexpected(format!(
                    "another rbd init is already staging {} (lock {})",
                    stage.display(),
                    lock.display()
                )));
            }
            Err(TryLockError::Error(err)) => {
                return Err(Error::Unexpected(format!(
                    "cannot lock the staging file {}: {err}",
                    lock.display()
                )));
            }
        }
        Ok(Staging {
            stage,
            lock,
            lock_file: Some(lock_file),
            committed: false,
        })
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_dir_all(&self.stage);
        }
        drop(self.lock_file.take());
        let _ = std::fs::remove_file(&self.lock);
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{clean_leftovers, lock_path_for_stage};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn temp_parent(tag: &str) -> PathBuf {
        let index = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("rbd-init-{tag}-{}-{index}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp parent");
        dir
    }

    fn make_staging(parent: &std::path::Path, name: &str, marker: &str) -> PathBuf {
        let dir = parent.join(name);
        std::fs::create_dir_all(dir.join("data")).expect("create staging dir");
        std::fs::write(dir.join(marker), "x").expect("write marker");
        dir
    }

    #[test]
    fn cleanup_removes_only_store_staging_siblings() {
        let parent = temp_parent("cleanup-scope");
        let stale = make_staging(&parent, ".rbd.tmp-1", "config.yaml");
        let other = make_staging(&parent, "other.tmp-1", "config.yaml");
        let kept = make_staging(&parent, ".rbd.keep", "config.yaml");
        let stale_lock = lock_path_for_stage(&stale);
        std::fs::write(&stale_lock, "").expect("write stale lock");

        clean_leftovers(&parent, std::ffi::OsStr::new(".rbd")).expect("cleanup succeeds");

        assert!(
            !stale.exists(),
            "the leftover staging directory must be removed"
        );
        assert!(!stale_lock.exists(), "its lock file must be removed");
        assert!(other.exists(), "other.tmp-1 must be untouched");
        assert!(kept.exists(), ".rbd.keep must be untouched");
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn cleanup_skips_a_staging_directory_whose_lock_is_held() {
        let parent = temp_parent("cleanup-lock");
        let live = make_staging(&parent, ".rbd.tmp-2", "config.yaml");
        let lock = lock_path_for_stage(&live);
        let held = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock)
            .expect("open lock");
        held.try_lock().expect("take the lock");

        clean_leftovers(&parent, std::ffi::OsStr::new(".rbd")).expect("cleanup succeeds");
        assert!(
            live.exists(),
            "a staging directory in use must not be removed"
        );
        assert!(lock.exists(), "its held lock file must not be removed");

        held.unlock().expect("release the lock");
        drop(held);
        clean_leftovers(&parent, std::ffi::OsStr::new(".rbd")).expect("cleanup succeeds again");
        assert!(
            !live.exists(),
            "once the lock is free the leftover is removed"
        );
        assert!(!lock.exists(), "and so is its lock file");
        let _ = std::fs::remove_dir_all(&parent);
    }
}
