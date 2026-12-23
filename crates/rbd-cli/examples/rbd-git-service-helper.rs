//! Test helper for the sync race tests (`docs/design/sync.md` section 7,
//! scenarios 18 and the phased-lock acceptance). Not part of the product.
//!
//! ```text
//! rbd-git-service-helper <signal-file> <upload-pack|receive-pack> [repo-path...]
//! ```
//!
//! git runs the value of `remote.origin.uploadpack` (fetch, ls-remote) or
//! `remote.origin.receivepack` (push) with the repository path appended as the
//! last argument, speaking the service protocol on inherited stdin/stdout. This
//! helper creates `<signal-file>.ready`, waits until `<signal-file>` exists
//! (polling every 10 ms, bounded), removes `<signal-file>.ready` and then runs
//! `git <mode> <repo-path...>` with inherited stdio, exiting with its status.
//!
//! The `.ready` file exists exactly while an invocation is waiting at the gate:
//! a test waits for it to block a sync, and waits for it to disappear to know a
//! blocked invocation has passed the gate (so it can take the signal file away
//! again and gate the next invocation on a new signal). Once the signal file
//! exists, every later invocation passes straight through.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

/// How long the helper waits for the signal file before giving up. Long enough
/// for any test step, far shorter than any CI timeout, so a missing signal
/// fails the test instead of hanging it.
const WAIT: Duration = Duration::from_secs(120);

/// How often the helper looks for the signal file.
const POLL: Duration = Duration::from_millis(10);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let signal = match args.first() {
        Some(path) => PathBuf::from(path),
        None => {
            eprintln!("rbd-git-service-helper: missing <signal-file>");
            return ExitCode::from(2);
        }
    };
    let mode = match args.get(1).map(String::as_str) {
        Some(mode @ ("upload-pack" | "receive-pack")) => mode.to_string(),
        Some(other) => {
            eprintln!("rbd-git-service-helper: unknown service {other:?}");
            return ExitCode::from(2);
        }
        None => {
            eprintln!("rbd-git-service-helper: missing <upload-pack|receive-pack>");
            return ExitCode::from(2);
        }
    };
    let rest = &args[2..];

    let ready = ready_path(&signal);
    if let Err(err) = std::fs::write(&ready, b"") {
        eprintln!(
            "rbd-git-service-helper: cannot create {}: {err}",
            ready.display()
        );
        return ExitCode::from(2);
    }
    if !wait_for(&signal, WAIT) {
        eprintln!(
            "rbd-git-service-helper: {} never appeared within {} s",
            signal.display(),
            WAIT.as_secs()
        );
        let _ = std::fs::remove_file(&ready);
        return ExitCode::from(1);
    }
    // The invocation has passed the gate: `.ready` goes away so a test can
    // tell "waiting" from "went through".
    let _ = std::fs::remove_file(&ready);

    let status = Command::new("git").arg(&mode).args(rest).status();
    match status {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(err) => {
            eprintln!("rbd-git-service-helper: cannot run git {mode}: {err}");
            ExitCode::from(1)
        }
    }
}

/// `<signal-file>.ready`, built without assuming the path is UTF-8.
fn ready_path(signal: &Path) -> PathBuf {
    let mut name = signal.as_os_str().to_os_string();
    name.push(".ready");
    PathBuf::from(name)
}

/// Poll for `signal` until it exists or `limit` elapses.
fn wait_for(signal: &Path, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if signal.exists() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL);
    }
}
