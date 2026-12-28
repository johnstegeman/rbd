//! The `.rbd/lock` advisory lock (docs/design/lock-and-claim.md, ADR 0009).
//!
//! One empty file, `lock`, in the store directory beside the relate data
//! directory (`.rbd/lock` for a normal store). The standard library's
//! `File::try_lock` / `File::try_lock_shared` are `flock` on Unix and
//! `LockFileEx` on Windows. Read commands take the lock shared, every
//! mutation takes it exclusive. The holder polls with growing, jittered
//! sleeps until one wait deadline per command; a timeout is `Busy` (exit 5,
//! retryable). The kernel releases the lock when the holder dies, so there is
//! no stale lock and no lock-file cleanup.

use std::collections::hash_map::RandomState;
use std::fs::{File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::error::{Error, Result};

/// The lock file's name inside the store directory (`.rbd/lock`).
pub const LOCK_FILE: &str = "lock";

/// The default wait bound: 10 s.
pub const DEFAULT_WAIT_MS: u64 = 10_000;

/// The environment variable that overrides the wait bound (milliseconds): a
/// test and troubleshooting knob. A malformed value is a usage error.
pub const WAIT_ENV: &str = "RBD_LOCK_WAIT_MS";

/// The first and the longest poll sleep, in milliseconds.
const MIN_SLEEP_MS: u64 = 10;
const MAX_SLEEP_MS: u64 = 50;

/// The lock file for the store whose relate data directory is `data`: `lock`
/// beside it, which is `.rbd/lock` for every worktree and workspace of the
/// repository (ADR 0003).
pub fn lock_path(data: &Path) -> PathBuf {
    match data.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(LOCK_FILE),
        _ => PathBuf::from(LOCK_FILE),
    }
}

/// One command's wait budget: set once at command start and shared by every
/// acquisition inside that command (including the read path's rebuild of a
/// missing `.relate/` and the write path's conflict retries).
#[derive(Debug)]
pub struct LockDeadline {
    end: Instant,
    wait_ms: u64,
}

impl LockDeadline {
    /// Start the wait budget from `RBD_LOCK_WAIT_MS` (default 10 s). A
    /// malformed value is `Usage` (exit 2): non-numeric, zero or negative.
    pub fn start() -> Result<LockDeadline> {
        let raw = std::env::var(WAIT_ENV).ok();
        Ok(LockDeadline::with_wait_ms(parse_wait_ms(raw.as_deref())?))
    }

    /// A budget of exactly `wait_ms` milliseconds from now.
    pub fn with_wait_ms(wait_ms: u64) -> LockDeadline {
        LockDeadline {
            end: Instant::now() + Duration::from_millis(wait_ms),
            wait_ms,
        }
    }

    /// The wait bound this budget was set with.
    pub fn wait_ms(&self) -> u64 {
        self.wait_ms
    }

    /// True once the wait bound has passed.
    pub fn expired(&self) -> bool {
        Instant::now() >= self.end
    }

    fn remaining(&self) -> Duration {
        self.end.saturating_duration_since(Instant::now())
    }
}

/// Parse `RBD_LOCK_WAIT_MS`: unset or blank is the default, anything else
/// must be a positive whole number of milliseconds.
fn parse_wait_ms(raw: Option<&str>) -> Result<u64> {
    let Some(raw) = raw else {
        return Ok(DEFAULT_WAIT_MS);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_WAIT_MS);
    }
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(ms) = trimmed.parse::<u64>() {
            if ms > 0 {
                return Ok(ms);
            }
        }
    }
    Err(Error::Usage(format!(
        "{WAIT_ENV} must be a positive number of milliseconds, got {raw:?}"
    )))
}

/// A held lock. Dropping it releases the lock: the file is unlocked and
/// closed. The guard must outlive the store it protects (the store is closed
/// before the guard is dropped).
pub struct LockGuard {
    file: File,
    path: PathBuf,
}

impl LockGuard {
    /// The lock file this guard holds.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Take the exclusive lock for `data`, waiting until `deadline`.
pub fn exclusive(data: &Path, deadline: &LockDeadline) -> Result<LockGuard> {
    acquire(data, deadline, Mode::Exclusive)
}

/// Take the shared lock for `data`, waiting until `deadline`.
pub fn shared(data: &Path, deadline: &LockDeadline) -> Result<LockGuard> {
    acquire(data, deadline, Mode::Shared)
}

/// Take the exclusive lock with a fresh wait budget from the environment:
/// the entry point for helper processes and tests.
pub fn lock_exclusive(data: &Path) -> Result<LockGuard> {
    exclusive(data, &LockDeadline::start()?)
}

/// Take the shared lock with a fresh wait budget from the environment.
pub fn lock_shared(data: &Path) -> Result<LockGuard> {
    shared(data, &LockDeadline::start()?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Exclusive,
    Shared,
}

fn acquire(data: &Path, deadline: &LockDeadline, mode: Mode) -> Result<LockGuard> {
    if !data.is_dir() {
        return Err(Error::NotFound(format!("no store at {}", data.display())));
    }
    let path = lock_path(data);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        // The lock file is created empty on first use and never written, so
        // there is nothing to truncate.
        .truncate(false)
        .open(&path)
        .map_err(|err| {
            Error::Unexpected(format!(
                "cannot open the lock file {}: {err}",
                path.display()
            ))
        })?;
    let mut sleep_ms = MIN_SLEEP_MS;
    loop {
        let attempt = match mode {
            Mode::Exclusive => file.try_lock(),
            Mode::Shared => file.try_lock_shared(),
        };
        match attempt {
            Ok(()) => return Ok(LockGuard { file, path }),
            Err(TryLockError::WouldBlock) => {
                if deadline.expired() {
                    return Err(Error::Busy(format!(
                        "could not lock {} within {} ms; another rbd command holds the lock",
                        path.display(),
                        deadline.wait_ms()
                    )));
                }
                sleep_jittered(sleep_ms, deadline);
                sleep_ms = (sleep_ms * 2).min(MAX_SLEEP_MS);
            }
            Err(TryLockError::Error(err)) => {
                return Err(Error::Unexpected(format!(
                    "cannot lock {}: {err}",
                    path.display()
                )));
            }
        }
    }
}

/// Sleep `base_ms` plus up to half of it in jitter, never past `deadline`.
pub(crate) fn sleep_jittered(base_ms: u64, deadline: &LockDeadline) {
    let jitter = random_below(base_ms / 2 + 1);
    let want = Duration::from_millis(base_ms + jitter);
    std::thread::sleep(want.min(deadline.remaining()));
}

/// A short random delay for the relate write-conflict retry (spec section 8).
pub(crate) fn sleep_short_random() {
    std::thread::sleep(Duration::from_millis(5 + random_below(20)));
}

/// A random value in `0..bound` (0 when `bound` is 0). No crate: the
/// `RandomState` keys plus the clock and the pid are enough for jitter.
fn random_below(bound: u64) -> u64 {
    if bound == 0 {
        return 0;
    }
    let seed = RandomState::new();
    let mut hasher = seed.build_hasher();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    nanos.hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    hasher.finish() % bound
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_file_sits_beside_the_data_directory() {
        assert_eq!(
            lock_path(Path::new("/proj/.rbd/data")),
            PathBuf::from("/proj/.rbd/lock")
        );
        assert_eq!(
            lock_path(Path::new("/proj/other/data")),
            PathBuf::from("/proj/other/lock")
        );
    }

    #[test]
    fn wait_ms_defaults_when_unset_or_blank_and_parses_positives() {
        assert_eq!(parse_wait_ms(None).unwrap(), DEFAULT_WAIT_MS);
        assert_eq!(parse_wait_ms(Some("")).unwrap(), DEFAULT_WAIT_MS);
        assert_eq!(parse_wait_ms(Some("   ")).unwrap(), DEFAULT_WAIT_MS);
        assert_eq!(parse_wait_ms(Some("500")).unwrap(), 500);
        assert_eq!(parse_wait_ms(Some(" 250\n")).unwrap(), 250);
    }

    #[test]
    fn a_malformed_wait_ms_is_a_usage_error() {
        for bad in ["abc", "0", "-5", "+5", "1.5", "10ms", "1e3"] {
            let err = parse_wait_ms(Some(bad)).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{bad:?} -> {err:?}");
            assert_eq!(err.code(), "usage");
            assert!(
                err.message().contains("RBD_LOCK_WAIT_MS"),
                "{}",
                err.message()
            );
            assert!(err.message().contains(bad), "{}", err.message());
        }
    }
}
