//! `rbd sync`: the state machine of `docs/design/sync.md` section 3.
//!
//! Commands run in `data/` (a git work tree of the project remote, branch
//! `rbd-data`). The exclusive `.rbd/lock` is held in phases so a slow network
//! never makes readers time out:
//!
//! - **A** (exclusive): re-assert the merge driver and config, checkpoint the
//!   store, commit any change in `data/` as `rbd: <actor> <timestamp>`. A
//!   merge in progress (`MERGE_HEAD`) jumps to C before the store is opened.
//! - **B** (no lock): list and fetch the remote branch; a missing remote
//!   branch pushes the local branch and finishes.
//! - **C** (exclusive): commit what changed while the lock was free, merge the
//!   remote tip with `--no-commit -X rename-threshold=100%` unless it is
//!   already an ancestor of HEAD, stop naming any unmerged path, then open the
//!   store writable, run validation in one transaction (a no-op until
//!   Task 14), checkpoint explicitly, and complete the merge commit (or a
//!   plain commit when only the checkpoint changed something).
//! - **D** (no lock): push. A rejection repeats B to D once; a second
//!   rejection is `Conflict` (`remote moved twice; run sync again`).
//!
//! Fetch, ls-remote and push use [`git_remote_command`](crate::git); every
//! other git call uses [`git_command`](crate::git). Commits and merges run
//! with an isolated identity and hook path, so no user config can change what
//! lands on the branch.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::config::DEFAULT_BRANCH;
use crate::conflicts::read_conflicts;
use crate::error::{Error, Result};
use crate::git::{git_command, git_remote_command, git_stdout_allow_failure};
use crate::init::register_merge_driver;
use crate::lock::{exclusive, LockDeadline};
use crate::store::{map_relate_error, open_store, OpenMode};
use crate::time::now_rfc3339_millis;
use crate::url::redact_urls;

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
    let conflicts_after = read_conflicts(&options.store)?.len();
    let merged = conflicts_after.saturating_sub(conflicts_before) as u32;
    Ok(SyncOutcome {
        added,
        changed,
        removed,
        merged,
        fixes: 0,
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

/// Phase A: re-assert the merge driver and config, checkpoint the store and
/// commit any change in `data/`. Returns true when a merge is already in
/// progress (`MERGE_HEAD` exists): the caller then jumps to C without opening
/// the store, which an unmerged note with conflict markers would refuse.
fn phase_a(options: &SyncOptions, deadline: &LockDeadline) -> Result<bool> {
    let data = &options.data;
    let _guard = exclusive(data, deadline)?;
    register_merge_driver(data)?;
    if merge_in_progress(data) {
        return Ok(true);
    }
    open_store(data, OpenMode::Writable)?.close()?;
    stage_all(data)?;
    if has_staged_changes(data)? {
        let message = format!("rbd: {} {}", options.actor, now_rfc3339_millis());
        commit(data, &options.actor, &message)?;
    }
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

/// Phase C (exclusive): commit what changed while the lock was free, merge
/// the remote tip with `--no-commit` unless it is already an ancestor of
/// HEAD, stop on any unmerged path, then validate, checkpoint explicitly and
/// complete the commit.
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

    checkpoint_store(data)?;
    stage_all(data)?;
    if merge_in_progress(data) {
        let message = format!("rbd: merge {actor} {}", now_rfc3339_millis());
        commit(data, actor, &message)?;
    } else if has_staged_changes(data)? {
        let message = format!("rbd: {actor} {}", now_rfc3339_millis());
        commit(data, actor, &message)?;
    }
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

/// Open the store writable, run validation in one transaction (a no-op until
/// Task 14), checkpoint explicitly so every note is written in relate's
/// canonical form, and close.
fn checkpoint_store(data: &Path) -> Result<()> {
    let mut store = open_store(data, OpenMode::Writable)?;
    {
        let mut conn = store.connect()?;
        conn.begin().map_err(map_relate_error)?;
        if let Err(err) = conn.commit() {
            let _ = conn.rollback();
            return Err(map_relate_error(err));
        }
    }
    store.checkpoint_explicit()?;
    store.close()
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
    use super::NO_REMOTE_MESSAGE;
    use crate::error::Error;

    #[test]
    fn the_no_remote_usage_message_is_the_documented_one() {
        let err = Error::Usage(NO_REMOTE_MESSAGE.to_string());
        assert_eq!(err.message(), "sync is unavailable (no remote configured)");
        assert_eq!(err.exit_code(), 2);
    }
}
