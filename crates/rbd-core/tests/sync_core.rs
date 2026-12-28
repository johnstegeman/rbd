//! `rbd sync` core: the state machine of `docs/design/sync.md` section 3,
//! phases A to D, against real git repositories in temporary directories.
//!
//! The two scenarios the task names are `sync_without_a_remote_is_a_usage_error`
//! and `first_sync_publishes_the_orphan_branch_and_sets_upstream_tracking`.
//! The rest cover the other acceptance lines: the phase A commit, the phase C
//! merge and its skip, an unmerged path stopping the merge with git's state
//! untouched, a merge resumed from `MERGE_HEAD`, a rejected push becoming a
//! conflict after one retry, and an unreachable remote keeping the local
//! commit.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use rbd_core::{
    create_issue, init_store, sync_store, with_store_write, Error, InitOptions, NewIssue, Result,
    SyncOptions, SyncOutcome,
};

const ACTOR: &str = "ada";
const REMOTE: &str = "origin";

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Fixture {
        let base = std::env::temp_dir()
            .canonicalize()
            .expect("canonicalize the temp dir");
        let root = base.join(format!(
            "rbd-sync-core-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("create the fixture home");
        Fixture { root, home }
    }

    fn dir(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// git in the fixture, isolated from the developer's git environment.
    fn git_command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir).args(args);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                cmd.env_remove(&key);
            }
        }
        cmd.env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@localhost")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@localhost");
        cmd
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.git_command(dir, args).output().expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} in {} failed: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn git_output(&self, dir: &Path, args: &[&str]) -> Output {
        self.git_command(dir, args).output().expect("run git")
    }

    /// A bare remote with no branches: `init` keeps the orphan branch and a
    /// first sync publishes it.
    fn bare_remote(&self, rel: &str) -> PathBuf {
        let path = self.dir(rel);
        std::fs::create_dir_all(&path).expect("create the bare remote directory");
        self.git(&path, &["init", "--bare", "-q"]);
        path
    }

    /// A non-bare repository whose checked-out branch is `rbd-data`: git
    /// refuses pushes to a checked-out branch, which makes a rejected push
    /// deterministic without a helper process.
    fn checked_out_remote(&self, rel: &str) -> PathBuf {
        let path = self.dir(rel);
        std::fs::create_dir_all(&path).expect("create the remote directory");
        self.git(&path, &["init", "-q", "-b", "rbd-data"]);
        std::fs::write(path.join("README.md"), "remote\n").expect("write the remote file");
        self.git(&path, &["add", "-A"]);
        self.git(&path, &["commit", "-q", "-m", "root"]);
        path
    }

    /// An initialized store at `<root>/<project>/.rbd`, with or without a
    /// remote.
    fn init(&self, project: &str, remote: Option<&Path>) -> Store {
        let cwd = self.dir(project);
        std::fs::create_dir_all(&cwd).expect("create the project directory");
        let outcome = init_store(&InitOptions {
            cwd,
            dir_flag: None,
            env_dir: None,
            prefix: Some("rbd".to_string()),
            remote: remote.map(|path| path.to_string_lossy().into_owned()),
            local: remote.is_none(),
        })
        .expect("init the store");
        Store {
            store: outcome.store,
            data: outcome.data,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct Store {
    store: PathBuf,
    data: PathBuf,
}

impl Store {
    fn with_remote(&self, remote: Option<&str>) -> SyncOptions {
        SyncOptions {
            store: self.store.clone(),
            data: self.data.clone(),
            remote: remote.map(str::to_string),
            actor: ACTOR.to_string(),
        }
    }

    fn sync(&self) -> Result<SyncOutcome> {
        sync_store(&self.with_remote(Some(REMOTE)))
    }

    /// Create one issue through the real store write path (it leaves the note
    /// uncommitted in `data/`, like any command).
    fn create(&self, title: &str) -> String {
        let now = rbd_core::now_rfc3339_millis();
        with_store_write(&self.data, |conn| {
            create_issue(
                conn,
                &NewIssue {
                    title: title.to_string(),
                    ..Default::default()
                },
                "rbd",
                ACTOR,
                &now,
            )
        })
        .expect("create the issue")
        .id
    }

    fn head(&self, f: &Fixture) -> String {
        f.git(&self.data, &["rev-parse", "HEAD"])
    }

    fn subject(&self, f: &Fixture) -> String {
        f.git(&self.data, &["log", "-1", "--format=%s"])
    }

    fn commit_count(&self, f: &Fixture) -> u32 {
        f.git(&self.data, &["rev-list", "--count", "HEAD"])
            .parse()
            .expect("commit count is a number")
    }

    fn status(&self, f: &Fixture) -> String {
        f.git(&self.data, &["status", "--porcelain"])
    }
}

/// Replace the ontology file's first line, leaving the rest untouched.
fn edit_ontology(store: &Store, first_line: &str) {
    let path = store.data.join("ontology.yaml");
    let text = std::fs::read_to_string(&path).expect("read ontology.yaml");
    let mut lines: Vec<&str> = text.lines().collect();
    lines[0] = first_line;
    let mut out = lines.join("\n");
    out.push('\n');
    std::fs::write(&path, out).expect("write ontology.yaml");
}

#[test]
fn sync_without_a_remote_is_a_usage_error() {
    let f = Fixture::new("no-remote");
    let store = f.init("project", None);
    store.create("An issue");
    let head_before = store.head(&f);
    let commits_before = store.commit_count(&f);

    let err = sync_store(&store.with_remote(None)).unwrap_err();
    match &err {
        Error::Usage(message) => {
            assert_eq!(message, "sync is unavailable (no remote configured)");
        }
        other => panic!("expected Error::Usage, got {other:?}"),
    }
    assert_eq!(err.exit_code(), 2);
    assert_eq!(store.head(&f), head_before, "nothing was committed");
    assert_eq!(store.commit_count(&f), commits_before);
    assert!(
        store.status(&f).contains("Issue/"),
        "the uncommitted note is still there: {:?}",
        store.status(&f)
    );
}

#[test]
fn first_sync_publishes_the_orphan_branch_and_sets_upstream_tracking() {
    let f = Fixture::new("first");
    let remote = f.bare_remote("remote.git");
    let store = f.init("project", Some(&remote));
    store.create("First issue");

    let outcome = store.sync().expect("first sync succeeds");
    assert_eq!(
        outcome,
        SyncOutcome {
            added: 1,
            changed: 0,
            removed: 0,
            merged: 0,
            fixes: 0,
            pushed: true,
        }
    );

    let local_tip = store.head(&f);
    let remote_tip = f.git(&remote, &["rev-parse", "refs/heads/rbd-data"]);
    assert_eq!(remote_tip, local_tip);
    assert_eq!(
        f.git(
            &store.data,
            &["rev-parse", "--abbrev-ref", "rbd-data@{upstream}"]
        ),
        "origin/rbd-data"
    );
    assert_eq!(store.status(&f), "", "the data work tree is clean");
    assert!(
        store.subject(&f).starts_with(&format!("rbd: {ACTOR} ")),
        "commit subject: {:?}",
        store.subject(&f)
    );
}

#[test]
fn phase_a_commits_a_dirty_store_and_a_synced_one_reports_not_pushed() {
    let f = Fixture::new("dirty");
    let remote = f.bare_remote("remote.git");
    let store = f.init("project", Some(&remote));

    store.create("First issue");
    let first = store.sync().expect("first sync");
    assert_eq!(first.added, 1);
    assert!(first.pushed);

    // A command wrote a note while no sync was running: phase A commits it.
    store.create("Second issue");
    let second = store.sync().expect("second sync");
    assert_eq!(
        second,
        SyncOutcome {
            added: 1,
            changed: 0,
            removed: 0,
            merged: 0,
            fixes: 0,
            pushed: true,
        }
    );
    assert!(
        store.subject(&f).starts_with(&format!("rbd: {ACTOR} ")),
        "commit subject: {:?}",
        store.subject(&f)
    );
    assert_eq!(store.status(&f), "");

    // Nothing new and the remote already at HEAD: nothing to push.
    let third = store.sync().expect("a sync with nothing to do");
    assert_eq!(
        third,
        SyncOutcome {
            added: 0,
            changed: 0,
            removed: 0,
            merged: 0,
            fixes: 0,
            pushed: false,
        }
    );
    assert_eq!(store.status(&f), "");
}

#[test]
fn phase_c_merges_the_remote_branch_and_commits_the_merge() {
    let f = Fixture::new("merge");
    let remote = f.bare_remote("remote.git");

    let a = f.init("a", Some(&remote));
    a.create("First issue");
    assert!(a.sync().expect("a's first sync").pushed);

    let b = f.init("b", Some(&remote));
    b.create("Second issue");
    assert!(b.sync().expect("b's sync").pushed);
    let b_tip = b.head(&f);

    // A commits a note of its own, then merges B's commit in phase C.
    a.create("Third issue");
    let outcome = a.sync().expect("a merges b's work");
    assert_eq!(
        outcome,
        SyncOutcome {
            added: 2,
            changed: 0,
            removed: 0,
            merged: 0,
            fixes: 0,
            pushed: true,
        }
    );

    let subject = a.subject(&f);
    assert!(
        subject.starts_with(&format!("rbd: merge {ACTOR} ")),
        "commit subject: {subject:?}"
    );
    let line = f.git(&a.data, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    let parents: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(parents.len(), 3, "a two-parent merge commit: {line:?}");
    assert_eq!(parents[2], b_tip);
    assert_eq!(
        f.git(&remote, &["rev-parse", "refs/heads/rbd-data"]),
        a.head(&f)
    );
    assert_eq!(a.status(&f), "");

    // B catches up by fast-forward; both clones end at the same commit.
    let b_outcome = b.sync().expect("b catches up");
    assert_eq!(
        b_outcome,
        SyncOutcome {
            added: 1,
            changed: 0,
            removed: 0,
            merged: 0,
            fixes: 0,
            pushed: false,
        }
    );
    assert_eq!(b.head(&f), a.head(&f));
    assert_eq!(b.status(&f), "");
}

#[test]
fn an_unmerged_path_stops_sync_with_a_validation_error_and_leaves_git_alone() {
    let f = Fixture::new("unmerged");
    let remote = f.bare_remote("remote.git");

    let a = f.init("a", Some(&remote));
    a.create("First issue");
    a.sync().expect("a's first sync");

    let b = f.init("b", Some(&remote));
    edit_ontology(&b, "# rbd-ontology: 2");
    b.sync().expect("b pushes its ontology change");

    edit_ontology(&a, "# rbd-ontology: 3");
    let err = a.sync().unwrap_err();
    assert_eq!(err.code(), "validation");
    assert_eq!(err.exit_code(), 6);
    assert!(
        err.message().contains("ontology.yaml"),
        "message: {}",
        err.message()
    );

    // git's state is untouched: the merge is still in progress, path unmerged.
    let merge_head = f.git_output(&a.data, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]);
    assert!(merge_head.status.success(), "MERGE_HEAD remains");
    assert_eq!(
        f.git(&a.data, &["diff", "--name-only", "--diff-filter=U"]),
        "ontology.yaml"
    );
}

#[test]
fn a_merge_in_progress_resumes_phase_c_and_finishes_the_merge_commit() {
    let f = Fixture::new("resume");
    let remote = f.bare_remote("remote.git");

    let a = f.init("a", Some(&remote));
    a.create("First issue");
    a.sync().expect("a's first sync");

    let b = f.init("b", Some(&remote));
    b.create("Second issue");
    b.sync().expect("b's sync");
    let b_tip = b.head(&f);
    // A commits a note of its own (as a command would, committed locally by
    // hand here), so merging B's commit needs a real merge commit.
    a.create("Third issue");
    f.git(&a.data, &["add", "-A"]);
    f.git(&a.data, &["commit", "-q", "-m", "a local change"]);

    // Leave A's data repository mid-merge: MERGE_HEAD exists, no unmerged path.
    let refspec = format!("+refs/heads/rbd-data:refs/remotes/{REMOTE}/rbd-data");
    f.git(&a.data, &["fetch", REMOTE, &refspec]);
    f.git(
        &a.data,
        &[
            "merge",
            "--no-commit",
            "-X",
            "rename-threshold=100%",
            "refs/remotes/origin/rbd-data",
        ],
    );
    let merge_head = f.git_output(&a.data, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]);
    assert!(merge_head.status.success(), "the fixture is mid-merge");

    let outcome = a.sync().expect("sync resumes at phase C");
    assert_eq!(
        outcome,
        SyncOutcome {
            added: 1,
            changed: 0,
            removed: 0,
            merged: 0,
            fixes: 0,
            pushed: true,
        }
    );
    let subject = a.subject(&f);
    assert!(
        subject.starts_with(&format!("rbd: merge {ACTOR} ")),
        "commit subject: {subject:?}"
    );
    let line = f.git(&a.data, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    let parents: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(parents.len(), 3, "a two-parent merge commit: {line:?}");
    assert_eq!(parents[2], b_tip);
    assert_eq!(
        f.git(&remote, &["rev-parse", "refs/heads/rbd-data"]),
        a.head(&f)
    );
    assert_eq!(a.status(&f), "");
}

#[test]
fn a_rejected_push_is_a_conflict_after_one_retry() {
    let f = Fixture::new("rejected");
    let remote = f.checked_out_remote("remote");
    let store = f.init("project", Some(&remote));
    store.create("An issue");

    let err = store.sync().unwrap_err();
    match &err {
        Error::Conflict(message) => {
            assert_eq!(message, "remote moved twice; run sync again");
        }
        other => panic!("expected Error::Conflict, got {other:?}"),
    }
    assert_eq!(err.exit_code(), 4);
    // The phase A commit is intact even though the push never landed.
    assert!(
        store.subject(&f).starts_with(&format!("rbd: {ACTOR} ")),
        "commit subject: {:?}",
        store.subject(&f)
    );
    assert_eq!(store.status(&f), "");
}

#[test]
fn an_unreachable_remote_is_a_retryable_error_and_keeps_the_local_commit() {
    let f = Fixture::new("unreachable");
    let remote = f.bare_remote("remote.git");
    let store = f.init("project", Some(&remote));
    let missing = f.dir("missing.git");
    f.git(
        &store.data,
        &[
            "config",
            "remote.origin.url",
            missing.to_str().expect("utf-8 temp path"),
        ],
    );
    let id = store.create("An issue");

    let err = store.sync().unwrap_err();
    assert_eq!(err.code(), "remote_unavailable");
    assert_eq!(err.exit_code(), 7);
    assert!(err.retryable());
    assert!(!err.message().contains("sync is unavailable"));

    // Phase A committed the note before the unreachable fetch.
    assert!(
        store.subject(&f).starts_with(&format!("rbd: {ACTOR} ")),
        "commit subject: {:?}",
        store.subject(&f)
    );
    let changed = f.git(&store.data, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(
        changed.contains(&format!("Issue/{id}.md")),
        "changed files: {changed:?}"
    );
    let remote_branch = f.git_output(&remote, &["rev-parse", "--verify", "refs/heads/rbd-data"]);
    assert!(
        !remote_branch.status.success(),
        "the remote was never pushed"
    );
}
