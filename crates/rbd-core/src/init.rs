//! Store creation: `rbd init` (design doc sections 3.2, 4b and 6; ADR 0004).
//!
//! `init` resolves first: a store found by the resolver (or by the explicit
//! `--dir`/`RBD_DIR` directory) is a rerun and nothing is written. Only when
//! resolution finds nothing is the placement path computed and the store built
//! in `<store>.tmp-<pid>` beside the target, then renamed into place last.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::{
    default_prefix, is_store, validate_prefix, Config, DEFAULT_BRANCH, SCHEMA_VERSION,
};
use crate::error::{Error, Result};
use crate::git::{
    first_tracked_symlink, git_command, git_remote_command, git_stdout_allow_failure,
};
use crate::resolve::{
    account_home_dir, canonicalize, classify_rbd, explicit_no_store_prefix, explicit_root_hint,
    find_jj_workspace, home_store_allowed, home_store_hint, is_linked_worktree, join_cwd, path_eq,
    resolve_for_init, resolve_jj_primary, shared_store_from_git, GitCliProbe, GitProbe,
    InitResolution, RbdDir, ResolveRequest,
};
use crate::store::{open_store, OpenMode};
use crate::url::{redact_url, redact_urls};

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

/// The data vault's committed ontology file (ADR 0007). Relate 1.7.0 refuses
/// to reload a vault where a relationship type has only property-carrying
/// (map-form) link entries and no file declares that type with a bare
/// wikilink; this declaration travels with the notes in the vault.
pub const ONTOLOGY_FILE: &str = "ontology.yaml";

/// The vault ontology's version header (ADR 0011): the first line of
/// [`DATA_ONTOLOGY`] is `# rbd-ontology: <ONTOLOGY_VERSION>`. A change that
/// rewrites existing notes bumps it and ships a migration in `sync`/`doctor`.
pub const ONTOLOGY_VERSION: u32 = 1;

/// The committed ontology: the labels rbd writes and every endpoint
/// combination of its relationship types that can carry properties, so a new
/// property-carrying edge never breaks the load.
pub const DATA_ONTOLOGY: &str = r#"# rbd-ontology: 1
schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json
id: rbd-vault
version: "1"
nodes:
  issue:
    label: Issue
  wisp:
    label: Wisp
  gate:
    label: Gate
  comment:
    label: Comment
  memory:
    label: Memory
relationships:
  blocks_issue_issue:
    type: BLOCKS
    from: { node: issue }
    to: { node: issue }
  blocks_issue_wisp:
    type: BLOCKS
    from: { node: issue }
    to: { node: wisp }
  blocks_wisp_issue:
    type: BLOCKS
    from: { node: wisp }
    to: { node: issue }
  blocks_wisp_wisp:
    type: BLOCKS
    from: { node: wisp }
    to: { node: wisp }
  waits_for_issue_issue:
    type: WAITS_FOR
    from: { node: issue }
    to: { node: issue }
  waits_for_issue_wisp:
    type: WAITS_FOR
    from: { node: issue }
    to: { node: wisp }
  waits_for_wisp_issue:
    type: WAITS_FOR
    from: { node: wisp }
    to: { node: issue }
  waits_for_wisp_wisp:
    type: WAITS_FOR
    from: { node: wisp }
    to: { node: wisp }
  parent_of_issue_issue:
    type: PARENT_OF
    from: { node: issue }
    to: { node: issue }
  parent_of_issue_wisp:
    type: PARENT_OF
    from: { node: issue }
    to: { node: wisp }
  parent_of_wisp_issue:
    type: PARENT_OF
    from: { node: wisp }
    to: { node: issue }
  parent_of_wisp_wisp:
    type: PARENT_OF
    from: { node: wisp }
    to: { node: wisp }
  related_issue_issue:
    type: RELATED
    from: { node: issue }
    to: { node: issue }
  related_issue_wisp:
    type: RELATED
    from: { node: issue }
    to: { node: wisp }
  related_wisp_issue:
    type: RELATED
    from: { node: wisp }
    to: { node: issue }
  related_wisp_wisp:
    type: RELATED
    from: { node: wisp }
    to: { node: wisp }
  discovered_from_issue_issue:
    type: DISCOVERED_FROM
    from: { node: issue }
    to: { node: issue }
  discovered_from_issue_wisp:
    type: DISCOVERED_FROM
    from: { node: issue }
    to: { node: wisp }
  discovered_from_wisp_issue:
    type: DISCOVERED_FROM
    from: { node: wisp }
    to: { node: issue }
  discovered_from_wisp_wisp:
    type: DISCOVERED_FROM
    from: { node: wisp }
    to: { node: wisp }
  gates_gate_issue:
    type: GATES
    from: { node: gate }
    to: { node: issue }
  on_comment_issue:
    type: ON
    from: { node: comment }
    to: { node: issue }
"#;

/// The deterministic root commit's message (ADR 0004, decision 5).
pub const COMMIT_MESSAGE: &str = "rbd: initialize data store";

/// Quote one shell word for git's merge driver config: `\` becomes `/` and
/// `"`, `$` and `` ` `` are escaped, then the result is wrapped in double
/// quotes (design section 5). git runs the driver through its bundled `sh` on
/// Windows, so forward slashes and the quotes survive there too.
pub fn quote_shell_word(word: &str) -> String {
    let mut quoted = String::with_capacity(word.len() + 2);
    quoted.push('"');
    for ch in word.chars() {
        match ch {
            '\\' => quoted.push('/'),
            '"' => quoted.push_str("\\\""),
            '$' => quoted.push_str("\\$"),
            '`' => quoted.push_str("\\`"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// The merge driver command registered in the data repository's git config:
/// the running executable (forward-slash, quoted) with the driver arguments.
/// Falls back to `rbd` when the current executable cannot be read.
pub fn merge_driver_command() -> String {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|path| path.to_str().map(str::to_string))
        .unwrap_or_else(|| "rbd".to_string());
    driver_command_for(&exe)
}

/// The driver command for one executable path: quoted, forward-slash, with
/// the driver arguments.
fn driver_command_for(exe: &str) -> String {
    format!("{} merge-driver %O %A %B %P", quote_shell_word(exe))
}

/// Register the rbd merge driver and `core.autocrlf=false` in the data
/// repository at `data` (design section 5). `init` writes this and `sync`
/// re-asserts it on every run so a moved or upgraded binary heals itself;
/// `doctor` will do the same (step 7).
pub fn register_merge_driver(data: &Path) -> Result<()> {
    run_git(
        data,
        &["config", "merge.rbd.driver", &merge_driver_command()],
        &[],
    )?;
    run_git(data, &["config", "core.autocrlf", "false"], &[])?;
    Ok(())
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
    /// The `--remote` flag: the git remote URL for the data branch. Beats an
    /// inferred `remote.origin.url`.
    pub remote: Option<String>,
    /// The `--local` flag: create a local-only store, overriding any inferred
    /// `remote.origin.url`.
    pub local: bool,
}

/// The `rbd init` result (section 4b). Serialized as the JSON data block, the
/// eight documented fields only; `redirected_from` is skipped in JSON, since
/// only the text form needs it (`(redirected from <stub>)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InitOutcome {
    #[serde(serialize_with = "crate::envelope::serialize_path")]
    pub store: PathBuf,
    #[serde(serialize_with = "crate::envelope::serialize_path")]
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

/// `RBD_DIR` with an empty value treated as unset (as `HOME` is): an exported
/// but empty value must not name the cwd itself as the store directory.
fn env_dir_path(options: &InitOptions) -> Option<PathBuf> {
    options
        .env_dir
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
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
    // `--local` and `--remote` contradict each other: a usage error before
    // anything is resolved or written.
    if options.local && options.remote.is_some() {
        return Err(Error::Usage(
            "--local and --remote cannot be used together".to_string(),
        ));
    }
    // An empty or option-like `--remote` is a missing argument, never a path:
    // `""` would otherwise resolve to the project root and `-x` could reach
    // git as an option.
    if let Some(remote) = options.remote.as_deref() {
        let trimmed = remote.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            return Err(Error::Usage("--remote needs a URL".to_string()));
        }
    }
    let cwd = canonicalize(&options.cwd);
    let project_root = project_root_for(&cwd, probe);
    let env_dir = env_dir_path(options);
    let request = ResolveRequest {
        cwd: cwd.clone(),
        dir_flag: options.dir_flag.clone(),
        env_dir: env_dir.clone(),
    };
    let home = account_home_dir();
    let failed = match resolve_for_init(&request, probe, home.as_deref())? {
        InitResolution::Found(resolved) => {
            return rerun_outcome(
                options,
                &resolved.store,
                resolved.redirected_from,
                &project_root,
            );
        }
        InitResolution::NothingFound => None,
        InitResolution::Failed(err) => Some(err),
    };

    let explicit: Option<&str> = if options.dir_flag.is_some() {
        Some("--dir")
    } else if env_dir.is_some() {
        Some("RBD_DIR")
    } else {
        None
    };
    let target = init_placement(options, &cwd, probe)?;
    // D9: an automatic placement at `$HOME/.rbd` would never be adopted by
    // the resolver unless the repository root is the home directory itself,
    // so refuse to create it. An explicit `--dir`/`RBD_DIR` may name it (D7).
    if explicit.is_none() {
        if let Some(home) = home.as_deref() {
            let home_rbd = home.join(".rbd");
            if path_eq(&target, &home_rbd) && !home_store_allowed(&cwd, probe, home) {
                let lead = if is_store(&home_rbd) {
                    format!("{} already holds a store", home_rbd.display())
                } else {
                    format!("cannot create a store at {}", home_rbd.display())
                };
                return Err(Error::Usage(format!("{lead}, but {}", home_store_hint())));
            }
        }
    }
    let target_kind = classify_rbd(&target);

    // A `.rbd` redirect stub whose target is missing or not a store (a working
    // redirect was followed by the resolver above and was a rerun).
    if let RbdDir::Stub(redirect) = &target_kind {
        if is_store(redirect) {
            return rerun_outcome(options, redirect, Some(target), &project_root);
        }
        return Err(Error::Usage(format!(
            "this directory redirects to {}, which is not a store",
            redirect.display()
        )));
    }

    if let Some(err) = failed {
        return Err(err);
    }

    match target_kind {
        RbdDir::Store => return rerun_outcome(options, &target, None, &project_root),
        RbdDir::Absent => {}
        RbdDir::Stub(_) => unreachable!("the redirect stub was handled above"),
        RbdDir::Broken => {
            if !is_empty_dir(&target) {
                if let Some(source) = explicit {
                    if let Some(hint) = explicit_root_hint(&target) {
                        return Err(Error::Usage(format!(
                            "{}{hint}",
                            explicit_no_store_prefix(&target, source)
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

    let remote = select_remote(options, &cwd, &project_root, probe)?;
    create_store(options, &target, remote.as_deref(), &project_root)
}

/// The placement path for a new store (D13, section 3.2): the explicit
/// `--dir`/`RBD_DIR` directory itself, the shared store of the git repository
/// found from `cwd`, `<primary>/.rbd` for a jj secondary workspace,
/// `<workspace root>/.rbd` for a primary jj workspace with no git answer, or
/// `<cwd>/.rbd` outside any repository.
pub(crate) fn init_placement(
    options: &InitOptions,
    cwd: &Path,
    probe: &dyn GitProbe,
) -> Result<PathBuf> {
    if let Some(raw) = options.dir_flag.clone().or_else(|| env_dir_path(options)) {
        // The named directory is the store itself: no `.rbd` suffix and no
        // layout lookup; a relative path is resolved against the cwd.
        return Ok(canonicalize(&join_cwd(cwd, &raw)));
    }
    let raw_git = probe.probe(cwd);
    let jj = find_jj_workspace(cwd);
    let jj_secondary = jj.as_ref().is_some_and(|workspace| workspace.is_secondary);
    // D2: a bare-container or plain-repository git answer from inside a jj
    // secondary workspace does not count; the jj pointer rule applies. A
    // colocated linked-worktree answer still lets git win.
    let git = match raw_git {
        Some(info) if jj_secondary && !is_linked_worktree(&info) => None,
        other => other,
    };
    if let Some(info) = git {
        return Ok(shared_store_from_git(&info));
    }
    if let Some(workspace) = jj {
        if workspace.is_secondary {
            let primary = resolve_jj_primary(&workspace)?;
            return Ok(match probe.probe(&primary) {
                Some(info) => shared_store_from_git(&info),
                None => primary.join(".rbd"),
            });
        }
        return Ok(workspace.root.join(".rbd"));
    }
    Ok(cwd.join(".rbd"))
}

/// The rerun body (D13, D16): the found store's recorded configuration,
/// unchanged; an explicit `--prefix`, `--remote` or `--local` that differs
/// from what the store records is a usage error. Comparison uses explicit
/// flags only: an inferred `remote.origin.url` is never implied on a rerun.
fn rerun_outcome(
    options: &InitOptions,
    store: &Path,
    redirected_from: Option<PathBuf>,
    project_root: &Path,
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
    let recorded = if config.remote.is_empty() {
        None
    } else {
        recorded_remote_url(store)
    };
    if options.local {
        if !config.remote.is_empty() {
            return Err(Error::Usage(remote_change_message(recorded.as_deref())));
        }
    } else if let Some(remote) = options.remote.as_deref() {
        let equal = match recorded.as_deref() {
            Some(current) => {
                normalize_remote_url(remote, project_root)
                    == normalize_remote_url(current, project_root)
            }
            None => false,
        };
        if !equal {
            return Err(Error::Usage(remote_change_message(recorded.as_deref())));
        }
    }
    let remote = recorded.as_deref().map(redact_url);
    // Sync is available only when the recorded URL could actually be read, so
    // a damaged store (config says `remote: origin`, no URL found) reports a
    // null remote and `sync_available: false` together.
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

/// The project root a relative `--remote` path resolves against (D14): the
/// work tree root of the repository `cwd` is in, or `cwd` itself.
fn project_root_for(cwd: &Path, probe: &dyn GitProbe) -> PathBuf {
    probe
        .probe(cwd)
        .and_then(|info| info.toplevel)
        .unwrap_or_else(|| cwd.to_path_buf())
}

/// The remote URL for a new store (D14): `--local` means none, `--remote`
/// beats an inferred `remote.origin.url`, otherwise the project repository's
/// origin URL is inferred through the probe's common directory. A relative
/// local-path URL is resolved against the project root and stored absolute.
fn select_remote(
    options: &InitOptions,
    cwd: &Path,
    project_root: &Path,
    probe: &dyn GitProbe,
) -> Result<Option<String>> {
    if options.local {
        return Ok(None);
    }
    let url = match options.remote.as_deref() {
        Some(remote) => Some(remote.to_string()),
        None => inferred_origin_url(cwd, probe),
    };
    Ok(url.map(|url| resolve_remote_url(&url, project_root)))
}

/// `git config --local --get remote.origin.url` of the repository `cwd` is
/// in, run in the probe's common directory so a bare container works too. The
/// global and system git config are never consulted.
fn inferred_origin_url(cwd: &Path, probe: &dyn GitProbe) -> Option<String> {
    let info = probe.probe(cwd)?;
    let url = git_stdout_allow_failure(
        &info.common_dir,
        &["config", "--local", "--get", "remote.origin.url"],
    )?;
    if url.is_empty() {
        None
    } else {
        Some(url)
    }
}

/// The URL a store records in its data repository's `remote.origin.url`, read
/// unredacted (D16) from that repository's local config only.
fn recorded_remote_url(store: &Path) -> Option<String> {
    let data = store.join("data");
    // Only trust the store's own data repository: without its `.git`, git
    // would walk up and report the enclosing project's origin URL instead.
    if !data.join(".git").exists() {
        return None;
    }
    let url =
        git_stdout_allow_failure(&data, &["config", "--local", "--get", "remote.origin.url"])?;
    if url.is_empty() {
        None
    } else {
        Some(url)
    }
}

/// The rerun message for a differing `--remote` or `--local` (D16), showing
/// the recorded URL redacted (or `none` for a local-only store).
fn remote_change_message(recorded: Option<&str>) -> String {
    let shown = recorded
        .map(redact_url)
        .unwrap_or_else(|| "none".to_string());
    format!(
        "store exists with remote {shown}; change the data repository's origin remote and config.yaml's remote to change it"
    )
}

/// True for an scp-like git URL (`git@host:path`): a non-empty host part with
/// no path separator before the first `:`, and a non-empty path after it.
fn is_scp_like(url: &str) -> bool {
    if url.contains("://") {
        return false;
    }
    match url.split_once(':') {
        Some((host, path)) => !host.is_empty() && !path.is_empty() && !host.contains(['/', '\\']),
        None => false,
    }
}

/// True when `url` is a filesystem path rather than a git URL: an absolute
/// path, or a relative path that is not an scp-like `host:path`.
fn is_local_path_url(url: &str) -> bool {
    if url.contains("://") {
        return false;
    }
    let path = Path::new(url);
    path.is_absolute() || (!is_scp_like(url) && path.is_relative())
}

/// Resolve a relative local-path URL against `project_root` and canonicalise
/// it; other URLs (and an absolute path) keep their form.
fn resolve_remote_url(url: &str, project_root: &Path) -> String {
    if is_local_path_url(url) {
        let path = Path::new(url);
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            project_root.join(path)
        };
        canonicalize(&absolute).display().to_string()
    } else {
        url.to_string()
    }
}

/// Normalise one URL for rerun comparison (D16): local paths are resolved
/// against the project root and canonicalised, other URLs lose one trailing
/// `/`, and the comparison itself is always unredacted.
fn normalize_remote_url(url: &str, project_root: &Path) -> String {
    if is_local_path_url(url) {
        resolve_remote_url(url, project_root)
    } else {
        match url.strip_suffix('/') {
            Some(trimmed) => trimmed.to_string(),
            None => url.to_string(),
        }
    }
}

/// The `remote_unavailable` error for a transport failure reaching `url`
/// (D16): the URL and git's stderr are shown redacted, with the hint that
/// `rbd init --local` creates a store without a remote.
fn remote_unavailable(url: &str, detail: &str) -> Error {
    Error::RemoteUnavailable(format!(
        "cannot reach remote {}: {}; use `rbd init --local` to create a store without a remote",
        redact_url(url),
        redact_urls(detail)
    ))
}

/// Run a git command whose failure counts as a transport failure reaching
/// `url`: its stdout on a zero exit, `remote_unavailable` otherwise.
fn run_git_remote(dir: &Path, url: &str, args: &[&str]) -> Result<String> {
    let output = git_remote_command(dir, args).output().map_err(|err| {
        remote_unavailable(url, &format!("cannot run git in {}: {err}", dir.display()))
    })?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).to_string());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let detail = if stderr.is_empty() {
        output.status.to_string()
    } else {
        stderr
    };
    Err(remote_unavailable(url, &detail))
}

/// Build the store in `<store>.tmp-<pid>` beside `target` and rename it into
/// place (D13). Any failure removes only the staging directory.
fn create_store(
    options: &InitOptions,
    target: &Path,
    remote: Option<&str>,
    project_root: &Path,
) -> Result<InitOutcome> {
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
    // A concurrent init's leftover cleanup can delete a staging directory
    // whose lock file was created but not yet locked (the create-then-lock
    // window) and whose stage then looks unlocked; a build whose stage
    // vanished is retried once after one more cleanup pass.
    let mut attempts = 0;
    let (mut staging, decision) = loop {
        let staging = Staging::begin(parent, store_name)?;
        match build_staged_store(&staging.stage, target, options, remote) {
            Ok(decision) => break (staging, decision),
            Err(_) if attempts == 0 && !staging.stage.exists() => {
                attempts += 1;
                drop(staging);
                clean_leftovers(parent, store_name)?;
            }
            Err(err) => return Err(err),
        }
    };
    if target.exists() {
        if is_store(target) {
            // Another init won while this one was staging: a rerun.
            return rerun_outcome(options, target, None, project_root);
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
                return rerun_outcome(options, target, None, project_root);
            }
            return Err(Error::Unexpected(format!(
                "cannot move the staged store to {}: {err}",
                target.display()
            )));
        }
    }
    drop(staging);

    // The adoption warnings are printed only now that the store is in place,
    // so a first init that fails and rolls back prints none.
    for warning in &decision.warnings {
        eprintln!("warning: {warning}");
    }

    let store = canonicalize(target);
    let data = canonicalize(&store.join("data"));
    Ok(InitOutcome {
        store,
        data,
        prefix: decision.prefix,
        branch: DEFAULT_BRANCH.to_string(),
        remote: remote.map(redact_url),
        sync_available: remote.is_some(),
        created: true,
        prefix_source: decision.source,
        redirected_from: None,
    })
}

/// What choosing the prefix for a new store decided, with any warnings to
/// print on stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrefixDecision {
    pub prefix: String,
    pub source: PrefixSource,
    pub warnings: Vec<String>,
}

/// Count the issue prefixes on a checked-out data branch (D12, ADR 0017):
/// direct `Issue/*.md` entries only, each file stem parsed by
/// [`crate::ids::parse_id`] and counted only when it is an Issue id shape
/// (`IdKind::Issue`) under its parsed prefix — a child stem such as
/// `pi-rex-8qpl.1.md` counts under `pi-rex`, a Wisp stem
/// (`pi-rex-w-8qpl.md`), a short Gate or Comment id (`gate-12345678.md`,
/// `cmt-12345678.md`), a malformed stem and a non-markdown entry
/// (`index.md`, `-foo.md`, `abc-.md`, `Abc-x.md`, a directory) are ignored.
/// Sorted by count descending, then prefix ascending. Never opens the store.
pub(crate) fn branch_prefix_candidates(data_dir: &Path) -> Vec<(String, usize)> {
    let entries = match std::fs::read_dir(data_dir.join("Issue")) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".md") else {
            continue;
        };
        let Ok(shape) = crate::ids::parse_id(stem) else {
            continue;
        };
        if shape.kind != crate::ids::IdKind::Issue {
            continue;
        }
        *counts.entry(shape.prefix.to_string()).or_insert(0) += 1;
    }
    let mut candidates: Vec<(String, usize)> = counts.into_iter().collect();
    candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    candidates
}

/// Choose the prefix for a new store (D12): an explicit `--prefix` wins and
/// warns when the branch holds issues under other or mixed prefixes; without
/// one, issues on the branch adopt the most common prefix (ties alphabetically
/// first) and warn with the counts when mixed; a branch with no issues
/// derives the default from the store's parent directory.
pub(crate) fn decide_prefix(
    explicit: Option<&str>,
    candidates: &[(String, usize)],
    target: &Path,
) -> Result<PrefixDecision> {
    if let Some(prefix) = explicit {
        validate_prefix(prefix)?;
    }
    let mixed = candidates.len() > 1;
    let counts = format_prefix_counts(candidates);
    match explicit {
        Some(prefix) => {
            let mut warnings = Vec::new();
            if let Some((top, _)) = candidates.first() {
                if mixed {
                    warnings.push(format!(
                        "data branch issues use mixed prefixes ({counts}); using --prefix {prefix}"
                    ));
                } else if top != prefix {
                    warnings.push(format!(
                        "data branch issues use prefix {top} ({counts}); using --prefix {prefix}"
                    ));
                }
            }
            Ok(PrefixDecision {
                prefix: prefix.to_string(),
                source: PrefixSource::Flag,
                warnings,
            })
        }
        None => match candidates.first() {
            Some((top, _)) => {
                let mut warnings = Vec::new();
                if mixed {
                    warnings.push(format!(
                        "data branch issues use mixed prefixes ({counts}); adopting {top}"
                    ));
                }
                Ok(PrefixDecision {
                    prefix: top.clone(),
                    source: PrefixSource::Adopted,
                    warnings,
                })
            }
            None => Ok(PrefixDecision {
                prefix: default_prefix(target),
                source: PrefixSource::Derived,
                warnings: Vec::new(),
            }),
        },
    }
}

fn format_prefix_counts(candidates: &[(String, usize)]) -> String {
    candidates
        .iter()
        .map(|(prefix, count)| format!("{prefix}: {count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Pick the prefix for a new store from the notes already present in the
/// staging data directory and write the store's `config.yaml` with that prefix
/// (`prefix_source` is never stored). Any warnings come back in the decision
/// and are printed by the caller once the store is in place, so a rolled-back
/// init prints none.
pub(crate) fn adopt_prefix(
    stage: &Path,
    data: &Path,
    target: &Path,
    explicit: Option<&str>,
    remote: &str,
) -> Result<PrefixDecision> {
    let candidates = branch_prefix_candidates(data);
    let decision = decide_prefix(explicit, &candidates, target)?;
    Config {
        schema_version: SCHEMA_VERSION,
        prefix: decision.prefix.clone(),
        remote: remote.to_string(),
        branch: DEFAULT_BRANCH.to_string(),
        unknown: Vec::new(),
    }
    .write(stage)?;
    Ok(decision)
}

/// Build the store's files inside `stage`: the data repository (D14, D15),
/// the prefix chosen from any notes already in `data` (D12), and
/// `config.yaml`, `lock`, `conflicts.jsonl` and `.gitignore`. With a remote
/// URL the data repository gets `origin` and:
/// - an `rbd-data` branch on the remote is fetched and checked out, its notes
///   and history preserved and no new commit made;
/// - an absent branch keeps the orphan `rbd-data` branch with the
///   deterministic root commit (D15);
/// - an unreachable remote is `remote_unavailable` (D16), and the caller's
///   staging cleanup leaves nothing behind.
///
/// `init` never pushes.
fn build_staged_store(
    stage: &Path,
    target: &Path,
    options: &InitOptions,
    remote: Option<&str>,
) -> Result<PrefixDecision> {
    std::fs::create_dir(stage).map_err(|err| {
        Error::Unexpected(format!(
            "cannot create the staging directory {}: {err}",
            stage.display()
        ))
    })?;
    let data = stage.join("data");
    std::fs::create_dir(&data)
        .map_err(|err| Error::Unexpected(format!("cannot create {}: {err}", data.display())))?;
    run_git(
        &data,
        &["init", "-q", &format!("--initial-branch={DEFAULT_BRANCH}")],
        &[],
    )?;
    // Every behavior that could come from the user's git config is overridden
    // on each git call in the data repository, so init works with no identity
    // configured, hostile config cannot block it and independent inits hash
    // the same.
    let hooks = format!(
        "core.hooksPath={}",
        data.join(".git").join("rbd-no-hooks").display()
    );
    let hooks_arg = hooks.as_str();
    let isolated = [
        "-c",
        "core.autocrlf=false",
        "-c",
        "core.safecrlf=false",
        "-c",
        hooks_arg,
    ];
    register_merge_driver(&data)?;

    let branch_present = match remote {
        Some(url) => {
            run_git(&data, &["remote", "add", "origin", url], &[])?;
            let refspec =
                format!("+refs/heads/{DEFAULT_BRANCH}:refs/remotes/origin/{DEFAULT_BRANCH}");
            run_git(&data, &["config", "remote.origin.fetch", &refspec], &[])?;
            let branch = format!("refs/heads/{DEFAULT_BRANCH}");
            let listing =
                run_git_remote(&data, url, &["ls-remote", "--heads", url, branch.as_str()])?;
            if listing.trim().is_empty() {
                false
            } else {
                // A transport failure on the fetch is `remote_unavailable` too.
                run_git_remote(
                    &data,
                    url,
                    &isolated_args(&isolated, &["fetch", "--no-tags", "origin"]),
                )?;
                let upstream = format!("origin/{DEFAULT_BRANCH}");
                run_git(
                    &data,
                    &isolated_args(
                        &isolated,
                        &["checkout", "-q", "-B", DEFAULT_BRANCH, &upstream],
                    ),
                    &[],
                )?;
                true
            }
        }
        None => false,
    };

    if !branch_present {
        // The orphan branch's fixed contents (D15, ADR 0007).
        write_file(&data.join(".gitignore"), DATA_GITIGNORE)?;
        write_file(&data.join(".gitattributes"), DATA_GITATTRIBUTES)?;
        write_file(&data.join(ONTOLOGY_FILE), DATA_ONTOLOGY)?;
    }

    // The prefix is chosen after the data directory exists, so the notes on a
    // checked-out branch are visible here without opening the store.
    let remote_name = if remote.is_some() { "origin" } else { "" };
    let decision = adopt_prefix(stage, &data, target, options.prefix.as_deref(), remote_name)?;
    write_file(&stage.join("lock"), "")?;
    write_file(&stage.join("conflicts.jsonl"), "")?;
    write_file(&stage.join(".gitignore"), STORE_GITIGNORE)?;

    // A data branch carries regular files only (design section 10): a branch
    // that plants a symbolic link must not make init read or write through it.
    if let Some(path) = first_tracked_symlink(&data)? {
        return Err(Error::Validation(format!(
            "{path} on the data branch is a symbolic link; rbd never reads or writes through a link; remove it from the branch and run `rbd init` again"
        )));
    }
    open_store(&data, OpenMode::Writable)?.close()?;
    if !branch_present {
        run_git(
            &data,
            &isolated_args(
                &isolated,
                &["add", "--", ".gitignore", ".gitattributes", ONTOLOGY_FILE],
            ),
            &[],
        )?;
        run_git(
            &data,
            &isolated_args(
                &isolated,
                &[
                    "-c",
                    "user.name=rbd",
                    "-c",
                    "user.email=rbd@localhost",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-q",
                    "-m",
                    COMMIT_MESSAGE,
                ],
            ),
            COMMIT_ENV,
        )?;
    }
    Ok(decision)
}

/// `isolated` followed by `extra`: the argument list for one isolated git call
/// in the data repository.
fn isolated_args<'a>(isolated: &[&'a str], extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = isolated.to_vec();
    args.extend_from_slice(extra);
    args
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
        "git {} failed in {}: {}",
        redact_urls(&args.join(" ")),
        dir.display(),
        redact_urls(&detail)
    )))
}

fn write_file(path: &Path, contents: &str) -> Result<()> {
    std::fs::write(path, contents)
        .map_err(|err| Error::Unexpected(format!("cannot write {}: {err}", path.display())))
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

    use std::path::Path;

    use super::{
        adopt_prefix, branch_prefix_candidates, clean_leftovers, decide_prefix, driver_command_for,
        init_placement, is_local_path_url, is_scp_like, lock_path_for_stage, normalize_remote_url,
        quote_shell_word, register_merge_driver, remote_change_message, remote_unavailable,
        rerun_outcome, resolve_remote_url, run_git, InitOptions, PrefixSource, DATA_ONTOLOGY,
        ONTOLOGY_VERSION,
    };
    use crate::config::{validate_prefix, Config, DEFAULT_BRANCH, SCHEMA_VERSION};
    use crate::error::Error;
    use crate::resolve::{canonicalize, GitInfo, GitProbe};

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
    fn ontology_header_matches_the_version_constant() {
        assert_eq!(
            DATA_ONTOLOGY.lines().next(),
            Some(format!("# rbd-ontology: {ONTOLOGY_VERSION}").as_str()),
            "the ontology's first line must carry the version constant"
        );
    }

    #[test]
    fn driver_command_for_quotes_the_executable_and_pins_the_arguments() {
        assert_eq!(
            driver_command_for("rbd"),
            "\"rbd\" merge-driver %O %A %B %P"
        );
    }

    #[test]
    fn register_merge_driver_fails_outside_a_git_repository() {
        let dir = temp_parent("driver-outside-repo");
        let err = register_merge_driver(&dir).expect_err("a plain directory is not a repository");
        let message = match err {
            Error::Unexpected(message) => message,
            other => panic!("expected an unexpected error, got {other:?}"),
        };
        assert!(message.contains("git config"), "{message}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quote_shell_word_normalizes_and_escapes_the_executable() {
        assert_eq!(
            quote_shell_word(r"C:\Program Files\rbd\rbd.exe"),
            r#""C:/Program Files/rbd/rbd.exe""#
        );
        assert_eq!(
            quote_shell_word(r#"/opt/a"b/$x/`y`/rbd"#),
            r#""/opt/a\"b/\$x/\`y\`/rbd""#
        );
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
    fn issue_dir(data: &Path) -> PathBuf {
        let issue = data.join("Issue");
        std::fs::create_dir_all(&issue).expect("create Issue dir");
        issue
    }

    fn write_note(data: &Path, name: &str, body: &str) {
        let issue = issue_dir(data);
        std::fs::write(issue.join(name), body).expect("write note");
    }

    #[test]
    fn single_prefix_is_adopted() {
        let data = temp_parent("single-prefix");
        write_note(&data, "abc-1.md", "one");
        write_note(&data, "abc-2.md", "two");

        let candidates = branch_prefix_candidates(&data);
        assert_eq!(candidates, vec![("abc".to_string(), 2)]);

        let decision = decide_prefix(None, &candidates, Path::new("proj/.rbd"))
            .expect("an adopted prefix is never an error");
        assert_eq!(decision.prefix, "abc");
        assert_eq!(decision.source, PrefixSource::Adopted);
        assert!(decision.warnings.is_empty());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn mixed_prefixes_pick_most_common_and_tie_alphabetically() {
        let data = temp_parent("mixed-common");
        write_note(&data, "abc-1.md", "one");
        write_note(&data, "abc-2.md", "two");
        write_note(&data, "xyz-1.md", "three");
        let candidates = branch_prefix_candidates(&data);
        assert_eq!(
            candidates,
            vec![("abc".to_string(), 2), ("xyz".to_string(), 1)]
        );

        let decision = decide_prefix(None, &candidates, Path::new("proj/.rbd")).expect("decide");
        assert_eq!(decision.prefix, "abc");
        assert_eq!(decision.source, PrefixSource::Adopted);
        assert_eq!(decision.warnings.len(), 1, "{:?}", decision.warnings);
        let warning = &decision.warnings[0];
        assert!(warning.contains("abc: 2"), "{warning}");
        assert!(warning.contains("xyz: 1"), "{warning}");
        assert!(warning.contains("adopting abc"), "{warning}");
        let _ = std::fs::remove_dir_all(&data);

        // A one-each tie adopts the alphabetically first prefix.
        let tie = temp_parent("mixed-tie");
        write_note(&tie, "xyz-1.md", "one");
        write_note(&tie, "abc-1.md", "two");
        let candidates = branch_prefix_candidates(&tie);
        assert_eq!(
            candidates,
            vec![("abc".to_string(), 1), ("xyz".to_string(), 1)]
        );
        let decision = decide_prefix(None, &candidates, Path::new("proj/.rbd")).expect("decide");
        assert_eq!(decision.prefix, "abc");
        assert_eq!(decision.source, PrefixSource::Adopted);
        assert_eq!(decision.warnings.len(), 1, "{:?}", decision.warnings);
        let _ = std::fs::remove_dir_all(&tie);
    }

    #[test]
    fn ignores_non_issue_names_and_malformed_stems() {
        let data = temp_parent("ignore-names");
        write_note(&data, "index.md", "index");
        write_note(&data, "-foo.md", "empty prefix");
        write_note(&data, "abc-.md", "empty rest");
        write_note(&data, "Abc-x.md", "uppercase prefix");
        write_note(&data, "note.md", "no hyphen");
        write_note(&data, "abc-1.txt", "not markdown");
        write_note(&data, "abc-ok.md", "counted");
        std::fs::create_dir_all(issue_dir(&data).join("dir-1.md")).expect("create directory entry");
        // A note outside Issue/ is not a top-level issue note.
        std::fs::write(data.join("zzz-1.md"), "outside").expect("write outside note");

        assert_eq!(
            branch_prefix_candidates(&data),
            vec![("abc".to_string(), 1)]
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn missing_or_empty_issue_dir_returns_empty() {
        let data = temp_parent("missing-issue");
        assert!(branch_prefix_candidates(&data).is_empty());
        issue_dir(&data);
        assert!(branch_prefix_candidates(&data).is_empty());
        assert!(branch_prefix_candidates(&data.join("absent")).is_empty());
        let _ = std::fs::remove_dir_all(&data);

        // No issues and no --prefix derives from the store's parent directory.
        let decision = decide_prefix(None, &[], Path::new("MyProject/.rbd")).expect("decide");
        assert_eq!(decision.prefix, "myprojec");
        assert_eq!(decision.source, PrefixSource::Derived);
        assert!(decision.warnings.is_empty());
    }

    #[test]
    fn disagreeing_prefix_warns_and_wins() {
        let root = temp_parent("disagree");
        let stage = root.join("stage");
        std::fs::create_dir(&stage).expect("create stage");
        let data = root.join("data");
        write_note(&data, "abc-1.md", "first\n");
        write_note(&data, "abc-2.md", "second\n");

        let decision = adopt_prefix(&stage, &data, Path::new("proj/.rbd"), Some("zzz"), "")
            .expect("a disagreeing --prefix warns but still succeeds");
        assert_eq!(decision.prefix, "zzz");
        assert_eq!(decision.source, PrefixSource::Flag);
        assert_eq!(decision.warnings.len(), 1, "{:?}", decision.warnings);
        let warning = &decision.warnings[0];
        assert!(warning.contains("zzz"), "{warning}");
        assert!(warning.contains("abc"), "{warning}");

        let config = Config::load(&stage).expect("load config");
        assert_eq!(config.prefix, "zzz");
        let text = std::fs::read_to_string(stage.join("config.yaml")).expect("read config");
        assert!(
            !text.contains("prefix_source"),
            "prefix_source must never be stored: {text:?}"
        );
        // The existing note files are untouched.
        assert_eq!(
            std::fs::read_to_string(data.join("Issue").join("abc-1.md")).expect("read note"),
            "first\n"
        );
        assert_eq!(
            std::fs::read_to_string(data.join("Issue").join("abc-2.md")).expect("read note"),
            "second\n"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn matching_explicit_prefix_does_not_warn() {
        let data = temp_parent("matching-flag");
        write_note(&data, "abc-1.md", "one");
        let decision = decide_prefix(
            Some("abc"),
            &branch_prefix_candidates(&data),
            Path::new("proj/.rbd"),
        )
        .expect("decide");
        assert_eq!(decision.prefix, "abc");
        assert_eq!(decision.source, PrefixSource::Flag);
        assert!(decision.warnings.is_empty());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn mixed_prefix_warning_does_not_fail_and_config_keeps_adopted_prefix() {
        let root = temp_parent("mixed-config");
        let stage = root.join("stage");
        std::fs::create_dir(&stage).expect("create stage");
        let data = root.join("data");
        write_note(&data, "abc-1.md", "one");
        write_note(&data, "abc-2.md", "two");
        write_note(&data, "xyz-1.md", "three");

        let decision = adopt_prefix(&stage, &data, Path::new("proj/.rbd"), None, "")
            .expect("a mixed branch warns but is not an error");
        assert_eq!(decision.prefix, "abc");
        assert_eq!(decision.source, PrefixSource::Adopted);
        assert_eq!(decision.warnings.len(), 1, "{:?}", decision.warnings);

        let config = Config::load(&stage).expect("load config");
        assert_eq!(config.prefix, "abc");
        assert_eq!(config.branch, DEFAULT_BRANCH);
        let text = std::fs::read_to_string(stage.join("config.yaml")).expect("read config");
        assert!(!text.contains("prefix_source"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rerun_with_a_differing_prefix_is_usage_and_writes_nothing() {
        let root = temp_parent("rerun-prefix");
        let store = root.join("store");
        std::fs::create_dir(&store).expect("create store");
        std::fs::create_dir(store.join("data")).expect("create data");
        Config {
            schema_version: SCHEMA_VERSION,
            prefix: "abc".to_string(),
            remote: String::new(),
            branch: DEFAULT_BRANCH.to_string(),
            unknown: Vec::new(),
        }
        .write(&store)
        .expect("write config");
        let options = |prefix: Option<&str>| InitOptions {
            cwd: root.clone(),
            dir_flag: None,
            env_dir: None,
            prefix: prefix.map(str::to_string),
            remote: None,
            local: false,
        };

        let err = rerun_outcome(&options(Some("zzz")), &store, None, &root)
            .expect_err("differing prefix");
        match err {
            Error::Usage(message) => assert_eq!(
                message,
                "store exists with prefix abc; edit config.yaml to change it"
            ),
            other => panic!("expected a usage error, got {other:?}"),
        }

        let rerun =
            rerun_outcome(&options(Some("abc")), &store, None, &root).expect("equal prefix");
        assert!(!rerun.created);
        assert_eq!(rerun.prefix, "abc");
        assert_eq!(rerun.prefix_source, PrefixSource::Config);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_prefix_over_32_characters_is_refused() {
        let long = "a".repeat(33);
        match decide_prefix(Some(&long), &[], Path::new("proj/.rbd")) {
            Err(Error::Usage(message)) => assert!(message.contains("invalid prefix"), "{message}"),
            other => panic!("expected a usage error, got {other:?}"),
        }
        let derived =
            decide_prefix(None, &[], Path::new("averylongdirectoryname/.rbd")).expect("decide");
        assert_eq!(derived.prefix, "averylon");
        assert_eq!(derived.source, PrefixSource::Derived);
    }

    #[test]
    fn invalid_prefixes_are_rejected() {
        assert!(validate_prefix("a-b").is_ok());
        for bad in [
            "gate",
            "cmt",
            "w",
            "foo-w",
            "AB",
            "",
            "abc-",
            "has space",
            "a--b",
        ] {
            assert!(
                validate_prefix(bad).is_err(),
                "validate_prefix must reject {bad:?}"
            );
            match decide_prefix(Some(bad), &[], Path::new("proj/.rbd")) {
                Err(Error::Usage(message)) => {
                    assert!(message.contains("invalid prefix"), "{message}");
                }
                other => panic!("expected a usage error for {bad:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn branch_prefix_candidates_uses_the_issue_splitter() {
        let data = temp_parent("splitter");
        write_note(&data, "pi-rex-8qpl.md", "one");
        write_note(&data, "pi-rex-9abc.md", "two");
        write_note(&data, "pi-rex-8qpl.1.md", "child");
        write_note(&data, "index.md", "index");
        write_note(&data, "gate-12345678.md", "gate id shape");
        write_note(&data, "cmt-12345678.md", "comment id shape");
        write_note(&data, "pi-rex-w-8qpl.md", "wisp id shape");
        assert_eq!(
            branch_prefix_candidates(&data),
            vec![("pi-rex".to_string(), 3)]
        );
        write_note(&data, "abc-9xyz.md", "other prefix");
        let candidates = branch_prefix_candidates(&data);
        assert_eq!(
            candidates,
            vec![("pi-rex".to_string(), 3), ("abc".to_string(), 1)]
        );
        let decision = decide_prefix(None, &candidates, Path::new("proj/.rbd")).expect("decide");
        assert_eq!(decision.prefix, "pi-rex");
        assert!(
            decision
                .warnings
                .iter()
                .any(|w| w.contains("mixed prefixes")),
            "{:?}",
            decision.warnings
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn remote_url_variants_normalise_for_rerun_comparison() {
        let root = Path::new("/work/project");
        // Equal unredacted URLs compare equal; a redacted display form never does.
        assert_eq!(
            normalize_remote_url("https://token@host/repo.git", root),
            "https://token@host/repo.git"
        );
        assert_ne!(
            normalize_remote_url("https://token@host/repo.git", root),
            normalize_remote_url("https://***@host/repo.git", root),
            "the redacted display form must not compare equal to the real URL"
        );
        assert_eq!(
            normalize_remote_url("https://user:password@host/repo.git", root),
            "https://user:password@host/repo.git"
        );
        assert_ne!(
            normalize_remote_url("https://user:password@host/repo.git", root),
            normalize_remote_url("https://user:other@host/repo.git", root)
        );
        // http and https stay distinct, and the userinfo is compared exactly.
        assert_ne!(
            normalize_remote_url("http://host/repo.git", root),
            normalize_remote_url("https://host/repo.git", root)
        );
        assert_ne!(
            normalize_remote_url("https://a@host/repo.git", root),
            normalize_remote_url("https://b@host/repo.git", root)
        );
        // One trailing slash is trimmed; a second one is not.
        assert_eq!(
            normalize_remote_url("https://host/repo.git/", root),
            normalize_remote_url("https://host/repo.git", root)
        );
        assert_ne!(
            normalize_remote_url("https://host/repo.git//", root),
            normalize_remote_url("https://host/repo.git", root)
        );
        // ssh forms are compared exactly as they are.
        assert_eq!(normalize_remote_url("git@host:path", root), "git@host:path");
        assert_eq!(
            normalize_remote_url("ssh://git@host/path", root),
            "ssh://git@host/path"
        );
        assert_ne!(
            normalize_remote_url("git@host:path", root),
            normalize_remote_url("git@host:other", root)
        );
    }

    #[test]
    fn local_remote_paths_resolve_against_the_project_root_and_canonicalise() {
        let root = temp_parent("remote-paths");
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("create the project dir");
        let bare = root.join("remotes").join("data.git");
        std::fs::create_dir_all(&bare).expect("create the bare dir");
        let expected = crate::resolve::canonicalize(&bare).display().to_string();

        assert!(is_local_path_url("../remotes/data.git"));
        assert!(is_local_path_url(&expected));
        assert!(!is_local_path_url("git@host:path"));
        assert!(!is_local_path_url("ssh://git@host/path"));
        assert!(!is_local_path_url("https://host/repo.git"));
        assert!(is_scp_like("git@host:path"));
        assert!(!is_scp_like("https://host/repo.git"));
        assert!(!is_scp_like("/plain/path"));

        // A relative path resolves against the project root (never the cwd)
        // and is stored absolute; a trailing slash canonicalises away.
        assert_eq!(
            resolve_remote_url("../remotes/data.git", &project),
            expected
        );
        assert_eq!(
            resolve_remote_url("../remotes/data.git/", &project),
            expected
        );
        assert_eq!(
            resolve_remote_url(&format!("{expected}/"), &project),
            expected
        );
        assert_eq!(
            normalize_remote_url("../remotes/data.git", &project),
            normalize_remote_url(&expected, &project)
        );
        // Non-path URLs keep their form.
        assert_eq!(
            resolve_remote_url("https://token@host/repo.git", &project),
            "https://token@host/repo.git"
        );
        assert_eq!(
            resolve_remote_url("git@host:path", &project),
            "git@host:path"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn the_remote_change_message_shows_the_recorded_url_redacted() {
        let message = remote_change_message(Some("https://user:password@host/repo.git"));
        assert_eq!(
            message,
            "store exists with remote https://***@host/repo.git; change the data repository's origin remote and config.yaml's remote to change it"
        );
        assert!(!message.contains("password"));
        assert_eq!(
            remote_change_message(None),
            "store exists with remote none; change the data repository's origin remote and config.yaml's remote to change it"
        );
        // ssh forms print unchanged.
        assert!(remote_change_message(Some("git@host:path")).contains("remote git@host:path;"));
    }

    #[test]
    fn remote_unavailable_redacts_the_url_and_its_git_stderr() {
        let err = remote_unavailable(
            "https://user:token@host/r.git",
            "fatal: unable to access 'https://user:token@host/r.git': failed",
        );
        assert_eq!(err.exit_code(), 7);
        assert!(err.retryable());
        match &err {
            Error::RemoteUnavailable(message) => {
                assert!(
                    message.starts_with("cannot reach remote https://***@host/r.git: "),
                    "{message}"
                );
                assert!(
                    message.contains("unable to access 'https://***@host/r.git'"),
                    "{message}"
                );
                assert!(!message.contains("token"), "{message}");
                assert!(
                    message
                        .ends_with("; use `rbd init --local` to create a store without a remote"),
                    "{message}"
                );
            }
            other => panic!("expected remote_unavailable, got {other:?}"),
        }
        // ssh forms stay as they are, in the URL and in git's stderr.
        match remote_unavailable("git@host:path", "fatal: could not read from git@host:path") {
            Error::RemoteUnavailable(message) => {
                assert!(
                    message.starts_with("cannot reach remote git@host:path: "),
                    "{message}"
                );
                assert!(
                    message.contains("could not read from git@host:path"),
                    "{message}"
                );
            }
            other => panic!("expected remote_unavailable, got {other:?}"),
        }
    }

    #[test]
    fn recorded_remote_url_never_reads_the_enclosing_project_origin() {
        let root = temp_parent("recorded-origin");
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("create the project dir");
        // Pin HOME to a fixture home whose global config also has an origin,
        // so neither the project's nor the global config can supply the URL.
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("create the fixture home");
        std::fs::write(
            home.join(".gitconfig"),
            "[remote \"origin\"]\n\turl = https://global@host/global.git\n",
        )
        .expect("write the global git config");
        for args in [
            vec!["init", "-q"],
            vec!["remote", "add", "origin", "https://token@host/project.git"],
        ] {
            let output = crate::git::git_command(&project, &args)
                .env("HOME", &home)
                .env("USERPROFILE", &home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .expect("run git");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        // The store records `remote: origin` but has no data repository of its
        // own, so git run in `data/` would walk up to the project's origin.
        let store = project.join(".rbd");
        std::fs::create_dir_all(store.join("data")).expect("create the data dir");
        Config {
            schema_version: SCHEMA_VERSION,
            prefix: "abc".to_string(),
            remote: "origin".to_string(),
            branch: DEFAULT_BRANCH.to_string(),
            unknown: Vec::new(),
        }
        .write(&store)
        .expect("write config");

        let options = |remote: Option<&str>| InitOptions {
            cwd: project.clone(),
            dir_flag: None,
            env_dir: None,
            prefix: None,
            remote: remote.map(str::to_string),
            local: false,
        };
        let rerun = rerun_outcome(&options(None), &store, None, &project).expect("rerun");
        assert_eq!(rerun.remote, None);
        assert!(
            !rerun.sync_available,
            "a store whose recorded URL cannot be read must not claim sync is available"
        );
        // The unreadable recorded URL is shown as `none`, not the project's.
        match rerun_outcome(
            &options(Some("https://token@host/project.git")),
            &store,
            None,
            &project,
        ) {
            Err(Error::Usage(message)) => assert_eq!(
                message,
                "store exists with remote none; change the data repository's origin remote and config.yaml's remote to change it"
            ),
            other => panic!("expected a usage error, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_git_redacts_credentials_in_its_error_message() {
        let dir = temp_parent("run-git-redaction");
        run_git(&dir, &["init", "-q"], &[]).expect("git init");
        let err = run_git(
            &dir,
            &[
                "remote",
                "add",
                "origin",
                "--upload-pack=https://user:s3cret@host/r",
            ],
            &[],
        )
        .expect_err("an option-like remote URL must fail");
        let message = match err {
            Error::Unexpected(message) => message,
            other => panic!("expected an unexpected error, got {other:?}"),
        };
        assert!(message.contains("https://***@host/r"), "{message}");
        assert!(!message.contains("s3cret"), "{message}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct FixedProbe {
        answers: Vec<(PathBuf, GitInfo)>,
    }

    impl GitProbe for FixedProbe {
        fn probe(&self, dir: &Path) -> Option<GitInfo> {
            let dir = canonicalize(dir);
            self.answers
                .iter()
                .find(|(answer_dir, _)| crate::resolve::path_eq(answer_dir, &dir))
                .map(|(_, info)| info.clone())
        }
    }

    #[test]
    fn init_placement_ignores_a_plain_git_answer_inside_a_jj_secondary() {
        let root = temp_parent("jj-secondary-placement");
        let primary = root.join("primary");
        let workspace = root.join("ws");
        std::fs::create_dir_all(primary.join(".jj").join("repo")).expect("primary .jj/repo");
        std::fs::create_dir_all(workspace.join(".jj")).expect("ws .jj");
        std::fs::write(
            workspace.join(".jj").join("repo"),
            "../../primary/.jj/repo\n",
        )
        .expect("write pointer");
        let outer = root.join("outer");
        let outer_git = outer.join(".git");
        std::fs::create_dir_all(&outer_git).expect("outer git");
        let probe = FixedProbe {
            answers: vec![(
                canonicalize(&workspace),
                GitInfo {
                    git_dir: outer_git.clone(),
                    common_dir: outer_git.clone(),
                    is_bare: false,
                    toplevel: Some(canonicalize(&outer)),
                },
            )],
        };
        let options = InitOptions {
            cwd: workspace.clone(),
            dir_flag: None,
            env_dir: None,
            prefix: None,
            remote: None,
            local: false,
        };
        let target = init_placement(&options, &canonicalize(&workspace), &probe)
            .expect("placement for a jj secondary");
        assert_eq!(
            target,
            canonicalize(&primary).join(".rbd"),
            "a plain git answer inside a jj secondary must not choose <outer>/.rbd"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_placement_uses_the_primary_jj_workspace_root_without_git() {
        let root = temp_parent("jj-primary-placement");
        let primary = root.join("primary");
        let sub = primary.join("sub");
        std::fs::create_dir_all(primary.join(".jj").join("repo")).expect("primary .jj/repo");
        std::fs::create_dir_all(&sub).expect("sub");
        let probe = FixedProbe {
            answers: Vec::new(),
        };
        let options = InitOptions {
            cwd: sub.clone(),
            dir_flag: None,
            env_dir: None,
            prefix: None,
            remote: None,
            local: false,
        };
        let target =
            init_placement(&options, &canonicalize(&sub), &probe).expect("placement for a primary");
        assert_eq!(target, canonicalize(&primary).join(".rbd"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
