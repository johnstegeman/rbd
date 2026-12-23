//! `rbd sync`: the state machine of `docs/design/sync.md` section 3.
//!
//! Commands run in `data/` (a git work tree of the project remote, branch
//! `rbd-data`). The exclusive `.rbd/lock` is held in phases so a slow network
//! never makes readers time out:
//!
//! - **A** (exclusive): re-assert the merge driver and config, settle
//!   case-only collisions in the index, open and close the store (checkpointing
//!   pending writes), commit any change in `data/` as `rbd: <actor>
//!   <timestamp>`. A merge in progress (`MERGE_HEAD`) jumps to C before the
//!   store is opened.
//! - **B** (no lock): list and fetch the remote branch; a missing remote
//!   branch pushes the local branch and finishes.
//! - **C** (exclusive): commit what changed while the lock was free, merge the
//!   remote tip with `--no-commit -X rename-threshold=100%` unless it is
//!   already an ancestor of HEAD, stop naming any unmerged path, settle
//!   case-only collisions in the index, then open the store writable, run
//!   validation in one transaction, checkpoint explicitly, and complete the
//!   merge commit (or a plain commit when only fixes changed something).
//!   Records validation and the case settle append carry the commit's sha.
//! - **D** (no lock): push. A rejection repeats B to D once; a second
//!   rejection is `Conflict` (`remote moved twice; run sync again`).
//!
//! Fetch, ls-remote and push use [`git_remote_command`](crate::git); every
//! other git call uses [`git_command`](crate::git). Commits and merges run
//! with an isolated identity and hook path, so no user config can change what
//! lands on the branch.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;

use crate::config::DEFAULT_BRANCH;
use crate::conflicts::{append_conflict, read_conflicts, ConflictRecord};
use crate::error::{Error, Result};
use crate::git::{git_command, git_remote_command, git_stdout_allow_failure};
use crate::init::register_merge_driver;
use crate::lock::{exclusive, LockDeadline};
use crate::store::{map_relate_error, open_store, OpenMode};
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

/// The message of a local-only store's `rbd sync` (exit 2).
const NO_REMOTE_MESSAGE: &str = "sync is unavailable (no remote configured)";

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
    let conflicts_before = read_conflicts(&options.store)?.len();

    let mut resume_merge = phase_a(options, &deadline)?;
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
        phase_c(options, remote, &deadline)?;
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
    let records = read_conflicts(&options.store)?;
    let new_records = records.get(conflicts_before..).unwrap_or(&[]);
    let merged = count_kinds(
        new_records,
        &[
            "field",
            "claim",
            "claim_over_release",
            "id_collision",
            "delete_modify",
        ],
    );
    let fixes = count_kinds(
        new_records,
        &[
            "stub_removed",
            "wisp_edge_removed",
            "cycle_fixed",
            "two_parents_fixed",
            "claim_normalised",
        ],
    );
    Ok(SyncOutcome {
        added,
        changed,
        removed,
        merged,
        fixes,
        pushed,
    })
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
/// in the index, open and close the store (checkpointing pending writes), and
/// commit any change in `data/`. Returns true when a merge is already in
/// progress (`MERGE_HEAD` exists): the caller then jumps to C without opening
/// the store, which an unmerged note with conflict markers would refuse.
///
/// Case-collision records are appended after the commit, carrying its sha (or
/// an empty `sync` when nothing was committed).
fn phase_a(options: &SyncOptions, deadline: &LockDeadline) -> Result<bool> {
    let data = &options.data;
    let actor = &options.actor;
    let _guard = exclusive(data, deadline)?;
    register_merge_driver(data)?;
    if merge_in_progress(data) {
        return Ok(true);
    }
    let at = now_rfc3339_millis();
    let mut records = settle_case_collisions(data, actor, &at)?;
    open_store(data, OpenMode::Writable)?.close()?;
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
    Ok(false)
}

/// Phase B (no lock): list the remote branch, fetch it, or push the local
/// branch when the remote has none yet.
fn phase_b(options: &SyncOptions, remote: &str) -> Result<PhaseB> {
    let data = &options.data;
    let listing = run_remote(
        data,
        &to_args(&["ls-remote", "--heads", remote, DEFAULT_BRANCH]),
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
/// stop on any unmerged path, settle case-only collisions in the index, then
/// validate in one transaction before the explicit checkpoint and complete the
/// commit.
///
/// Validation and case-settle records are appended after the commit with its
/// sha (or an empty `sync` when nothing was committed).
fn phase_c(options: &SyncOptions, remote: &str, deadline: &LockDeadline) -> Result<()> {
    let data = &options.data;
    let actor = &options.actor;
    let _guard = exclusive(data, deadline)?;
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
            return Ok(());
        }
        let merge_args = isolated_args(
            data,
            actor,
            &[
                "merge",
                "--no-commit",
                "-X",
                "rename-threshold=100%",
                &remote_ref,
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
        if !merged.success && unmerged_paths(data)?.is_empty() {
            return Err(Error::Unexpected(format!(
                "git merge failed in {}: {}",
                data.display(),
                redact_urls(&merged.detail())
            )));
        }
    }

    let unmerged = unmerged_paths(data)?;
    if !unmerged.is_empty() {
        return Err(Error::Validation(format!(
            "the merge left unmerged paths: {}; resolve them and run `rbd sync` again",
            unmerged.join(", ")
        )));
    }

    // 4.1: settle case-only collisions in the index after the merge and before
    // the store opens, so relate never loads two notes as one node.
    let at = now_rfc3339_millis();
    let mut records = settle_case_collisions(data, actor, &at)?;

    // Validation runs in one transaction before the explicit checkpoint.
    let validation_at = now_rfc3339_millis();
    records.extend(validate_and_checkpoint(data, actor, &validation_at)?);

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
fn validate_and_checkpoint(data: &Path, actor: &str, at: &str) -> Result<Vec<ConflictRecord>> {
    let mut store = open_store(data, OpenMode::Writable)?;
    let records = {
        let mut conn = store.connect()?;
        conn.begin().map_err(map_relate_error)?;
        match validate_store(&mut conn, data, actor, at) {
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
        append_conflict(store, record)?;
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
/// The returned records carry `at` and `actor` and an empty `sync`; the caller
/// commits and fills `sync` with the commit's sha.
pub fn settle_case_collisions(data: &Path, actor: &str, at: &str) -> Result<Vec<ConflictRecord>> {
    let tracked = run_local(data, &to_args(&["ls-files", "-z"]))?;
    if !tracked.success {
        return Err(Error::Unexpected(format!(
            "git ls-files failed in {}: {}",
            data.display(),
            redact_urls(&tracked.detail())
        )));
    }
    let paths: Vec<String> = tracked
        .stdout
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect();
    let mut records = Vec::new();
    for group in case_groups(&paths) {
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
            if !data.join(kept).is_file() {
                let kept_text = index_text(data, kept)?;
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

/// Write `text` to `data/<path>`, creating its directory when missing.
fn write_file(data: &Path, path: &str, text: &str) -> Result<()> {
    let target = data.join(path);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            Error::Unexpected(format!("cannot create {}: {err}", parent.display()))
        })?;
    }
    std::fs::write(&target, text)
        .map_err(|err| Error::Unexpected(format!("cannot write {}: {err}", target.display())))
}

/// Count the notes the sync added, changed and removed (`A`, `M`, `D` in
/// `git diff --name-status <before> <after>`).
fn diff_counts(data: &Path, before: &str, after: &str) -> Result<(u32, u32, u32)> {
    if before == after {
        return Ok((0, 0, 0));
    }
    let out = must_run_local(data, &to_args(&["diff", "--name-status", before, after]))?;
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
        format!("core.hooksPath={}", data.join(".rbd-no-hooks").display()),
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

/// Every unmerged path of the current index, in git's order.
fn unmerged_paths(data: &Path) -> Result<Vec<String>> {
    let output = git_command(data, &["diff", "--name-only", "--diff-filter=U", "-z"])
        .output()
        .map_err(|err| Error::Unexpected(format!("cannot run git in {}: {err}", data.display())))?;
    if !output.status.success() {
        return Err(Error::Unexpected(format!(
            "git diff --diff-filter=U failed in {}: {}",
            data.display(),
            redact_urls(String::from_utf8_lossy(&output.stderr).trim())
        )));
    }
    let mut paths = Vec::new();
    for chunk in output.stdout.split(|byte| *byte == 0) {
        if !chunk.is_empty() {
            paths.push(String::from_utf8_lossy(chunk).into_owned());
        }
    }
    Ok(paths)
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
    use super::{case_groups, lowercase_member, NO_REMOTE_MESSAGE};
    use crate::error::Error;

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
}
