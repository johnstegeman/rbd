//! Step 6 CLI integration tests for the two timing-sensitive properties of
//! `rbd sync` (`docs/design/sync.md` section 3, section 7 scenario 18, and the
//! step 6 design acceptances 6 and 7):
//!
//! - a sync blocked in fetch holds no lock, so another process can read and
//!   write the store, and the concurrent write is committed in phase C and
//!   survives the sync;
//! - a real push rejection is resolved by the one retry, and a second race
//!   exits 4.
//!
//! Ordering is deterministic: `rbd-git-service-helper` gates git's fetch
//! (`remote.origin.uploadpack`) and push (`remote.origin.receivepack`) on a
//! signal file, so no step waits on a sleep. Every wait is bounded, and a
//! timeout kills the child and fails with its captured output.

mod common;

use common::*;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::Value;

/// The longest any bounded wait runs: long enough for a slow machine, far
/// shorter than any CI timeout.
const DEADLINE: Duration = Duration::from_secs(60);

/// How often a bounded wait looks at the file system or a child process.
const POLL: Duration = Duration::from_millis(10);

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// The result of one finished `rbd` child.
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn ok(&self) -> &Run {
        assert_eq!(
            self.code, 0,
            "expected exit 0, got {}\nstdout: {:?}\nstderr: {:?}",
            self.code, self.stdout, self.stderr
        );
        self
    }

    fn failed(&self, code: i32) -> &Run {
        assert_eq!(
            self.code, code,
            "expected exit {code}, got {}\nstdout: {:?}\nstderr: {:?}",
            self.code, self.stdout, self.stderr
        );
        self
    }

    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|err| {
            panic!(
                "stdout is not JSON ({err}): {:?}; stderr {:?}",
                self.stdout, self.stderr
            )
        })
    }
}

/// A running `rbd` child whose output goes to files (so neither side can block
/// on a pipe) and whose waits are all bounded.
struct Job {
    child: Child,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Job {
    fn spawn(f: &Fixture, cwd: &Path, args: &[&str], env: &[(String, String)]) -> Job {
        assert!(cwd.is_dir(), "cwd {} does not exist", cwd.display());
        let out_dir = f.path("out");
        std::fs::create_dir_all(&out_dir).expect("create the output directory");
        let index = NEXT.fetch_add(1, Ordering::SeqCst);
        let stdout = out_dir.join(format!("{index}.out"));
        let stderr = out_dir.join(format!("{index}.err"));
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let child = f
            .rbd_command(&args, cwd, &f.home, env)
            .stdin(Stdio::null())
            .stdout(Stdio::from(
                File::create(&stdout).expect("create the stdout file"),
            ))
            .stderr(Stdio::from(
                File::create(&stderr).expect("create the stderr file"),
            ))
            .spawn()
            .expect("spawn rbd");
        Job {
            child,
            stdout,
            stderr,
        }
    }

    /// Run `rbd` to completion, bounded.
    fn run(f: &Fixture, cwd: &Path, args: &[&str], env: &[(String, String)]) -> Run {
        Job::spawn(f, cwd, args, env).finish()
    }

    /// Wait until a gated invocation other than `previous` is waiting at the
    /// gate, bounded; returns the new gate token.
    fn wait_for_gate(&mut self, ready: &Path, previous: Option<&str>, what: &str) -> String {
        let mut token = None;
        self.wait_until(
            || match ready_token(ready) {
                Some(current) if previous != Some(current.as_str()) => {
                    token = Some(current);
                    true
                }
                _ => false,
            },
            what,
            &format!("no new invocation waited at {}", ready.display()),
        );
        token.expect("the gate token was recorded")
    }

    fn wait_until(&mut self, mut done: impl FnMut() -> bool, what: &str, detail: &str) {
        let deadline = Instant::now() + DEADLINE;
        while !done() {
            if Instant::now() >= deadline {
                self.abandon(&format!(
                    "timed out after {} s waiting for {what}: {detail}",
                    DEADLINE.as_secs()
                ));
            }
            sleep(POLL);
        }
    }

    /// Kill the child and fail with its captured output, so a blocked wait is
    /// diagnosable.
    fn abandon(&mut self, message: &str) -> ! {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let stdout = std::fs::read_to_string(&self.stdout).unwrap_or_default();
        let stderr = std::fs::read_to_string(&self.stderr).unwrap_or_default();
        panic!("{message}\nchild stdout: {stdout:?}\nchild stderr: {stderr:?}");
    }

    /// Wait for the child to exit, bounded.
    fn finish(mut self) -> Run {
        let deadline = Instant::now() + DEADLINE;
        loop {
            match self.child.try_wait().expect("poll the rbd child") {
                Some(status) => {
                    return Run {
                        code: status.code().unwrap_or(-1),
                        stdout: std::fs::read_to_string(&self.stdout).unwrap_or_default(),
                        stderr: std::fs::read_to_string(&self.stderr).unwrap_or_default(),
                    };
                }
                None => {
                    if Instant::now() >= deadline {
                        self.abandon(&format!(
                            "the rbd child did not exit within {} s",
                            DEADLINE.as_secs()
                        ));
                    }
                    sleep(POLL);
                }
            }
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // A job dropped without `finish` (an assertion failed while the child
        // was blocked at the gate) must not leave the child behind.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|&(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// Run `rbd` with `RBD_ACTOR` set to `actor`.
fn run_as(f: &Fixture, cwd: &Path, args: &[&str], actor: &str) -> Run {
    Job::run(f, cwd, args, &env(&[("RBD_ACTOR", actor)]))
}

/// Create an issue and return its id.
fn create_issue(f: &Fixture, cwd: &Path, title: &str, actor: &str) -> String {
    let run = Job::run(
        f,
        cwd,
        &["--json", "create", title],
        &env(&[("RBD_ACTOR", actor)]),
    );
    run.ok();
    run.json()["data"]["id"]
        .as_str()
        .expect("the created issue id")
        .to_string()
}

/// The `<signal-file>.ready` sidecar the git service helper creates while it
/// waits at the gate.
fn ready_of(signal: &Path) -> PathBuf {
    let mut name = signal.as_os_str().to_os_string();
    name.push(".ready");
    PathBuf::from(name)
}
/// The token the waiting helper wrote into `<signal-file>.ready`, or `None`
/// while no invocation is waiting at the gate.
fn ready_token(ready: &Path) -> Option<String> {
    let token = std::fs::read_to_string(ready).ok()?;
    let token = token.trim().to_string();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Release one gated invocation. The helper consumes the signal, so each gate
/// needs its own write.
fn touch(path: &Path) {
    std::fs::write(path, b"")
        .unwrap_or_else(|err| panic!("cannot touch {}: {err}", path.display()));
}

/// The data work tree of the store created at `<rel>/sub`: `<rel>/.rbd/data`.
fn data_of(f: &Fixture, rel: &str) -> PathBuf {
    f.path(&format!("{rel}/.rbd/data"))
}

#[test]
fn a_sync_blocked_in_fetch_holds_no_lock() {
    let f = Fixture::new("sync-race-fetch").expect("fixture");
    layout_a_at(&f, "A").expect("layout A");
    let bare = bare_remote(&f, "remotes/data.git").expect("bare remote");
    let bare_arg = bare.display().to_string();
    let a = f.path("A/sub");

    run_as(
        &f,
        &a,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        "ada",
    )
    .ok();
    let id = create_issue(&f, &a, "Shared issue", "ada");
    // Publish the branch.
    run_as(&f, &a, &["sync"], "ada").ok();

    // The second sync is gated on every upload-pack call: its first remote call
    // (ls-remote in phase B) blocks in the helper until the signal file exists.
    // Phase B holds no lock.
    let signal = f.path("upload.signal");
    let ready = ready_of(&signal);
    let mut sync_env = service_env("uploadpack", &signal);
    sync_env.extend(env(&[("RBD_ACTOR", "ada"), ("RBD_LOCK_WAIT_MS", "1000")]));
    let mut sync = Job::spawn(&f, &a, &["sync"], &sync_env);
    let ls_remote = sync.wait_for_gate(&ready, None, "the blocked ls-remote");

    // A read from another process returns at once: the store is not locked.
    let show = Job::run(
        &f,
        &a,
        &["show", &id],
        &env(&[("RBD_LOCK_WAIT_MS", "1000")]),
    );
    show.ok();
    // A write from another process also gets the lock.
    let update = Job::run(
        &f,
        &a,
        &["update", &id, "--priority", "0"],
        &env(&[("RBD_ACTOR", "bob"), ("RBD_LOCK_WAIT_MS", "1000")]),
    );
    update.ok();

    // Release the ls-remote gate; the fetch that follows is gated again, and
    // releasing it lets phase C commit the concurrent write before the merge
    // and phase D push it.
    touch(&signal);
    let _fetch = sync.wait_for_gate(&ready, Some(&ls_remote), "the blocked fetch");
    touch(&signal);
    let run = sync.finish();
    run.ok();

    // The concurrent write is in the pushed history.
    let note = f
        .git(&bare, &["show", &format!("rbd-data:Issue/{id}.md")])
        .expect("the issue note on the pushed branch");
    assert!(
        note.contains("priority: 0"),
        "the priority change from the other process must be pushed: {note}"
    );
}

#[test]
fn the_push_race_is_resolved_by_one_retry_and_a_second_race_exits_4() {
    let f = Fixture::new("sync-race-push").expect("fixture");
    layout_a_at(&f, "A").expect("layout A");
    layout_a_at(&f, "B").expect("layout B");
    let bare = bare_remote(&f, "remotes/data.git").expect("bare remote");
    let bare_arg = bare.display().to_string();
    let a = f.path("A/sub");
    let b = f.path("B/sub");

    run_as(
        &f,
        &a,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        "ada",
    )
    .ok();
    let id = create_issue(&f, &a, "Shared issue", "ada");
    run_as(&f, &a, &["sync"], "ada").ok();

    // A second clone joins from the remote branch.
    run_as(
        &f,
        &b,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        "bob",
    )
    .ok();
    run_as(&f, &b, &["sync"], "bob").ok();

    run_as(&f, &a, &["update", &id, "--title", "A title"], "ada").ok();
    let b_first = create_issue(&f, &b, "From B", "bob");
    run_as(&f, &b, &["sync"], "bob").ok();

    // Race one: A and B both change the store; B publishes first. A's sync
    // blocks in its phase D push while B pushes again, so A's first push is
    // rejected and the one retry fetches, merges and pushes. Each push is
    // gated: the first push and the retry's push each wait for their own
    // signal.
    let signal = f.path("push.signal");
    let ready = ready_of(&signal);
    let mut sync_env = service_env("receivepack", &signal);
    sync_env.extend(env(&[("RBD_ACTOR", "ada"), ("RBD_LOCK_WAIT_MS", "30000")]));
    let mut sync = Job::spawn(&f, &a, &["sync"], &sync_env);
    let first_push = sync.wait_for_gate(&ready, None, "A's blocked push");

    // B moves the remote while A's push waits at the gate.
    let b_second = create_issue(&f, &b, "From B again", "bob");
    run_as(&f, &b, &["sync"], "bob").ok();

    touch(&signal);
    // The rejection sends A around the retry; its push is gated again.
    let retry_push = sync.wait_for_gate(&ready, Some(&first_push), "A's retry blocked push");
    assert_ne!(
        retry_push, first_push,
        "the retry push is a new gated invocation"
    );
    touch(&signal);
    let run = sync.finish();
    run.ok();

    // The retry merged B's second push into A's work and pushed it; one more
    // sync of B converges the two data trees.
    run_as(&f, &b, &["sync"], "bob").ok();
    let tree_a = read_tree(&data_of(&f, "A"));
    let tree_b = read_tree(&data_of(&f, "B"));
    assert_eq!(
        tree_a, tree_b,
        "the two clones must converge on a byte-identical data tree"
    );
    for (name, id) in [
        ("A's edit", id.as_str()),
        ("B's first issue", b_first.as_str()),
        ("B's second issue", b_second.as_str()),
    ] {
        let path = format!("Issue/{id}.md");
        assert!(
            tree_a.contains_key(&path),
            "{name} ({path}) must be in the converged tree"
        );
    }
    let shared = String::from_utf8(tree_a[&format!("Issue/{id}.md")].clone())
        .expect("the shared note is UTF-8");
    assert!(
        shared.contains("title: A title"),
        "A's title edit must survive the retry merge: {shared}"
    );

    // Race two: the remote moves twice — once while A's first push is blocked
    // and once while the retry push is blocked — so the retry is rejected too
    // and the sync exits 4. Each push waits for its own release.
    run_as(&f, &a, &["update", &id, "--priority", "1"], "ada").ok();
    let signal = f.path("retry.signal");
    let ready = ready_of(&signal);
    let mut sync_env = service_env("receivepack", &signal);
    sync_env.extend(env(&[("RBD_ACTOR", "ada"), ("RBD_LOCK_WAIT_MS", "30000")]));
    let mut sync = Job::spawn(&f, &a, &["sync"], &sync_env);
    let first_push = sync.wait_for_gate(&ready, None, "A's first blocked push");

    // The remote moves once while the first push waits at the gate.
    create_issue(&f, &b, "B moves it once", "bob");
    run_as(&f, &b, &["sync"], "bob").ok();

    touch(&signal);
    // The rejection sends A around the retry; its push is gated again.
    let _retry_push = sync.wait_for_gate(&ready, Some(&first_push), "A's retry blocked push");

    // The remote moves a second time while the retry push waits at the gate.
    create_issue(&f, &b, "B moves it twice", "bob");
    run_as(&f, &b, &["sync"], "bob").ok();

    touch(&signal);
    let run = sync.finish();
    run.failed(4);
    assert!(
        run.stderr.contains("remote moved twice; run sync again"),
        "expected the remote-moved-twice conflict, got: {:?}",
        run.stderr
    );
}

#[test]
fn a_dry_run_blocked_in_fetch_holds_no_lock() {
    let f = Fixture::new("sync-race-dry-run").expect("fixture");
    layout_a_at(&f, "A").expect("layout A");
    let bare = bare_remote(&f, "remotes/data.git").expect("bare remote");
    let bare_arg = bare.display().to_string();
    let a = f.path("A/sub");

    run_as(
        &f,
        &a,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        "ada",
    )
    .ok();
    let id = create_issue(&f, &a, "Shared issue", "ada");
    // Publish the branch.
    run_as(&f, &a, &["sync"], "ada").ok();

    // A dry run is gated on every upload-pack call: its ls-remote and its
    // fetch each block in the helper until released. Both happen with no lock
    // held (design section 9), so a writer from another process gets the lock
    // and succeeds at each step.
    let signal = f.path("dry-run-upload.signal");
    let ready = ready_of(&signal);
    let mut dry_env = service_env("uploadpack", &signal);
    dry_env.extend(env(&[("RBD_ACTOR", "ada"), ("RBD_LOCK_WAIT_MS", "1000")]));
    let mut dry = Job::spawn(&f, &a, &["--json", "sync", "--dry-run"], &dry_env);
    let ls_remote = dry.wait_for_gate(&ready, None, "the blocked ls-remote");

    let write_during_ls_remote = Job::run(
        &f,
        &a,
        &["update", &id, "--priority", "0"],
        &env(&[("RBD_ACTOR", "bob"), ("RBD_LOCK_WAIT_MS", "1000")]),
    );
    write_during_ls_remote.ok();

    touch(&signal);
    let _fetch = dry.wait_for_gate(&ready, Some(&ls_remote), "the blocked fetch");

    let write_during_fetch = Job::run(
        &f,
        &a,
        &["update", &id, "--priority", "1"],
        &env(&[("RBD_ACTOR", "bob"), ("RBD_LOCK_WAIT_MS", "1000")]),
    );
    write_during_fetch.ok();

    touch(&signal);
    let run = dry.finish();
    run.ok();
    let value = run.json();
    assert_eq!(value["ok"], true, "a dry-run report: {:?}", run.stdout);
    assert_eq!(value["data"]["remote_branch"], true);
    assert_eq!(value["data"]["ahead"], 0);
    assert_eq!(value["data"]["behind"], 0);
    assert_eq!(
        value["data"]["uncommitted"],
        serde_json::json!([format!("Issue/{id}.md")]),
        "the writes that ran while the dry run was blocked are listed"
    );
}
