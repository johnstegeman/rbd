//! `rbd sync`: the state machine of `docs/design/sync.md` section 3.
//!
//! Commands run in `data/` (a git work tree of the project remote, branch
//! `rbd-data`). The exclusive `.rbd/lock` is held in phases so a slow network
//! never makes readers time out:
//!
//! - **A** (exclusive): re-assert the merge driver and config, settle
//!   case-only collisions in the index, rewrite CRLF notes to LF, open and
//!   close the store (checkpointing pending writes), commit any change in
//!   `data/` as `rbd: <actor> <timestamp>`. A merge in progress (`MERGE_HEAD`)
//!   jumps to C before the store is opened.
//! - **B** (no lock): list and fetch the remote branch; a missing remote
//!   branch pushes the local branch and finishes.
//! - **C** (exclusive): commit what changed while the lock was free, merge the
//!   remote tip with `--no-commit -X rename-threshold=100%` unless it is
//!   already an ancestor of HEAD, settle what the merge left (below), rewrite
//!   CRLF notes to LF, settle case-only collisions in the index, then open the
//!   store writable, run validation in one transaction, checkpoint explicitly,
//!   and complete the merge commit (or a plain commit when only fixes changed
//!   something). Records validation and the case settle append carry the
//!   commit's sha.
//! - **D** (no lock): push. A rejection repeats B to D once; a second
//!   rejection is `Conflict` (`remote moved twice; run sync again`).
//!
//! What the merge leaves is settled before the store opens, so relate never
//! reads a note it would refuse: modify/delete keeps the modified side and
//! records `delete_modify`; `ontology.yaml` is settled from its `# rbd-ontology:
//! <n>` header ([`settle_ontology`]); any other unmerged path is staged when
//! the note now parses without conflict markers and otherwise stops the sync
//! with `Error::Validation` naming the file (and the marker's line) while
//! git's state is left alone, so the next sync resumes here. A merge git
//! refuses for unrelated histories is `Error::Validation` too: v0.1 never
//! force-merges or force-pushes one.
//!
//! Fetch, ls-remote and push use [`git_remote_command`](crate::git); every
//! other git call uses [`git_command`](crate::git). Commits and merges run
//! with an isolated identity and hook path, so no user config can change what
//! lands on the branch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Output;

use crate::config::{Config, DEFAULT_BRANCH};
use crate::conflicts::{append_conflicts, read_conflicts_since, ConflictRecord, ConflictsMark};
use crate::driver::read_note;
use crate::error::{Error, Result};
use crate::git::{
    first_tracked_symlink, git_command, git_remote_command, git_stdout_allow_failure,
};
use crate::init::{register_merge_driver, DATA_ONTOLOGY, ONTOLOGY_FILE, ONTOLOGY_VERSION};
use crate::lock::{exclusive, shared, LockDeadline};
use crate::store::{map_relate_error, open_within, OpenMode, Store};
use crate::time::now_rfc3339_millis;
use crate::url::redact_urls;
use crate::validate::validate_store;

/// The inputs of one `rbd sync`.
#[derive(Debug, Clone)]
pub struct SyncOptions {
    /// The store directory (`.rbd`), which holds the lock and records.
    pub store: PathBuf,
    /// The store's data work tree (`<store>/data`), the git repository of the
    /// `rbd-data` branch.
    pub data: PathBuf,
    /// The git remote name (`origin`); `None` when the store is local-only.
    pub remote: Option<String>,
    /// The actor recorded in commit messages and the merge driver's records.
    pub actor: String,
}

impl SyncOptions {
    /// The options for a store: its `config.yaml` names the remote (`None`
    /// when the store is local-only), and `actor` is the acting user.
    pub fn from_store(store: &Path, data: &Path, actor: &str) -> Result<SyncOptions> {
        let config = Config::load(store)?;
        let remote = (!config.remote.is_empty()).then_some(config.remote);
        Ok(SyncOptions {
            store: store.to_path_buf(),
            data: data.to_path_buf(),
            remote,
            actor: actor.to_string(),
        })
    }
}

/// The summary of one `rbd sync` (`--json` carries the same counts).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SyncOutcome {
    pub added: u32,
    pub changed: u32,
    pub removed: u32,
    pub merged: u32,
    pub fixes: u32,
    pub pushed: bool,
}

/// The report of one `rbd sync --dry-run` (design section 9).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DryRunOutcome {
    /// True when the remote already has the `rbd-data` branch.
    pub remote_branch: bool,
    /// Commits on the local branch the remote lacks (every local commit when
    /// the remote branch is absent).
    pub ahead: u32,
    /// Commits on the remote branch the local branch lacks.
    pub behind: u32,
    /// Changed note paths in `data/`, staged or not.
    pub uncommitted: Vec<String>,
    /// Note paths changed since the merge base on both sides: the ones a
    /// merge would hand the driver.
    pub both_sides_changed: Vec<String>,
    /// What a real sync would do: `nothing`, `push`, `fast_forward` or
    /// `merge`.
    pub would: String,
}
/// The message of a local-only store's `rbd sync` (exit 2).
const NO_REMOTE_MESSAGE: &str = "sync is unavailable (no remote configured)";
/// The label directories whose `.md` files are relate notes.
const NOTE_LABELS: [&str; 5] = ["Issue", "Gate", "Comment", "Memory", "Wisp"];

/// What phase B found on the remote.
enum PhaseB {
    /// The remote branch was fetched into the remote-tracking ref.
    Fetched,
    /// The remote had no branch, so the local branch was pushed with `-u`.
    Pushed,
    /// A push of the missing branch was rejected (the remote appeared
    /// meanwhile); the caller retries once.
    Rejected,
}

/// The result of the push in phase D.
enum PushOutcome {
    /// The push succeeded; `pushed` is true when the remote branch moved.
    Pushed(bool),
    /// The push was rejected because the remote moved; the caller retries
    /// B to D once.
    Rejected,
}

/// The record kinds the summary counts as merged (what the merge driver and
/// the modify/delete resolution decided) and as fixes (what validation
/// repaired), design sections 3 and 4.
const MERGED_KINDS: &[&str] = &[
    "field",
    "claim",
    "claim_over_release",
    "id_collision",
    "delete_modify",
];
const FIXED_KINDS: &[&str] = &[
    "stub_removed",
    "wisp_edge_removed",
    "cycle_fixed",
    "two_parents_fixed",
    "claim_normalised",
];

/// What the locked phases of one sync appended to `conflicts.jsonl`: the
/// counts the summary reports. Each phase takes a [`ConflictsMark`] under the
/// exclusive lock and reads only the records appended after it, so the
/// counts come from the locked window and the file is never re-read whole.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PhaseCounts {
    merged: u32,
    fixes: u32,
}

impl PhaseCounts {
    fn add(&mut self, other: PhaseCounts) {
        self.merged += other.merged;
        self.fixes += other.fixes;
    }
}

/// The records a phase appended since `mark`, counted by kind.
fn count_appended(store: &Path, mark: &ConflictsMark) -> Result<PhaseCounts> {
    let records = read_conflicts_since(store, mark)?;
    Ok(PhaseCounts {
        merged: count_kinds(&records, MERGED_KINDS),
        fixes: count_kinds(&records, FIXED_KINDS),
    })
}

/// Sync the store with its remote: phases A to D of design section 3.
///
/// One [`LockDeadline`] bounds every lock acquisition of the command. The
/// exclusive lock is released across the network operations (fetch, push).
/// A rejection repeats phases B to D once; a second rejection is
/// [`Error::Conflict`].
pub fn sync_store(options: &SyncOptions) -> Result<SyncOutcome> {
    let remote = configured_remote(options)?;
    let deadline = LockDeadline::start()?;

    let before = head_sha(&options.data)?;

    let (mut resume_merge, mut counts) = phase_a(options, &deadline)?;
    let mut rejections = 0u32;
    let pushed = loop {
        if !resume_merge {
            match phase_b(options, remote)? {
                PhaseB::Pushed => break true,
                PhaseB::Rejected => {
                    rejections += 1;
                    if rejections >= 2 {
                        return Err(remote_moved_twice());
                    }
                    continue;
                }
                PhaseB::Fetched => {}
            }
        }
        resume_merge = false;
        counts.add(phase_c(options, remote, &deadline)?);
        match push_branch(&options.data, remote)? {
            PushOutcome::Pushed(moved) => break moved,
            PushOutcome::Rejected => {
                rejections += 1;
                if rejections >= 2 {
                    return Err(remote_moved_twice());
                }
            }
        }
    };

    let after = head_sha(&options.data)?;
    let (added, changed, removed) = diff_counts(&options.data, &before, &after)?;
    Ok(SyncOutcome {
        added,
        changed,
        removed,
        merged: counts.merged,
        fixes: counts.fixes,
        pushed,
    })
}

/// The `would` value of a dry run for the branch's committed state.
fn dry_run_would(ahead: u32, behind: u32) -> &'static str {
    match (ahead, behind) {
        (0, 0) => "nothing",
        (_, 0) => "push",
        (0, _) => "fast_forward",
        _ => "merge",
    }
}

/// Report what a sync would do without writing anything in `data/` (design
/// section 9): list and fetch the remote branch with **no lock** (as phase B:
/// a slow network must not make writers time out; the fetch updates only the
/// remote-tracking ref), then take the shared lock only for the local
/// comparison and release it before printing. Nothing is committed, merged or
/// appended to `conflicts.jsonl`. A local-only store is the same
/// [`Error::Usage`] as [`sync_store`]; an unreachable remote is
/// [`Error::RemoteUnavailable`] (exit 7).
pub fn sync_dry_run(options: &SyncOptions) -> Result<DryRunOutcome> {
    let remote = configured_remote(options)?;
    let deadline = LockDeadline::start()?;
    let data = &options.data;

    let branch = format!("refs/heads/{DEFAULT_BRANCH}");
    let listing = run_remote(
        data,
        &to_args(&["ls-remote", "--heads", remote, branch.as_str()]),
    )?;
    if !listing.success {
        return Err(remote_unavailable(remote, &listing.detail()));
    }
    let remote_branch = !listing.stdout.trim().is_empty();

    if !remote_branch {
        // There is no remote tip to compare with: every local commit would be
        // pushed and the branch created. The local comparison runs under the
        // shared lock, which is released before the report is built.
        let (ahead, uncommitted) = {
            let _guard = shared(data, &deadline)?;
            (commit_count(data, "HEAD")?, uncommitted_note_paths(data)?)
        };
        return Ok(DryRunOutcome {
            remote_branch: false,
            ahead,
            behind: 0,
            uncommitted,
            both_sides_changed: Vec::new(),
            would: "push".to_string(),
        });
    }

    let refspec = format!("+refs/heads/{DEFAULT_BRANCH}:refs/remotes/{remote}/{DEFAULT_BRANCH}");
    let fetch = run_remote(data, &to_args(&["fetch", remote, refspec.as_str()]))?;
    if !fetch.success {
        return Err(remote_unavailable(remote, &fetch.detail()));
    }
    let remote_ref = format!("refs/remotes/{remote}/{DEFAULT_BRANCH}");
    // The shared lock covers only the local comparison (design section 9).
    let (ahead, behind, uncommitted, both_sides_changed) = {
        let _guard = shared(data, &deadline)?;
        let (ahead, behind) = ahead_behind(data, &remote_ref)?;
        let uncommitted = uncommitted_note_paths(data)?;
        let both_sides_changed = both_sides_changed(data, &remote_ref)?;
        (ahead, behind, uncommitted, both_sides_changed)
    };
    Ok(DryRunOutcome {
        remote_branch: true,
        ahead,
        behind,
        uncommitted,
        both_sides_changed,
        would: dry_run_would(ahead, behind).to_string(),
    })
}

/// The number of commits reachable from `rev` (`git rev-list --count`).
fn commit_count(data: &Path, rev: &str) -> Result<u32> {
    let out = must_run_local(data, &to_args(&["rev-list", "--count", rev]))?;
    out.trim().parse::<u32>().map_err(|_| {
        Error::Unexpected(format!(
            "git rev-list --count {rev} did not print a count in {}: {out:?}",
            data.display()
        ))
    })
}

/// How many commits `HEAD` and `remote_ref` each have the other lacks:
/// `(ahead, behind)` from `git rev-list --left-right --count`.
fn ahead_behind(data: &Path, remote_ref: &str) -> Result<(u32, u32)> {
    let range = format!("HEAD...{remote_ref}");
    let out = must_run_local(
        data,
        &to_args(&["rev-list", "--left-right", "--count", &range]),
    )?;
    let mut counts = out.split_whitespace();
    let ahead = counts.next().and_then(|n| n.parse::<u32>().ok());
    let behind = counts.next().and_then(|n| n.parse::<u32>().ok());
    match (ahead, behind) {
        (Some(ahead), Some(behind)) => Ok((ahead, behind)),
        _ => Err(Error::Unexpected(format!(
            "git rev-list --left-right --count {range} failed in {}: {out:?}",
            data.display()
        ))),
    }
}

/// The note paths changed on both sides since the merge base: the ones a
/// merge would hand the driver. Empty when there is no merge base (unrelated
/// histories) or nothing changed on one side.
fn both_sides_changed(data: &Path, remote_ref: &str) -> Result<Vec<String>> {
    let base = run_local(data, &to_args(&["merge-base", "HEAD", remote_ref]))?;
    if !base.success {
        // `git merge-base` exits 1 with no output when the two commits share
        // no ancestor (unrelated histories); any other failure is unexpected.
        if base.code == Some(1) && base.stdout.trim().is_empty() {
            return Ok(Vec::new());
        }
        return Err(Error::Unexpected(format!(
            "git merge-base HEAD {remote_ref} failed in {}: {}",
            data.display(),
            redact_urls(&base.detail())
        )));
    }
    let base = base.stdout.trim().to_string();
    if base.is_empty() {
        return Ok(Vec::new());
    }
    let ours = changed_note_paths(data, &base, "HEAD")?;
    let theirs = changed_note_paths(data, &base, remote_ref)?;
    Ok(ours.intersection(&theirs).cloned().collect())
}

/// The note paths in `git diff --name-only <from> <to>`.
fn changed_note_paths(data: &Path, from: &str, to: &str) -> Result<BTreeSet<String>> {
    let out = must_run_local(data, &to_args(&["diff", "--name-only", from, to]))?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|path| is_note_path(path))
        .map(str::to_string)
        .collect())
}

/// The changed note paths in `data/`, staged or not, from
/// `git status --porcelain -z --untracked-files=all`. A non-note file (the
/// ontology, git's own metadata) is not a note and is left out.
fn uncommitted_note_paths(data: &Path) -> Result<Vec<String>> {
    let result = run_local(
        data,
        &to_args(&["status", "--porcelain", "-z", "--untracked-files=all"]),
    )?;
    if !result.success {
        return Err(Error::Unexpected(format!(
            "git status failed in {}: {}",
            data.display(),
            redact_urls(&result.detail())
        )));
    }
    let mut paths = BTreeSet::new();
    // Porcelain v1 -z entries are `XY <path>` separated by NUL; a rename or
    // copy carries the source path as the next NUL chunk.
    let mut entries = result.stdout.split('\0').filter(|entry| !entry.is_empty());
    while let Some(entry) = entries.next() {
        let bytes = entry.as_bytes();
        if bytes.len() <= 3 || bytes[2] != b' ' {
            continue;
        }
        let status = &entry[..2];
        let path = &entry[3..];
        if status.contains('R') || status.contains('C') {
            entries.next();
        }
        if is_note_path(path) {
            paths.insert(path.to_string());
        }
    }
    Ok(paths.into_iter().collect())
}

/// The configured remote name, or the usage error of a local-only store.
fn configured_remote(options: &SyncOptions) -> Result<&str> {
    match options.remote.as_deref() {
        Some(remote) if !remote.trim().is_empty() => Ok(remote),
        _ => Err(Error::Usage(NO_REMOTE_MESSAGE.to_string())),
    }
}

fn remote_moved_twice() -> Error {
    Error::Conflict("remote moved twice; run sync again".to_string())
}

/// Phase A: re-assert the merge driver and config, settle case-only collisions
/// in the index, rewrite CRLF notes to LF before relate opens them, open and
/// close the store (checkpointing pending writes), and commit any change in
/// `data/`. Returns true when a merge is already in
/// progress (`MERGE_HEAD` exists): the caller then jumps to C without opening
/// the store, which an unmerged note with conflict markers would refuse.
///
/// Case-collision records are appended after the commit, carrying its sha (or
/// an empty `sync` when nothing was committed).
fn phase_a(options: &SyncOptions, deadline: &LockDeadline) -> Result<(bool, PhaseCounts)> {
    let data = &options.data;
    let actor = &options.actor;
    let _guard = exclusive(data, deadline)?;
    let mark = ConflictsMark::take(&options.store)?;
    register_merge_driver(data)?;
    if merge_in_progress(data) {
        return Ok((true, PhaseCounts::default()));
    }
    refuse_tracked_symlinks(data)?;
    let at = now_rfc3339_millis();
    // The tracked paths are read once for the collision check and the settle.
    let tracked = tracked_paths(data)?;
    // 4.1: the collision is settled in the index before the store opens. Only
    // that settle mutates the index, and its `bad_id` records carry the commit
    // that follows, so a refusal that would stop the run after the settle (a
    // note with conflict markers, which the store would refuse) is reported
    // first: the index and the records then still agree on the next sync. The
    // guard walks every note (it runs only when the index holds a case-only
    // pair): a marker note can already be committed, so a diff is not enough.
    if !case_groups(&tracked).is_empty() {
        check_no_conflict_markers(data)?;
    }
    let mut records = settle_case_collisions(data, &tracked, actor, &at)?;
    // The CRLF rewrite looks only at the notes changed since HEAD.
    let candidates = changed_note_candidates(data)?;
    normalise_note_line_endings(data, &candidates)?;
    if let Err(err) = open_store_for_sync(data, OpenMode::Writable, deadline).and_then(Store::close)
    {
        // The settle already changed the index: its records are kept with an
        // empty `sync` (no commit is made; design section 3.1).
        append_sync_records(&options.store, &mut records, "")?;
        return Err(err);
    }
    stage_all(data)?;
    let committed = if has_staged_changes(data)? {
        let message = format!("rbd: {actor} {}", now_rfc3339_millis());
        commit(data, actor, &message)?;
        Some(head_sha(data)?)
    } else {
        None
    };
    append_sync_records(
        &options.store,
        &mut records,
        committed.as_deref().unwrap_or(""),
    )?;
    let counts = count_appended(&options.store, &mark)?;
    Ok((false, counts))
}

/// Phase B (no lock): list the remote branch, fetch it, or push the local
/// branch when the remote has none yet.
fn phase_b(options: &SyncOptions, remote: &str) -> Result<PhaseB> {
    let data = &options.data;
    let branch = format!("refs/heads/{DEFAULT_BRANCH}");
    let listing = run_remote(
        data,
        &to_args(&["ls-remote", "--heads", remote, branch.as_str()]),
    )?;
    if !listing.success {
        return Err(remote_unavailable(remote, &listing.detail()));
    }
    if listing.stdout.trim().is_empty() {
        let push = run_remote(data, &to_args(&["push", "-u", remote, DEFAULT_BRANCH]))?;
        if push.success {
            return Ok(PhaseB::Pushed);
        }
        if is_rejection(&push) {
            return Ok(PhaseB::Rejected);
        }
        return Err(remote_unavailable(remote, &push.detail()));
    }
    let refspec = format!("+refs/heads/{DEFAULT_BRANCH}:refs/remotes/{remote}/{DEFAULT_BRANCH}");
    let fetch = run_remote(data, &to_args(&["fetch", remote, refspec.as_str()]))?;
    if !fetch.success {
        return Err(remote_unavailable(remote, &fetch.detail()));
    }
    Ok(PhaseB::Fetched)
}

/// Phase C (exclusive): commit what changed while the lock was free, merge the
/// remote tip with `--no-commit` unless it is already an ancestor of HEAD,
/// settle what the merge left ([`resolve_merge_result`]), refuse conflict
/// markers and rewrite CRLF notes to LF, settle case-only collisions in the
/// index, then validate in one transaction before the explicit checkpoint and
/// complete the commit.
///
/// Validation and case-settle records are appended after the commit with its
/// sha (or an empty `sync` when nothing was committed).
fn phase_c(options: &SyncOptions, remote: &str, deadline: &LockDeadline) -> Result<PhaseCounts> {
    let data = &options.data;
    let actor = &options.actor;
    let _guard = exclusive(data, deadline)?;
    let mark = ConflictsMark::take(&options.store)?;
    // The store's prefix is what an `Issue` or `Wisp` id must start with. It
    // is read before any merge or settle work, so a missing or unreadable
    // config.yaml fails before the index is touched.
    let prefix = Config::load(&options.store)?.prefix;
    let remote_ref = format!("refs/remotes/{remote}/{DEFAULT_BRANCH}");

    if !merge_in_progress(data) {
        // A command may have written while the lock was free (the fetch and
        // the push run without it): commit that before merging, so git always
        // merges from a clean work tree.
        stage_all(data)?;
        if has_staged_changes(data)? {
            let message = format!("rbd: {actor} {}", now_rfc3339_millis());
            commit(data, actor, &message)?;
        }
        if is_ancestor(data, &remote_ref, "HEAD")? {
            return Ok(PhaseCounts::default());
        }
        let merge_args = isolated_args(
            data,
            actor,
            &[
                "merge",
                "--no-commit",
                "-X",
                "rename-threshold=100%",
                remote_ref.as_str(),
            ],
        );
        let output = git_command(data, &merge_args)
            // The driver records the actor on the records it appends.
            .env("RBD_ACTOR", actor)
            .output()
            .map_err(|err| {
                Error::Unexpected(format!("cannot run git in {}: {err}", data.display()))
            })?;
        let merged = GitResult::from_output(output);
        if !merged.success {
            if unrelated_histories(&merged) {
                return Err(unrelated_histories_error(data, &merged));
            }
            if unmerged_entries(data)?.is_empty() {
                return Err(Error::Unexpected(format!(
                    "git merge failed in {}: {}",
                    data.display(),
                    redact_urls(&merged.detail())
                )));
            }
        }
    }

    // A data branch carries regular files only: a symbolic link (a remote
    // tree can plant one) is refused before anything reads or writes the work
    // tree, so rbd never follows a link out of the vault.
    refuse_tracked_symlinks(data)?;

    // Settle what the merge left before the store opens, so relate never reads
    // a note it would refuse (design sections 3 and 3.2 to 3.3).
    let at = now_rfc3339_millis();
    let mut records = resolve_merge_result(data, &remote_ref, actor, &at)?;
    // The candidate paths are computed once: the marker scan and the CRLF
    // rewrite look at the notes this merge or pull changed, not at every note.
    let candidates = changed_note_candidates(data)?;
    scan_for_conflict_markers(data, &candidates)?;
    normalise_note_line_endings(data, &candidates)?;

    // 4.1: settle case-only collisions in the index after the merge and before
    // the store opens, so relate never loads two notes as one node.
    records.extend(settle_case_collisions(
        data,
        &tracked_paths(data)?,
        actor,
        &at,
    )?);

    // Validation runs in one transaction before the explicit checkpoint.
    let validation_at = now_rfc3339_millis();
    let validation = match validate_and_checkpoint(data, &prefix, actor, &validation_at, deadline) {
        Ok(validation) => validation,
        Err(err) => {
            // The settle already changed the index: its records are kept with
            // an empty `sync` (no commit is made; design section 3.1).
            append_sync_records(&options.store, &mut records, "")?;
            return Err(err);
        }
    };
    records.extend(validation);

    stage_all(data)?;
    let committed = if merge_in_progress(data) {
        let message = format!("rbd: merge {actor} {}", now_rfc3339_millis());
        commit(data, actor, &message)?;
        Some(head_sha(data)?)
    } else if has_staged_changes(data)? {
        let message = format!("rbd: {actor} {}", now_rfc3339_millis());
        commit(data, actor, &message)?;
        Some(head_sha(data)?)
    } else {
        None
    };
    append_sync_records(
        &options.store,
        &mut records,
        committed.as_deref().unwrap_or(""),
    )?;
    count_appended(&options.store, &mark)
}

/// Settle `ontology.yaml` (design 3.2): the header `# rbd-ontology: <n>` of
/// HEAD's and the remote tip's file is compared with this binary's
/// [`ONTOLOGY_VERSION`]. A newer version on either side is
/// `Error::Validation` ("upgrade rbd"); an older one, or a missing file, is
/// replaced by this binary's [`DATA_ONTOLOGY`] and staged; equal versions
/// change nothing.
pub fn settle_ontology(data: &Path, remote_ref: &str) -> Result<()> {
    let (ours, theirs) = ontology_versions(data, remote_ref)?;
    check_ontology_versions(ours, theirs)?;
    if ours < ONTOLOGY_VERSION || theirs < ONTOLOGY_VERSION {
        write_ontology(data)?;
    }
    Ok(())
}

/// The ontology version of HEAD's and of the remote tip's `ontology.yaml`.
fn ontology_versions(data: &Path, remote_ref: &str) -> Result<(u32, u32)> {
    Ok((
        ontology_version(data, "HEAD")?,
        ontology_version(data, remote_ref)?,
    ))
}

/// One revision's `ontology.yaml` version: `0` when the file is missing or its
/// first line is not the header.
fn ontology_version(data: &Path, rev: &str) -> Result<u32> {
    let spec = format!("{rev}:{ONTOLOGY_FILE}");
    let result = run_local(data, &to_args(&["show", spec.as_str()]))?;
    if !result.success {
        return Ok(0);
    }
    Ok(parse_ontology_version(&result.stdout).unwrap_or(0))
}

/// The `<n>` of the first line `# rbd-ontology: <n>`, `None` when the first
/// line is not that header.
fn parse_ontology_version(text: &str) -> Option<u32> {
    text.lines()
        .next()?
        .strip_prefix("# rbd-ontology:")?
        .trim()
        .parse::<u32>()
        .ok()
}

/// A newer `ontology.yaml` than this binary writes stops the sync with exit 6
/// and the "upgrade rbd" message (design 3.2).
fn check_ontology_versions(ours: u32, theirs: u32) -> Result<()> {
    let newest = ours.max(theirs);
    if newest > ONTOLOGY_VERSION {
        return Err(Error::Validation(format!(
            "{ONTOLOGY_FILE} is version {newest}; upgrade rbd"
        )));
    }
    Ok(())
}

/// Write this binary's ontology file and stage it: rbd owns `ontology.yaml`.
fn write_ontology(data: &Path) -> Result<()> {
    write_file(data, ONTOLOGY_FILE, DATA_ONTOLOGY)?;
    git_add(data, ONTOLOGY_FILE)
}

/// Settle what the merge left (design section 3). Modify/delete keeps the
/// modified side (`git add`, record `delete_modify`); `ontology.yaml` is
/// settled from its version header; any other unmerged path is staged only
/// when the note now parses without conflict markers. A path that still does
/// not stops the sync with `Error::Validation` naming it — and, for conflict
/// markers, the marker's line — before anything is written or staged, so
/// git's state is left alone and the next sync resumes here.
fn resolve_merge_result(
    data: &Path,
    remote_ref: &str,
    actor: &str,
    at: &str,
) -> Result<Vec<ConflictRecord>> {
    let entries = unmerged_entries(data)?;
    let (ours, theirs) = ontology_versions(data, remote_ref)?;
    check_ontology_versions(ours, theirs)?;

    // Every refusal is decided before anything is written or staged.
    let mut resolutions = Vec::with_capacity(entries.len());
    for entry in &entries {
        if entry.path == ONTOLOGY_FILE {
            resolutions.push(Resolution::Ontology);
        } else if entry.is_modify_delete() {
            resolutions.push(Resolution::KeepModified {
                path: entry.path.clone(),
                keep_ours: entry.ours,
            });
        } else {
            check_unmerged_note(data, &entry.path)?;
            resolutions.push(Resolution::Stage(entry.path.clone()));
        }
    }

    let mut records = Vec::new();
    let mut ontology_staged = false;
    for resolution in resolutions {
        match resolution {
            Resolution::Ontology => {
                // rbd owns the file: whatever git left for it is the binary's.
                write_ontology(data)?;
                ontology_staged = true;
            }
            Resolution::Stage(path) => git_add(data, &path)?,
            Resolution::KeepModified { path, keep_ours } => {
                let stage = if keep_ours { "2" } else { "3" };
                let kept = modify_delete_text(data, &path, stage)?;
                write_file(data, &path, &kept)?;
                git_add(data, &path)?;
                records.push(delete_modify_record(actor, at, &path, &kept, keep_ours));
            }
        }
    }

    // The ontology is settled even when git merged the file cleanly: an older
    // header on either side is replaced by this binary's file. The version
    // pair was read and checked above, so it is not fetched again.
    if !ontology_staged && (ours < ONTOLOGY_VERSION || theirs < ONTOLOGY_VERSION) {
        write_ontology(data)?;
    }
    Ok(records)
}

/// How one unmerged path is resolved.
enum Resolution {
    /// `ontology.yaml`: the binary's file is written and staged.
    Ontology,
    /// Modify/delete: `keep_ours` is the modified side, whose bytes are kept.
    KeepModified { path: String, keep_ours: bool },
    /// A note that parses now: staged as it stands in the work tree.
    Stage(String),
}

/// The text a modify/delete resolution keeps: the work-tree file when it is
/// there and parses without conflict markers (a hand edit that was never
/// staged must not be discarded — git leaves the modified side in the tree),
/// otherwise the modified side's index stage.
fn modify_delete_text(data: &Path, path: &str, stage: &str) -> Result<String> {
    let file = data.join(path);
    if let Ok(bytes) = std::fs::read(&file) {
        if conflict_marker_line(&bytes).is_none() && read_note(&file, Path::new(path)).is_ok() {
            if let Ok(text) = String::from_utf8(bytes) {
                return Ok(text);
            }
        }
    }
    index_stage_text(data, stage, path)
}

/// An unmerged note must parse and carry no conflict markers before the merge
/// can continue: the person's fix (or the driver's untouched `%A`) is staged by
/// the caller, anything else stops the sync naming the file.
fn check_unmerged_note(data: &Path, path: &str) -> Result<()> {
    let file = data.join(path);
    let bytes = std::fs::read(&file).map_err(|err| {
        Error::Validation(format!(
            "cannot read the unmerged note {path}: {err}; resolve the conflict by hand and run `rbd sync` again"
        ))
    })?;
    if let Some(line) = conflict_marker_line(&bytes) {
        return Err(conflict_markers_error(path, line));
    }
    read_note(&file, Path::new(path))
        .map(|_| ())
        .map_err(|err| match err {
            Error::Validation(message) => Error::Validation(format!(
                "{message}; resolve the conflict by hand and run `rbd sync` again"
            )),
            other => other,
        })
}

/// The record of a modify/delete the sync resolved by keeping the modified
/// side: `kept` is the surviving note's text, `lost` is null (a deletion has
/// nothing to keep) and `detail` names the path and which side kept the file.
fn delete_modify_record(
    actor: &str,
    at: &str,
    path: &str,
    kept: &str,
    keep_ours: bool,
) -> ConflictRecord {
    let (kept_side, deleted_side) = if keep_ours {
        ("ours", "theirs")
    } else {
        ("theirs", "ours")
    };
    ConflictRecord {
        at: at.to_string(),
        sync: String::new(),
        actor: actor.to_string(),
        kind: "delete_modify".to_string(),
        id: note_id(path),
        field: None,
        kept: serde_json::json!(kept),
        lost: serde_json::Value::Null,
        detail: serde_json::json!({
            "path": path,
            "kept_side": kept_side,
            "deleted_side": deleted_side,
        }),
    }
}

/// One unmerged path of the current index and which stages git still holds for
/// it: stage 1 is the base, 2 ours (HEAD) and 3 theirs (the merged commit).
struct UnmergedEntry {
    path: String,
    base: bool,
    ours: bool,
    theirs: bool,
}

impl UnmergedEntry {
    /// A modify/delete conflict: git holds the base and the side that modified
    /// the file, and the other side deleted it (`UD` and `DU` in `git status`).
    fn is_modify_delete(&self) -> bool {
        self.base && self.ours != self.theirs
    }
}

/// Every unmerged path of the current index, in path order.
fn unmerged_entries(data: &Path) -> Result<Vec<UnmergedEntry>> {
    let output = git_command(data, &["ls-files", "--unmerged", "-z"])
        .output()
        .map_err(|err| Error::Unexpected(format!("cannot run git in {}: {err}", data.display())))?;
    if !output.status.success() {
        return Err(Error::Unexpected(format!(
            "git ls-files --unmerged failed in {}: {}",
            data.display(),
            redact_urls(String::from_utf8_lossy(&output.stderr).trim())
        )));
    }
    let mut stages: BTreeMap<String, [bool; 3]> = BTreeMap::new();
    for chunk in output.stdout.split(|byte| *byte == 0) {
        if chunk.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(chunk);
        let Some((meta, path)) = line.split_once('\t') else {
            continue;
        };
        let stage = meta
            .split_whitespace()
            .nth(2)
            .and_then(|stage| stage.parse::<usize>().ok())
            .unwrap_or(0);
        let entry = stages.entry(path.to_string()).or_insert([false; 3]);
        if (1..=3).contains(&stage) {
            entry[stage - 1] = true;
        }
    }
    Ok(stages
        .into_iter()
        .map(|(path, stages)| UnmergedEntry {
            path,
            base: stages[0],
            ours: stages[1],
            theirs: stages[2],
        })
        .collect())
}

/// Refuse a merge git could not make for unrelated histories (design 3.1): v0.1
/// has no migration, and rbd never force-merges or force-pushes one.
fn unrelated_histories(result: &GitResult) -> bool {
    let text = format!("{}\n{}", result.stderr, result.stdout).to_ascii_lowercase();
    text.contains("unrelated histories")
}

/// The refusal for a remote branch rooted elsewhere (design 3.1).
fn unrelated_histories_error(data: &Path, result: &GitResult) -> Error {
    Error::Validation(format!(
        "cannot merge the remote branch into {}: it has an unrelated history (a different root \
         commit) and git refused to merge it: {}",
        data.display(),
        redact_urls(&result.detail())
    ))
}

/// Open the store for a sync, retrying relate's `Locked` inside the command's
/// one wait deadline (the same retry as [`crate::store::with_store_write`]).
/// Relate refuses a note it cannot read and its message is not a validation
/// failure (design 3.3): when the open fails and a note holds git conflict
/// markers, the documented exit 6 refusal naming the file and the marker's
/// line is returned instead. The full walk is used here because there is no
/// cheap candidate list on this error path. Every other open failure is
/// relate's own.
fn open_store_for_sync(data: &Path, mode: OpenMode, deadline: &LockDeadline) -> Result<Store> {
    match open_within(data, mode, deadline) {
        Ok(store) => Ok(store),
        Err(err) => {
            check_no_conflict_markers(data)?;
            Err(err)
        }
    }
}

/// Refuse any note that still carries git conflict markers before relate opens
/// the store (design 3.3): the open would refuse the note, and the refusal
/// names the file and the marker's line. The full walk of every note; the
/// phases use [`scan_for_conflict_markers`] over their candidate paths.
fn check_no_conflict_markers(data: &Path) -> Result<()> {
    let paths = note_paths(data);
    scan_for_conflict_markers(data, &paths)
}

/// The same refusal over an explicit list of note paths.
fn scan_for_conflict_markers(data: &Path, paths: &[String]) -> Result<()> {
    for path in paths {
        let bytes = match std::fs::read(data.join(path)) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(Error::Unexpected(format!(
                    "cannot read note {path} in {}: {err}",
                    data.display()
                )))
            }
        };
        if let Some(line) = conflict_marker_line(&bytes) {
            return Err(conflict_markers_error(path, line));
        }
    }
    Ok(())
}

/// The refusal for a note that still carries git conflict markers: it names the
/// file and the marker's line, so a person can find it.
fn conflict_markers_error(path: &str, line: usize) -> Error {
    Error::Validation(format!(
        "note {path} line {line} has git conflict markers; resolve the conflict by hand and run `rbd sync` again"
    ))
}

/// The 1-based line number of the first git conflict marker in `bytes`. CRLF
/// markers are markers too.
fn conflict_marker_line(bytes: &[u8]) -> Option<usize> {
    bytes
        .split(|byte| *byte == b'\n')
        .position(|line| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            line.starts_with(b"<<<<<<<") || line.starts_with(b">>>>>>>")
        })
        .map(|index| index + 1)
}

/// The note paths a locked phase may have changed: everything `git diff
/// --name-only -z HEAD` names (the merge or pull result, staged or not,
/// including unmerged paths) plus every unmerged path, filtered to notes and
/// sorted. One git call per phase replaces a walk of every note in the vault.
fn changed_note_candidates(data: &Path) -> Result<Vec<String>> {
    let out = run_local(data, &to_args(&["diff", "--name-only", "-z", "HEAD"]))?;
    if !out.success {
        return Err(Error::Unexpected(format!(
            "git diff --name-only failed in {}: {}",
            data.display(),
            redact_urls(&out.detail())
        )));
    }
    let mut paths: BTreeSet<String> = out
        .stdout
        .split('\0')
        .filter(|path| is_note_path(path))
        .map(str::to_string)
        .collect();
    for entry in unmerged_entries(data)? {
        if is_note_path(&entry.path) {
            paths.insert(entry.path);
        }
    }
    Ok(paths.into_iter().collect())
}

/// Rewrite the listed notes that hold CRLF line endings to LF before relate
/// opens them (design 3.3; relate leaves `\r\n` inside a note body).
fn normalise_note_line_endings(data: &Path, paths: &[String]) -> Result<()> {
    for path in paths {
        let file = data.join(path);
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(Error::Unexpected(format!(
                    "cannot read note {path} in {}: {err}",
                    data.display()
                )))
            }
        };
        if !bytes.windows(2).any(|pair| pair == b"\r\n") {
            continue;
        }
        let normalised = to_lf(&bytes);
        write_worktree_file(data, path, &normalised)?;
    }
    Ok(())
}

/// `bytes` with every `\r\n` reduced to `\n`.
fn to_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            index += 1;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    out
}

/// Every note file in the data work tree, as vault-relative paths in a stable
/// order: the `*.md` files directly inside the [`NOTE_LABELS`] directories.
fn note_paths(data: &Path) -> Vec<String> {
    let mut paths = Vec::new();
    for label in NOTE_LABELS {
        let dir = data.join(label);
        // A label directory that is a symlink (or not a directory) is not
        // followed: `read_dir` would read through the link.
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            _ => continue,
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.ends_with(".md") || name.len() <= 3 {
                continue;
            }
            // `symlink_metadata` (not `is_file`, which follows links) keeps a
            // symlink out of marker scanning and CRLF normalisation.
            let is_regular = std::fs::symlink_metadata(entry.path())
                .map(|meta| meta.is_file() && !meta.file_type().is_symlink())
                .unwrap_or(false);
            if !is_regular {
                continue;
            }
            paths.push(format!("{label}/{name}"));
        }
    }
    paths.sort();
    paths
}

/// True for a relate note path: `<Label>/<name>.md` in one of [`NOTE_LABELS`].
fn is_note_path(path: &str) -> bool {
    let mut parts = path.split('/');
    let (Some(label), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    NOTE_LABELS.contains(&label) && name.ends_with(".md") && name.len() > 3
}

/// The id a note path names: its file stem for a note (`Issue/rbd-abc.md` is
/// `rbd-abc`), the path itself for anything else.
fn note_id(path: &str) -> String {
    if is_note_path(path) {
        if let Some(stem) = Path::new(path).file_stem().and_then(|stem| stem.to_str()) {
            return stem.to_string();
        }
    }
    path.to_string()
}

/// The bytes of one unmerged path's stage in the index (`git show
/// :<stage>:<path>`), without trimming.
fn index_stage_text(data: &Path, stage: &str, path: &str) -> Result<String> {
    let spec = format!(":{stage}:{path}");
    let result = run_local(data, &to_args(&["show", spec.as_str()]))?;
    if !result.success {
        return Err(Error::Unexpected(format!(
            "git show {spec} failed in {}: {}",
            data.display(),
            redact_urls(&result.detail())
        )));
    }
    Ok(result.stdout)
}

/// `git add -- <path>`: stage one path.
fn git_add(data: &Path, path: &str) -> Result<()> {
    must_run_local(data, &to_args(&["add", "--", path]))?;
    Ok(())
}

/// Phase D (no lock): push the branch. A rejection is returned to the caller,
/// which repeats B to D once; any other failure is a transport failure.
fn push_branch(data: &Path, remote: &str) -> Result<PushOutcome> {
    let tracking = format!("refs/remotes/{remote}/{DEFAULT_BRANCH}");
    let before =
        git_stdout_allow_failure(data, &["rev-parse", "-q", "--verify", tracking.as_str()]);
    let head = head_sha(data)?;
    let result = run_remote(data, &to_args(&["push", "-u", remote, DEFAULT_BRANCH]))?;
    if result.success {
        // A push that finds the remote already at HEAD moves nothing.
        let moved = match before {
            Some(tip) => tip != head,
            None => true,
        };
        return Ok(PushOutcome::Pushed(moved));
    }
    if is_rejection(&result) {
        return Ok(PushOutcome::Rejected);
    }
    Err(remote_unavailable(remote, &result.detail()))
}

/// True when git's output says the push was rejected because the remote
/// moved (the two spellings git uses).
fn is_rejection(result: &GitResult) -> bool {
    let text = format!("{}\n{}", result.stderr, result.stdout).to_ascii_lowercase();
    text.contains("rejected") || text.contains("non-fast-forward")
}

/// Open the store writable, run validation in one transaction, checkpoint
/// explicitly so every note is written in relate's canonical form, and close.
/// The validation records come back with `at`/`actor` set and `sync` empty.
fn validate_and_checkpoint(
    data: &Path,
    prefix: &str,
    actor: &str,
    at: &str,
    deadline: &LockDeadline,
) -> Result<Vec<ConflictRecord>> {
    let mut store = open_store_for_sync(data, OpenMode::Writable, deadline)?;
    let records = {
        let mut conn = store.connect()?;
        conn.begin().map_err(map_relate_error)?;
        match validate_store(&mut conn, data, prefix, actor, at, &BTreeSet::new()) {
            Ok(records) => {
                if let Err(err) = conn.commit() {
                    let _ = conn.rollback();
                    return Err(map_relate_error(err));
                }
                records
            }
            Err(err) => {
                let _ = conn.rollback();
                return Err(err);
            }
        }
    };
    store.checkpoint_explicit()?;
    store.close()?;
    Ok(records)
}

/// Count records of the listed kinds among `records`.
fn count_kinds(records: &[ConflictRecord], kinds: &[&str]) -> u32 {
    records
        .iter()
        .filter(|record| kinds.contains(&record.kind.as_str()))
        .count() as u32
}

/// Append sync's own records to `<store>/conflicts.jsonl`, filling `sync` with
/// the sha of the commit that carries the change (`""` when there is none).
fn append_sync_records(store: &Path, records: &mut [ConflictRecord], sync_sha: &str) -> Result<()> {
    for record in records.iter_mut() {
        record.sync = sync_sha.to_string();
    }
    append_conflicts(store, records)
}

/// The tracked paths of the data repository's index, in git's order.
fn tracked_paths(data: &Path) -> Result<Vec<String>> {
    let tracked = run_local(data, &to_args(&["ls-files", "-z"]))?;
    if !tracked.success {
        return Err(Error::Unexpected(format!(
            "git ls-files failed in {}: {}",
            data.display(),
            redact_urls(&tracked.detail())
        )));
    }
    Ok(tracked
        .stdout
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect())
}

/// Refuse an index that holds a symbolic link (git mode `120000`) before any
/// worktree read or write: the data branch carries regular files only, and a
/// remote tree must not be able to make rbd follow a link out of the vault.
/// The refusal is `Error::Validation` (exit 6) naming the first link path. The
/// refusal reads the index, so the remedy names `git add <path>`: replacing
/// the link in the work tree alone leaves mode `120000` in the index.
fn refuse_tracked_symlinks(data: &Path) -> Result<()> {
    if let Some(path) = first_tracked_symlink(data)? {
        return Err(Error::Validation(format!(
            "{path} in the data work tree is a symbolic link; rbd never reads or writes through a link; restore it as a regular file, stage it with `git add {path}`, and run `rbd sync` again"
        )));
    }
    Ok(())
}

/// Settle case-only collisions in the data repository's index (design 4.1):
/// group the tracked paths by lowercase and, for a group with more than one
/// path, keep the all-lowercase note path (the valid id), drop the others from
/// the index with `git rm --cached -f` and delete the file where the file
/// system kept it. Each dropped note's text is read from the index (`git show
/// :<path>`) and returned in a `bad_id` record's `detail` as `{"dropped":
/// <path>, "text": <note>}`. A group with no all-lowercase member is reported
/// (one `bad_id` record per path, `detail` carrying the group and that path's
/// text) and left alone, so the losing text is never lost.
///
/// `paths` are the tracked paths from `git ls-files -z`: the caller reads them
/// once (the collision check and this settle share the list). The returned
/// records carry `at` and `actor` and an empty `sync`; the caller commits and
/// fills `sync` with the commit's sha.
pub fn settle_case_collisions(
    data: &Path,
    paths: &[String],
    actor: &str,
    at: &str,
) -> Result<Vec<ConflictRecord>> {
    let mut records = Vec::new();
    for group in case_groups(paths) {
        let Some(kept) = lowercase_member(&group) else {
            // No path is all-lowercase: report the group and leave every path
            // alone, so both clones agree and nothing is lost.
            for path in &group {
                let text = index_text(data, path)?;
                records.push(conflict_record(
                    actor,
                    at,
                    "bad_id",
                    path,
                    serde_json::json!({
                        "reason": "case-only collision with no all-lowercase path",
                        "group": group,
                        "text": text,
                    }),
                ));
            }
            continue;
        };
        for dropped in group.iter().filter(|path| path.as_str() != kept.as_str()) {
            let text = index_text(data, dropped)?;
            remove_from_index(data, dropped)?;
            remove_dropped_file(data, dropped)?;
            let kept_text = index_text(data, kept)?;
            let on_disk = std::fs::symlink_metadata(data.join(kept))
                .ok()
                .filter(|meta| meta.is_file() && !meta.file_type().is_symlink())
                .and_then(|_| std::fs::read(data.join(kept)).ok());
            if on_disk.as_deref() != Some(kept_text.as_bytes()) {
                write_file(data, kept, &kept_text)?;
            }
            records.push(conflict_record(
                actor,
                at,
                "bad_id",
                dropped,
                serde_json::json!({ "dropped": dropped, "text": text }),
            ));
        }
    }
    Ok(records)
}

/// One validation-style record with `at` and `actor` filled and `sync` empty.
fn conflict_record(
    actor: &str,
    at: &str,
    kind: &str,
    id: &str,
    detail: serde_json::Value,
) -> ConflictRecord {
    ConflictRecord {
        at: at.to_string(),
        sync: String::new(),
        actor: actor.to_string(),
        kind: kind.to_string(),
        id: id.to_string(),
        field: None,
        kept: serde_json::Value::Null,
        lost: serde_json::Value::Null,
        detail,
    }
}

/// The tracked paths that collide case-insensitively: each group is sorted and
/// holds more than one path, groups in lowercase-key order.
fn case_groups(paths: &[String]) -> Vec<Vec<String>> {
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for path in paths {
        groups
            .entry(path.to_lowercase())
            .or_default()
            .push(path.clone());
    }
    groups
        .into_values()
        .filter(|group| group.len() > 1)
        .map(|mut group| {
            group.sort();
            group
        })
        .collect()
}

/// The member of a case-only group whose note id — the file stem — is all
/// lowercase, if the group has one. The label directory is mixed-case by design
/// (`Issue/`, `Wisp/`, ...), so only the id decides which path is valid.
fn lowercase_member(group: &[String]) -> Option<&String> {
    group.iter().find(|path| {
        Path::new(path.as_str())
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem == stem.to_lowercase())
    })
}

/// The exact bytes of an index entry (`git show :<path>`), without trimming.
fn index_text(data: &Path, path: &str) -> Result<String> {
    let spec = format!(":{path}");
    let result = run_local(data, &to_args(&["show", spec.as_str()]))?;
    if !result.success {
        return Err(Error::Unexpected(format!(
            "git show {spec} failed in {}: {}",
            data.display(),
            redact_urls(&result.detail())
        )));
    }
    Ok(result.stdout)
}

/// Remove one path from the index only, forcing it past a staged entry whose
/// content differs from both the work tree and HEAD: that is the state a
/// three-way merge leaves on a case-insensitive file system.
fn remove_from_index(data: &Path, path: &str) -> Result<()> {
    must_run_local(data, &to_args(&["rm", "--cached", "-f", "--", path])).map(|_| ())
}

/// Delete the dropped path's file only when the file system kept it as its own
/// directory entry. On a case-insensitive file system the dropped name resolves
/// to the surviving lowercase file, which must not be deleted.
fn remove_dropped_file(data: &Path, dropped: &str) -> Result<()> {
    let path = data.join(dropped);
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(());
    };
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(Error::Unexpected(format!(
                "cannot read {}: {err}",
                parent.display()
            )))
        }
    };
    let mut kept_by_entry = false;
    for entry in entries {
        let entry = entry
            .map_err(|err| Error::Unexpected(format!("cannot read {}: {err}", parent.display())))?;
        if entry.file_name().to_str() == Some(name) {
            kept_by_entry = true;
        }
    }
    if kept_by_entry {
        std::fs::remove_file(&path)
            .map_err(|err| Error::Unexpected(format!("cannot remove {}: {err}", path.display())))?;
    }
    Ok(())
}

/// Write `bytes` to `data/<path>`, creating its directory when missing, and
/// never through a symbolic link: a symlink at the target is unlinked first
/// (so the write creates a regular file where the link was), and a symlinked
/// directory on the way to the target is refused.
fn write_worktree_file(data: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    let target = data.join(path);
    if let Ok(relative) = target.strip_prefix(data) {
        let mut current = data.to_path_buf();
        for component in relative.components() {
            current.push(component);
            if current == target {
                break;
            }
            if let Ok(meta) = std::fs::symlink_metadata(&current) {
                if meta.file_type().is_symlink() {
                    return Err(Error::Validation(format!(
                        "refusing to write {} through the symbolic link {}",
                        target.display(),
                        current.display()
                    )));
                }
            }
        }
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            Error::Unexpected(format!("cannot create {}: {err}", parent.display()))
        })?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            std::fs::remove_file(&target).map_err(|err| {
                Error::Unexpected(format!(
                    "cannot remove the symbolic link {}: {err}",
                    target.display()
                ))
            })?;
        } else if meta.is_dir() {
            return Err(Error::Unexpected(format!(
                "cannot write {}: a directory is in the way",
                target.display()
            )));
        }
    }
    std::fs::write(&target, bytes)
        .map_err(|err| Error::Unexpected(format!("cannot write {}: {err}", target.display())))
}

/// Write `text` to `data/<path>` without following a symbolic link.
fn write_file(data: &Path, path: &str, text: &str) -> Result<()> {
    write_worktree_file(data, path, text.as_bytes())
}

/// Count the notes the sync added, changed and removed (`A`, `M`, `D` in
/// `git diff --name-status <before> <after>`).
fn diff_counts(data: &Path, before: &str, after: &str) -> Result<(u32, u32, u32)> {
    if before == after {
        return Ok((0, 0, 0));
    }
    let out = must_run_local(
        data,
        &to_args(&["diff", "--name-status", "--no-renames", before, after]),
    )?;
    let mut added = 0u32;
    let mut changed = 0u32;
    let mut removed = 0u32;
    for line in out.lines() {
        let status = line.split('\t').next().unwrap_or("");
        match status.chars().next() {
            Some('A') => added += 1,
            Some('M') => changed += 1,
            Some('D') => removed += 1,
            _ => {}
        }
    }
    Ok((added, changed, removed))
}

/// One data-repository git result: success plus its streams.
struct GitResult {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl GitResult {
    fn from_output(output: Output) -> GitResult {
        GitResult {
            success: output.status.success(),
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// git's own words for a failure: stderr, then stdout, or the exit code
    /// when git said nothing.
    fn detail(&self) -> String {
        let stderr = self.stderr.trim();
        if !stderr.is_empty() {
            return stderr.to_string();
        }
        let stdout = self.stdout.trim();
        if !stdout.is_empty() {
            return stdout.to_string();
        }
        match self.code {
            Some(code) => format!("git exited with code {code}"),
            None => "git was terminated by a signal".to_string(),
        }
    }
}

fn to_args(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_string()).collect()
}

/// A local data-repository git command (routing environment scrubbed).
fn run_local(data: &Path, args: &[String]) -> Result<GitResult> {
    let output = git_command(data, args)
        .output()
        .map_err(|err| Error::Unexpected(format!("cannot run git in {}: {err}", data.display())))?;
    Ok(GitResult::from_output(output))
}

/// A git command that talks to the remote (`ls-remote`, `fetch`, `push`):
/// only repository-routing variables are removed, so the user's git config,
/// credential helpers and ssh environment still apply.
fn run_remote(data: &Path, args: &[String]) -> Result<GitResult> {
    let output = git_remote_command(data, args)
        .output()
        .map_err(|err| Error::Unexpected(format!("cannot run git in {}: {err}", data.display())))?;
    Ok(GitResult::from_output(output))
}

/// Run a local git command that must succeed; its trimmed stdout on success.
fn must_run_local(data: &Path, args: &[String]) -> Result<String> {
    let result = run_local(data, args)?;
    if result.success {
        return Ok(result.stdout.trim().to_string());
    }
    Err(Error::Unexpected(format!(
        "git {} failed in {}: {}",
        redact_urls(&args.join(" ")),
        data.display(),
        redact_urls(&result.detail())
    )))
}

/// The transport failure for a remote rbd could not reach (exit 7,
/// retryable), with the URL and git's words redacted.
fn remote_unavailable(remote: &str, detail: &str) -> Error {
    Error::RemoteUnavailable(format!(
        "cannot reach remote {}: {}",
        redact_urls(remote),
        redact_urls(detail)
    ))
}

/// The `-c` flags every commit and merge runs with: the actor as identity,
/// no signing, no hooks from the user's config, and no line-ending
/// conversion (design section 3).
fn isolated_args(data: &Path, actor: &str, extra: &[&str]) -> Vec<String> {
    let mut args = vec![
        "-c".to_string(),
        format!("user.name={actor}"),
        "-c".to_string(),
        "user.email=rbd@localhost".to_string(),
        "-c".to_string(),
        "commit.gpgsign=false".to_string(),
        "-c".to_string(),
        format!(
            "core.hooksPath={}",
            data.join(".git").join("rbd-no-hooks").display()
        ),
        "-c".to_string(),
        "core.autocrlf=false".to_string(),
        "-c".to_string(),
        "core.safecrlf=false".to_string(),
    ];
    args.extend(extra.iter().map(|arg| (*arg).to_string()));
    args
}

fn stage_all(data: &Path) -> Result<()> {
    must_run_local(data, &to_args(&["add", "-A"]))?;
    Ok(())
}

fn has_staged_changes(data: &Path) -> Result<bool> {
    let result = run_local(data, &to_args(&["diff", "--cached", "--name-only"]))?;
    if !result.success {
        return Err(Error::Unexpected(format!(
            "git diff --cached failed in {}: {}",
            data.display(),
            redact_urls(&result.detail())
        )));
    }
    Ok(!result.stdout.trim().is_empty())
}

fn commit(data: &Path, actor: &str, message: &str) -> Result<()> {
    let args = isolated_args(data, actor, &["commit", "-q", "-m", message]);
    let result = run_local(data, &args)?;
    if result.success {
        return Ok(());
    }
    Err(Error::Unexpected(format!(
        "git commit failed in {}: {}",
        data.display(),
        redact_urls(&result.detail())
    )))
}

fn head_sha(data: &Path) -> Result<String> {
    must_run_local(data, &to_args(&["rev-parse", "HEAD"]))
}

/// True when a merge is in progress (`MERGE_HEAD` exists).
fn merge_in_progress(data: &Path) -> bool {
    git_stdout_allow_failure(data, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_some()
}

/// True when `ancestor` is an ancestor of `descendant` (git's exit 0 and 1).
fn is_ancestor(data: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
    let output = git_command(data, &["merge-base", "--is-ancestor", ancestor, descendant])
        .output()
        .map_err(|err| Error::Unexpected(format!("cannot run git in {}: {err}", data.display())))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(Error::Unexpected(format!(
            "git merge-base --is-ancestor {ancestor} {descendant} failed in {}: {}",
            data.display(),
            redact_urls(String::from_utf8_lossy(&output.stderr).trim())
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        case_groups, conflict_marker_line, is_note_path, lowercase_member, note_id,
        parse_ontology_version, to_lf, UnmergedEntry, NO_REMOTE_MESSAGE,
    };
    use crate::error::Error;
    use crate::init::ONTOLOGY_VERSION;

    #[test]
    fn the_no_remote_usage_message_is_the_documented_one() {
        let err = Error::Usage(NO_REMOTE_MESSAGE.to_string());
        assert_eq!(err.message(), "sync is unavailable (no remote configured)");
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn case_groups_finds_only_the_case_only_collisions() {
        let paths: Vec<String> = [
            "Issue/rbd-abc.md",
            "Issue/RBD-ABC.md",
            "Issue/rbd-xyz.md",
            "ontology.yaml",
        ]
        .iter()
        .map(|path| (*path).to_string())
        .collect();
        let groups = case_groups(&paths);
        assert_eq!(
            groups,
            vec![vec![
                "Issue/RBD-ABC.md".to_string(),
                "Issue/rbd-abc.md".to_string()
            ]],
            "one group, sorted, with the unique paths left out"
        );
    }

    #[test]
    fn lowercase_member_picks_the_valid_id_and_none_without_one() {
        let mixed: Vec<String> = ["Issue/AA.md", "Issue/aa.md"]
            .iter()
            .map(|path| (*path).to_string())
            .collect();
        assert_eq!(
            lowercase_member(&mixed).map(String::as_str),
            Some("Issue/aa.md")
        );
        let none: Vec<String> = ["Issue/AA.md", "Issue/Aa.md"]
            .iter()
            .map(|path| (*path).to_string())
            .collect();
        assert_eq!(
            lowercase_member(&none),
            None,
            "a group with no all-lowercase id is left alone"
        );
    }

    #[test]
    fn the_ontology_header_is_the_first_line_only() {
        assert_eq!(
            parse_ontology_version("# rbd-ontology: 1\nschema: x\n"),
            Some(1)
        );
        assert_eq!(
            parse_ontology_version(&format!("# rbd-ontology: {ONTOLOGY_VERSION}")),
            Some(ONTOLOGY_VERSION)
        );
        assert_eq!(parse_ontology_version("# rbd-ontology: 99\n"), Some(99));
        assert_eq!(
            parse_ontology_version("schema: x\n# rbd-ontology: 1\n"),
            None
        );
        assert_eq!(parse_ontology_version("# rbd-ontology: nope\n"), None);
        assert_eq!(parse_ontology_version(""), None);
    }

    #[test]
    fn the_conflict_marker_line_is_one_based_and_tolerates_crlf() {
        assert_eq!(conflict_marker_line(b"a\nb\nc\n"), None);
        assert_eq!(conflict_marker_line(b"a\n<<<<<<< HEAD\nb\n"), Some(2));
        assert_eq!(
            conflict_marker_line(b"a\r\nb\r\n>>>>>>> rbd-data\r\n"),
            Some(3)
        );
        assert_eq!(
            conflict_marker_line(b"the <<<<<<< is quoted\n"),
            None,
            "a marker inside a line is not a marker"
        );
    }

    #[test]
    fn to_lf_rewrites_only_the_crlf_pairs() {
        assert_eq!(to_lf(b"a\r\nb\nc\r\n"), b"a\nb\nc\n".to_vec());
        assert_eq!(to_lf(b"a\rb\n"), b"a\rb\n".to_vec(), "a lone CR stays");
        assert_eq!(to_lf(b""), Vec::<u8>::new());
    }

    #[test]
    fn a_note_path_is_a_label_directory_and_a_md_name() {
        assert!(is_note_path("Issue/rbd-abc.md"));
        assert!(is_note_path("Wisp/rbd-w1.md"));
        assert!(!is_note_path("ontology.yaml"));
        assert!(!is_note_path("Issue/sub/rbd-abc.md"));
        assert!(!is_note_path("Other/rbd-abc.md"));
        assert!(!is_note_path("Issue/.md"));
        assert_eq!(note_id("Issue/rbd-abc.md"), "rbd-abc");
        assert_eq!(note_id("ontology.yaml"), "ontology.yaml");
    }

    #[test]
    fn a_modify_delete_holds_the_base_and_one_side() {
        let entry = |base, ours, theirs| UnmergedEntry {
            path: "Issue/rbd-abc.md".to_string(),
            base,
            ours,
            theirs,
        };
        assert!(
            entry(true, true, false).is_modify_delete(),
            "UD: they deleted"
        );
        assert!(
            entry(true, false, true).is_modify_delete(),
            "DU: we deleted"
        );
        assert!(
            !entry(true, true, true).is_modify_delete(),
            "UU: both edited"
        );
        assert!(
            !entry(false, true, true).is_modify_delete(),
            "AA: both added"
        );
        assert!(
            !entry(false, true, false).is_modify_delete(),
            "AU: added by us"
        );
    }
}
