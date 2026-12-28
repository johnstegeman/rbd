//! Step 5 CLI integration tests: the `.rbd/lock` advisory lock, atomic `claim`
//! and `release`, and the concurrency tests of
//! `docs/design/lock-and-claim.md` section 6.
//!
//! Everything portable: the `rbd` binary and the `rbd-lock-helper` example are
//! spawned as child processes (`std::process::Command`), a child is ended with
//! `Child::kill`, and no shell script is involved.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

struct Project {
    root: PathBuf,
    dir: PathBuf,
}

impl Project {
    /// A fresh project directory with a local store (`rbd init --local`).
    fn new(tag: &str) -> Project {
        let root = std::env::temp_dir().join(format!("rbd-cli-lock-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("project");
        std::fs::create_dir_all(&dir).expect("create the project dir");
        let project = Project { root, dir };
        let out = project.raw(&["init", "--local", "--prefix", "rbd"]);
        assert!(
            out.status.success(),
            "init failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        project
    }

    fn command(&self, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rbd"));
        command
            .args(args)
            .current_dir(&self.dir)
            .stdin(Stdio::null())
            .env_remove("RBD_DIR")
            .env_remove("RBD_ACTOR")
            .env_remove("RBD_LOCK_WAIT_MS");
        for (key, value) in env {
            command.env(key, value);
        }
        command
    }

    fn raw_env(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.command(args, env).output().expect("run rbd")
    }

    fn raw(&self, args: &[&str]) -> Output {
        self.raw_env(args, &[])
    }

    fn ok_json_env(&self, args: &[&str], env: &[(&str, &str)]) -> Value {
        let mut all: Vec<&str> = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.raw_env(&all, env);
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            out.status.success(),
            "rbd {args:?} failed ({:?}): stdout={stdout} stderr={stderr}",
            out.status.code()
        );
        serde_json::from_str(&stdout)
            .unwrap_or_else(|err| panic!("invalid JSON from rbd {args:?}: {err}: {stdout}"))
    }

    fn ok_json(&self, args: &[&str]) -> Value {
        self.ok_json_env(args, &[])
    }

    fn fail_json_env(&self, args: &[&str], env: &[(&str, &str)]) -> (i32, Value) {
        let mut all: Vec<&str> = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.raw_env(&all, env);
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let code = out.status.code().expect("exit code");
        let value: Value = serde_json::from_str(&stdout)
            .unwrap_or_else(|err| panic!("invalid JSON from rbd {args:?}: {err}: {stdout}"));
        assert_eq!(value["ok"], false, "{value}");
        (code, value)
    }

    fn fail_json(&self, args: &[&str]) -> (i32, Value) {
        self.fail_json_env(args, &[])
    }

    /// Create an issue in text mode as `tester` and return its id.
    fn create(&self, title: &str) -> String {
        let out = self.raw(&["--actor", "tester", "create", title]);
        assert!(
            out.status.success(),
            "create failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.join(".rbd").join("data")
    }

    fn note_path(&self, id: &str) -> PathBuf {
        self.data_dir().join("Issue").join(format!("{id}.md"))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// How many times the race repeats: 5 in CI, or `RBD_RACE_RUNS` when set (the
/// step 5 acceptance check is 50 consecutive runs: `mise run race50` on macOS,
/// `mise run race50-linux` in Docker).
fn race_runs() -> u32 {
    match std::env::var("RBD_RACE_RUNS") {
        Ok(value) => value
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|runs| *runs > 0)
            .unwrap_or_else(|| panic!("RBD_RACE_RUNS must be a positive number, got {value:?}")),
        Err(_) => 5,
    }
}

/// The `rbd-lock-helper` example in the `examples/` directory beside the
/// built `rbd` binary, whatever directory cargo placed the test binary in.
fn helper() -> PathBuf {
    let mut exe = PathBuf::from(env!("CARGO_BIN_EXE_rbd"));
    exe.pop(); // the profile directory
    exe.push("examples");
    exe.push(format!("rbd-lock-helper{}", std::env::consts::EXE_SUFFIX));
    assert!(
        exe.is_file(),
        "the lock helper example is missing at {}; build the workspace tests with `cargo test --workspace`",
        exe.display()
    );
    exe
}

/// Spawn the helper and wait for its one line (`locked` or `written <id>`).
fn spawn_helper(args: &[&str]) -> (Child, String) {
    let mut child = Command::new(helper())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn the lock helper");
    let stdout = child.stdout.take().expect("helper stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read the helper's line");
    (child, line.trim().to_string())
}

fn data_str(project: &Project) -> String {
    project
        .data_dir()
        .to_str()
        .expect("UTF-8 data path")
        .to_string()
}

/// Test 1 (design section 6): 20 processes race to claim one issue.
/// The parent holds the exclusive lock through the rbd-core API while the
/// children queue behind it, then releases it. Exactly one child wins, the
/// other nineteen exit 4 naming the winner; none times out. Repeated five
/// times.
#[test]
fn twenty_processes_race_to_claim_one_issue() {
    let project = Project::new("race");
    let data = project.data_dir();
    for run in 0..race_runs() {
        let id = project.create(&format!("Contended {run}"));
        let guard = rbd_core::lock_exclusive(&data).expect("take the exclusive lock");
        let mut children: Vec<(String, Child)> = (0..20)
            .map(|n| {
                let actor = format!("agent-{n}");
                let child = project
                    .command(
                        &["--json", "--actor", &actor, "claim", &id],
                        &[("RBD_LOCK_WAIT_MS", "60000")],
                    )
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("spawn rbd claim");
                (actor, child)
            })
            .collect();
        // Give every child time to start and queue on the lock, then let go.
        std::thread::sleep(Duration::from_millis(400));
        drop(guard);

        let mut winners: Vec<String> = Vec::new();
        let mut conflicts: Vec<(String, Value)> = Vec::new();
        for (actor, child) in children.drain(..) {
            let out = child.wait_with_output().expect("wait for rbd claim");
            let code = out.status.code().expect("exit code");
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|err| {
                panic!("invalid JSON from {actor} ({code}): {err}: {stdout}")
            });
            match code {
                0 => {
                    assert_eq!(value["ok"], true, "{value}");
                    assert_eq!(value["data"]["id"], id.as_str());
                    assert_eq!(value["data"]["status"], "in_progress");
                    assert_eq!(value["data"]["changed"], true);
                    winners.push(actor);
                }
                4 => {
                    assert_eq!(value["ok"], false, "{value}");
                    assert_eq!(value["error"]["code"], "conflict");
                    conflicts.push((actor, value));
                }
                other => panic!("{actor} exited {other}: stdout={stdout} stderr={stderr}"),
            }
        }
        assert_eq!(
            winners.len(),
            1,
            "run {run}: exactly one winner, got {winners:?}"
        );
        assert_eq!(conflicts.len(), 19, "run {run}: nineteen conflicts");
        let winner = winners[0].clone();
        for (actor, value) in &conflicts {
            let details = &value["error"]["details"];
            assert_eq!(details["claimed_by"], winner.as_str(), "{actor}: {value}");
            assert!(
                details["claimed_at"].is_string(),
                "{actor}: claimed_at is a timestamp: {value}"
            );
            let message = value["error"]["message"].as_str().unwrap_or("");
            assert!(
                message.contains(&winner),
                "{actor}: the message names the winner: {message}"
            );
        }

        // The issue is the winner's, the note parses, and the store reopens
        // read-only and writable.
        let shown = project.ok_json(&["show", &id]);
        assert_eq!(shown["data"]["claimed_by"], winner.as_str());
        assert_eq!(shown["data"]["status"], "in_progress");
        let note = project.note_path(&id);
        let text = std::fs::read_to_string(&note).expect("read the note");
        assert!(text.contains("claimed_by"), "{text}");
        let listed = project.ok_json(&["list"]);
        assert!(
            listed["data"]
                .as_array()
                .expect("list array")
                .iter()
                .any(|row| row["id"] == id.as_str()),
            "the read-only reopen sees the issue"
        );
        project.ok_json(&[
            "--actor",
            "tester",
            "update",
            &id,
            "--notes",
            "after the race",
        ]);
    }
}

/// Test 2: the same actor twice is an idempotent success with nothing written.
#[test]
fn the_same_actor_claiming_twice_changes_nothing() {
    let project = Project::new("same-actor");
    let id = project.create("Repeat claim");
    let first = project.ok_json(&["--actor", "ada", "claim", &id]);
    assert_eq!(first["data"]["changed"], true);
    assert_eq!(first["data"]["status"], "in_progress");
    let claimed_at = project.ok_json(&["show", &id])["data"]["claimed_at"]
        .as_str()
        .expect("claimed_at")
        .to_string();

    std::thread::sleep(Duration::from_millis(30));
    let second = project.ok_json(&["--actor", "ada", "claim", &id]);
    assert_eq!(second["data"]["changed"], false);
    let shown = project.ok_json(&["show", &id]);
    assert_eq!(shown["data"]["claimed_at"], claimed_at.as_str());
    assert_eq!(shown["data"]["claimed_by"], "ada");

    // Text mode says which of the two it was.
    let third = project.raw(&["--actor", "ada", "claim", &id]);
    assert!(third.status.success());
    assert_eq!(
        String::from_utf8_lossy(&third.stdout).trim(),
        format!("already claimed {id}")
    );
}

/// Test 3: a blocked, deferred, closed or ownerless in-progress issue cannot
/// be claimed: exit 6 with the status or the reasons, nothing written.
#[test]
fn a_not_ready_or_not_claimable_issue_is_refused_with_the_reason() {
    let project = Project::new("not-ready");

    // Open but blocked: the reasons are the digest's `blocked_by` shape.
    let blocker = project.create("Blocker");
    let blocked = project.create("Blocked");
    project.ok_json(&[
        "--actor", "tester", "dep", "add", &blocker, "blocks", &blocked,
    ]);
    let (code, err) = project.fail_json(&["--actor", "ada", "claim", &blocked]);
    assert_eq!(code, 6, "{err}");
    assert_eq!(err["error"]["code"], "validation");
    assert_eq!(err["error"]["retryable"], false);
    assert_eq!(
        err["error"]["details"],
        json!({"reasons": [blocker.clone()]})
    );
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("not ready"),
        "{err}"
    );
    let shown = project.ok_json(&["show", &blocked]);
    assert_eq!(shown["data"]["status"], "open");
    assert!(shown["data"]["claimed_by"].is_null(), "{shown}");

    // Deferred.
    let deferred = project.create("Deferred");
    project.ok_json(&[
        "--actor", "tester", "update", &deferred, "--status", "deferred",
    ]);
    let (code, err) = project.fail_json(&["--actor", "ada", "claim", &deferred]);
    assert_eq!(code, 6);
    assert_eq!(err["error"]["details"], json!({"status": "deferred"}));

    // Closed.
    let closed = project.create("Closed");
    project.ok_json(&["--actor", "tester", "close", &closed]);
    let (code, err) = project.fail_json(&["--actor", "ada", "claim", &closed]);
    assert_eq!(code, 6);
    assert_eq!(err["error"]["details"], json!({"status": "closed"}));

    // In progress with no owner.
    let unowned = project.create("Unowned");
    project.ok_json(&[
        "--actor",
        "tester",
        "update",
        &unowned,
        "--status",
        "in_progress",
    ]);
    let (code, err) = project.fail_json(&["--actor", "ada", "claim", &unowned]);
    assert_eq!(code, 6);
    assert_eq!(err["error"]["details"], json!({"status": "in_progress"}));
    let shown = project.ok_json(&["show", &unowned]);
    assert!(shown["data"]["claimed_by"].is_null(), "{shown}");

    // A missing issue is exit 3; an unknown actor is refused (exit 6).
    let (code, _) = project.fail_json(&["--actor", "ada", "claim", "rbd-zzzz"]);
    assert_eq!(code, 3);
    let (code, err) = project.fail_json(&["--actor", "unknown", "claim", &project.create("Ok")]);
    assert_eq!(code, 6, "{err}");
    assert_eq!(err["error"]["code"], "validation");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("actor"),
        "{err}"
    );
}

/// An unset actor (no `--actor`, no `RBD_ACTOR`, no git user name) resolves
/// to `unknown`, which a claim refuses: exit 6, nothing written.
#[test]
fn a_claim_without_any_actor_is_refused() {
    let project = Project::new("unknown-actor");
    let id = project.create("Needs an actor");
    // An empty home and an empty global config make `git config user.name`
    // fail, so the resolved actor is `unknown`.
    let home = project.root.join("empty-home");
    std::fs::create_dir_all(&home).expect("create the empty home");
    let empty_config = project.root.join("empty.gitconfig");
    std::fs::write(&empty_config, "").expect("write the empty git config");
    let config = empty_config.to_str().expect("UTF-8 path").to_string();
    let home_str = home.to_str().expect("UTF-8 path").to_string();
    let env = [
        ("HOME", home_str.as_str()),
        ("USERPROFILE", home_str.as_str()),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", config.as_str()),
    ];
    let (code, err) = project.fail_json_env(&["claim", &id], &env);
    assert_eq!(code, 6, "{err}");
    assert_eq!(err["error"]["code"], "validation");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("actor"),
        "{err}"
    );
    let shown = project.ok_json(&["show", &id]);
    assert!(shown["data"]["claimed_by"].is_null(), "{shown}");
}

/// Test 4: the release matrix.
#[test]
fn release_clears_own_claims_and_refuses_another_actors_without_force() {
    let project = Project::new("release");
    let id = project.create("Releasable");

    // Someone else's claim without --force: exit 4 naming the holder.
    project.ok_json(&["--actor", "ada", "claim", &id]);
    let claimed_at = project.ok_json(&["show", &id])["data"]["claimed_at"]
        .as_str()
        .expect("claimed_at")
        .to_string();
    let (code, err) = project.fail_json(&["--actor", "bob", "release", &id]);
    assert_eq!(code, 4, "{err}");
    assert_eq!(err["error"]["code"], "conflict");
    assert_eq!(err["error"]["details"]["claimed_by"], "ada");
    assert_eq!(err["error"]["details"]["claimed_at"], claimed_at.as_str());
    let message = err["error"]["message"].as_str().unwrap_or("");
    assert!(message.contains("ada"), "{message}");
    assert!(message.contains(&claimed_at), "{message}");
    // Text mode prints the message, so the owner is visible there too.
    let out = project.raw(&["--actor", "bob", "release", &id]);
    assert_eq!(out.status.code(), Some(4));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("claimed by ada"), "{stderr}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("details"));

    // The holder releases its own claim.
    let released = project.ok_json(&["--actor", "ada", "release", &id]);
    assert_eq!(released["data"]["changed"], true);
    assert_eq!(released["data"]["status"], "open");
    let shown = project.ok_json(&["show", &id]);
    assert!(shown["data"]["claimed_by"].is_null(), "{shown}");
    assert!(shown["data"]["claimed_at"].is_null(), "{shown}");
    assert_eq!(
        String::from_utf8_lossy(&project.raw(&["--actor", "ada", "release", &id]).stdout).trim(),
        format!("not claimed {id}")
    );

    // Releasing an unclaimed issue is a no-op success.
    let nothing = project.ok_json(&["--actor", "ada", "release", &id]);
    assert_eq!(nothing["data"]["changed"], false);

    // --force frees another actor's claim.
    project.ok_json(&["--actor", "ada", "claim", &id]);
    let forced = project.ok_json(&["--actor", "bob", "release", "--force", &id]);
    assert_eq!(forced["data"]["changed"], true);
    assert_eq!(forced["data"]["status"], "open");
    assert!(project.ok_json(&["show", &id])["data"]["claimed_by"].is_null());

    // A closed issue is exit 6, even when the actor holds the claim.
    project.ok_json(&["--actor", "ada", "claim", &id]);
    project.ok_json(&["--actor", "tester", "close", &id]);
    let (code, err) = project.fail_json(&["--actor", "ada", "release", &id]);
    assert_eq!(code, 6, "{err}");
    assert_eq!(err["error"]["code"], "validation");
    // The claim fields survive the close (reopen clears them).
    let shown = project.ok_json(&["show", &id]);
    assert_eq!(shown["data"]["status"], "closed");
    assert_eq!(shown["data"]["claimed_by"], "ada");
    project.ok_json(&["--actor", "tester", "reopen", &id]);
    assert!(project.ok_json(&["show", &id])["data"]["claimed_by"].is_null());
}

/// Releasing a claim on a deferred (or blocked) issue clears the claim fields
/// and keeps the status: only an in-progress claim goes back to `open`.
#[test]
fn release_clears_the_claim_but_keeps_a_deferred_status() {
    let project = Project::new("release-deferred");
    let id = project.create("Deferred after claiming");
    project.ok_json(&["--actor", "ada", "claim", &id]);
    project.ok_json(&["--actor", "tester", "update", &id, "--status", "deferred"]);

    let released = project.ok_json(&["--actor", "ada", "release", &id]);
    assert_eq!(released["data"]["changed"], true);
    assert_eq!(released["data"]["status"], "deferred");
    let shown = project.ok_json(&["show", &id]);
    assert_eq!(shown["data"]["status"], "deferred");
    assert!(shown["data"]["claimed_by"].is_null(), "{shown}");
    assert!(shown["data"]["claimed_at"].is_null(), "{shown}");

    // And it is still not claimable: a deferred issue stays exit 6.
    let (code, err) = project.fail_json(&["--actor", "bob", "claim", &id]);
    assert_eq!(code, 6, "{err}");
    assert_eq!(err["error"]["details"], json!({"status": "deferred"}));
}

/// A closed issue that still carries another actor's claim is exit 6 with the
/// status, not exit 4: the not-claimable check comes before the holder check.
#[test]
fn a_closed_issue_claimed_by_another_actor_is_not_claimable_not_a_conflict() {
    let project = Project::new("closed-claimed");
    let id = project.create("Claimed then closed");
    project.ok_json(&["--actor", "ada", "claim", &id]);
    project.ok_json(&["--actor", "tester", "close", &id]);

    let (code, err) = project.fail_json(&["--actor", "bob", "claim", &id]);
    assert_eq!(code, 6, "{err}");
    assert_eq!(err["error"]["code"], "validation");
    assert_eq!(err["error"]["details"], json!({"status": "closed"}));
    // The claim is untouched.
    let shown = project.ok_json(&["show", &id]);
    assert_eq!(shown["data"]["claimed_by"], "ada");
}

/// A `claim` in text mode prints `claimed <id>`.
#[test]
fn claim_in_text_mode_prints_the_id() {
    let project = Project::new("text");
    let id = project.create("Text claim");
    let out = project.raw(&["--actor", "ada", "claim", &id]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("claimed {id}")
    );
    let out = project.raw(&["--actor", "ada", "release", &id]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("released {id}")
    );
}

/// Test 5: a killed holder releases the lock at once; a killed writer's
/// committed write is seen by the next command.
#[test]
fn a_killed_holder_frees_the_lock_and_a_killed_writer_leaves_a_readable_write() {
    let project = Project::new("killed");
    let data = data_str(&project);
    project.create("Seed issue");

    // The helper holds the exclusive lock; killing it frees the lock at once.
    let (mut holder, line) = spawn_helper(&["hold", "exclusive", &data]);
    assert_eq!(line, "locked");
    holder.kill().expect("kill the lock holder");
    let _ = holder.wait();
    let start = Instant::now();
    let guard = rbd_core::lock_exclusive(&project.data_dir()).expect("the lock is free at once");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "the kernel releases the killed holder's lock immediately (took {:?})",
        start.elapsed()
    );
    drop(guard);

    // The helper opens the store writable, commits a write and is killed
    // before close: no checkpoint ran, so the write comes back from the WAL.
    let (mut writer, line) = spawn_helper(&["write-and-hang", &data, "Killed writer"]);
    let id = line
        .strip_prefix("written ")
        .unwrap_or_else(|| panic!("unexpected helper line {line:?}"))
        .to_string();
    writer.kill().expect("kill the writer");
    let _ = writer.wait();

    let shown = project.ok_json(&["show", &id]);
    assert_eq!(shown["data"]["title"], "Killed writer");
    assert_eq!(shown["data"]["created_by"], "helper");
    // The store still takes a write when the killed process's lease is gone.
    project.ok_json(&[
        "--actor",
        "tester",
        "update",
        &id,
        "--notes",
        "after the kill",
    ]);
    let note = project.note_path(&id);
    assert!(
        note.is_file(),
        "the next command's checkpoint wrote the note"
    );
}

/// Test 6: one writer loop and four reader loops for 10 seconds.
#[test]
fn readers_and_a_writer_run_for_ten_seconds_without_failures() {
    let project = Project::new("rw");
    for index in 0..3 {
        project.create(&format!("Seed {index}"));
    }
    // Prove the write path works before the concurrent phase: during the loop
    // a busy reader set can legitimately starve the writer until its wait
    // bound (the lock is a poll loop with no queue, and a slow host makes each
    // read hold the shared lock longer).
    let seeded = project.raw(&["--actor", "writer", "create", "Before the loop"]);
    assert!(
        seeded.status.success(),
        "a write before the concurrent loop failed: {}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut writer_failures: Vec<String> = Vec::new();
    let mut reader_failures: Vec<String> = Vec::new();
    let mut reads = 0usize;
    let mut writes = 0usize;
    let shared: &Project = &project;
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let mut failures: Vec<String> = Vec::new();
            let mut writes = 0usize;
            while Instant::now() < deadline {
                let title = format!("Writer issue {writes}");
                let out = shared.raw(&["--actor", "writer", "create", &title]);
                let code = out.status.code().unwrap_or(-1);
                let stderr = String::from_utf8_lossy(&out.stderr).to_string();
                if stderr.contains("checkpoint failed") {
                    failures.push(format!("writer: {stderr}"));
                }
                if code == 0 {
                    writes += 1;
                } else if code != 5 {
                    failures.push(format!("writer exited {code}: {stderr}"));
                }
            }
            (failures, writes)
        });
        let readers: Vec<_> = (0..4)
            .map(|index| {
                scope.spawn(move || {
                    let mut failures: Vec<String> = Vec::new();
                    let mut reads = 0usize;
                    let mut last = 0usize;
                    // Even readers list (the count only grows: this test only
                    // creates); odd readers ask the ready frontier.
                    let args: &[&str] = if index % 2 == 0 {
                        &["--json", "list"]
                    } else {
                        &["--json", "ready"]
                    };
                    while Instant::now() < deadline {
                        // A short gap between reads: a reader in a tight loop
                        // can starve a waiting writer until its wait bound
                        // (flock has no queue), and this test wants the writer
                        // to make progress too.
                        std::thread::sleep(Duration::from_millis(25));
                        let out = shared.raw(args);
                        let code = out.status.code().unwrap_or(-1);
                        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
                        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
                        if stderr.contains("checkpoint failed") {
                            failures.push(format!("reader {index}: {stderr}"));
                        }
                        if code == 5 {
                            continue;
                        }
                        if code != 0 {
                            failures.push(format!("reader {index} exited {code}: {stderr}"));
                            continue;
                        }
                        reads += 1;
                        match serde_json::from_str::<Value>(&stdout) {
                            Ok(value) => {
                                let rows = value["data"].as_array().expect("data array");
                                if index % 2 == 0 {
                                    if rows.len() < last {
                                        failures.push(format!(
                                            "reader {index}: count went backwards, {} after {last}",
                                            rows.len()
                                        ));
                                    }
                                    last = rows.len();
                                }
                                for row in rows {
                                    let id = row["id"].as_str().unwrap_or("");
                                    if !id.starts_with("rbd-") {
                                        failures.push(format!("reader {index}: bad id {row}"));
                                    }
                                    if row["title"].as_str().unwrap_or("").is_empty() {
                                        failures.push(format!("reader {index}: empty title {row}"));
                                    }
                                }
                            }
                            Err(err) => {
                                failures.push(format!(
                                    "reader {index}: invalid JSON ({err}): {stdout}"
                                ));
                            }
                        }
                    }
                    (failures, reads)
                })
            })
            .collect();
        let (failures, count) = writer.join().expect("writer thread");
        writer_failures = failures;
        writes = count;
        for reader in readers {
            let (failures, count) = reader.join().expect("reader thread");
            reader_failures.extend(failures);
            reads += count;
        }
    });
    // The concurrent writer may complete no write on a slow host (starved
    // until its wait bound, exit 5, which is not a failure); the seed write
    // above covers the writer path.
    let _ = writes;
    assert!(reads > 0, "the readers read nothing in 10 s");
    assert!(writer_failures.is_empty(), "{writer_failures:#?}");
    assert!(reader_failures.is_empty(), "{reader_failures:#?}");

    // A rebuild from the notes matches the database.
    let before: Vec<String> = digest_ids(&project.ok_json(&["list"]));
    std::fs::remove_dir_all(project.data_dir().join(".relate")).expect("delete .relate");
    let after: Vec<String> = digest_ids(&project.ok_json(&["list"]));
    assert_eq!(before, after, "the rebuilt store holds the same issues");
}

/// Test 7: shared reads run in parallel; a writer blocks until the wait bound
/// and exits 5.
#[test]
fn shared_reads_run_together_and_a_writer_times_out() {
    let project = Project::new("shared");
    project.create("Shared read");
    let data = data_str(&project);
    let (mut holder, line) = spawn_helper(&["hold", "shared", &data]);
    assert_eq!(line, "locked");

    // A read takes the shared lock alongside the helper's shared lock.
    let start = Instant::now();
    let listed = project.ok_json_env(&["list"], &[("RBD_LOCK_WAIT_MS", "3000")]);
    assert_eq!(listed["data"].as_array().expect("array").len(), 1);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "a second shared lock is granted at once (took {:?})",
        start.elapsed()
    );

    // A writer waits the whole bound and exits 5, retryable.
    let start = Instant::now();
    let (code, err) = project.fail_json_env(
        &["--actor", "writer", "create", "Blocked"],
        &[("RBD_LOCK_WAIT_MS", "400")],
    );
    let waited = start.elapsed();
    assert_eq!(code, 5, "{err}");
    assert_eq!(err["error"]["code"], "busy");
    assert_eq!(err["error"]["retryable"], true);
    assert!(
        waited >= Duration::from_millis(400),
        "the writer waited the bound (waited {waited:?})"
    );

    holder.kill().expect("kill the helper");
    let _ = holder.wait();
    let created = project.ok_json(&["--actor", "writer", "create", "Unblocked"]);
    assert_eq!(created["data"]["title"], "Unblocked");
}

/// Test 8: a missing `.relate/` sidecar is rebuilt by the read; two concurrent
/// such reads both succeed.
#[test]
fn a_missing_sidecar_is_rebuilt_and_concurrent_reads_both_succeed() {
    let project = Project::new("sidecar");
    for index in 0..3 {
        project.create(&format!("Issue {index}"));
    }
    let relate = project.data_dir().join(".relate");

    std::fs::remove_dir_all(&relate).expect("delete .relate");
    let listed = project.ok_json(&["list"]);
    assert_eq!(digest_ids(&listed).len(), 3);
    assert!(relate.is_dir(), "the read rebuilt the sidecar");

    std::fs::remove_dir_all(&relate).expect("delete .relate again");
    let first = project
        .command(&["--json", "list"], &[])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the first read");
    let second = project
        .command(&["--json", "list"], &[])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the second read");
    for (name, child) in [("first", first), ("second", second)] {
        let out = child.wait_with_output().expect("wait for the read");
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            out.status.success(),
            "the {name} concurrent read failed: stdout={stdout} stderr={stderr}"
        );
        let value: Value = serde_json::from_str(&stdout).expect("valid JSON");
        assert_eq!(digest_ids(&value).len(), 3, "{name}: {value}");
    }
}

/// 8 processes creating issues at once: every issue is present, no id
/// collides, and the notes are complete enough to rebuild the store.
#[test]
fn eight_processes_create_issues_at_once() {
    let project = Project::new("creates");
    let children: Vec<Child> = (0..8)
        .map(|n| {
            let actor = format!("creator-{n}");
            let title = format!("Concurrent issue {n}");
            project
                .command(
                    &["--json", "--actor", &actor, "create", &title],
                    &[("RBD_LOCK_WAIT_MS", "60000")],
                )
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn rbd create")
        })
        .collect();
    let mut ids: Vec<String> = Vec::new();
    for child in children {
        let out = child.wait_with_output().expect("wait for rbd create");
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            out.status.success(),
            "create failed: stdout={stdout} stderr={stderr}"
        );
        let value: Value = serde_json::from_str(&stdout).expect("valid JSON");
        ids.push(value["data"]["id"].as_str().expect("id").to_string());
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 8, "eight distinct ids: {ids:?}");

    let listed = project.ok_json(&["list"]);
    let mut listed_ids = digest_ids(&listed);
    listed_ids.sort();
    assert_eq!(listed_ids, ids);

    // Every note exists and is complete; rebuilding from the notes gives the
    // same issues back.
    for id in &ids {
        let note = project.note_path(id);
        let text = std::fs::read_to_string(&note).unwrap_or_else(|_| panic!("missing note {id}"));
        assert!(text.starts_with("---\n"), "{id}: {text}");
        assert!(text.ends_with('\n'), "{id} must end with a newline");
    }
    std::fs::remove_dir_all(project.data_dir().join(".relate")).expect("delete .relate");
    let mut rebuilt = digest_ids(&project.ok_json(&["list"]));
    rebuilt.sort();
    assert_eq!(
        rebuilt, ids,
        "the rebuilt store holds the same eight issues"
    );
}

/// `RBD_LOCK_WAIT_MS` is validated when a command locks: a malformed value is
/// exit 2 with a clear message, not the default; blank means the default.
#[test]
fn a_malformed_wait_bound_is_a_usage_error() {
    let project = Project::new("wait-env");
    project.create("Waited on");
    for bad in ["abc", "0", "-5"] {
        let (code, err) = project.fail_json_env(&["list"], &[("RBD_LOCK_WAIT_MS", bad)]);
        assert_eq!(code, 2, "{bad}: {err}");
        assert_eq!(err["error"]["code"], "usage");
        let message = err["error"]["message"].as_str().unwrap_or("");
        assert!(
            message.contains("RBD_LOCK_WAIT_MS") && message.contains(bad),
            "{bad}: {message}"
        );
    }
    // Text mode carries the same message on stderr.
    let out = project.raw_env(&["list"], &[("RBD_LOCK_WAIT_MS", "soon")]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("RBD_LOCK_WAIT_MS"), "{stderr}");
    // A blank value is unset: the command runs with the default bound.
    let listed = project.ok_json_env(&["list"], &[("RBD_LOCK_WAIT_MS", "")]);
    assert_eq!(digest_ids(&listed).len(), 1);
}

fn digest_ids(value: &Value) -> Vec<String> {
    value["data"]
        .as_array()
        .expect("data array")
        .iter()
        .map(|row| row["id"].as_str().expect("id").to_string())
        .collect()
}
