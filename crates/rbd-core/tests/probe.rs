//! `GitCliProbe` and the canonical path helpers (D1, D3). Every fixture is a
//! fresh temporary directory; child processes have routing variables scrubbed
//! and `HOME` set to the fixture home.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};

use rbd_core::{canonicalize, path_eq, GitCliProbe, GitProbe};

/// Process env is global: serialise the tests so a hostile-routing-variable
/// window in one test cannot overlap another test's git child.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

struct Fixture {
    root: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Fixture {
        let base = std::env::temp_dir()
            .canonicalize()
            .expect("canonical temp dir");
        let root = base.join(format!("rbd-probe-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("create fixture home");
        Fixture { root, home }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// Run git in `dir` with every inherited `GIT_*` variable removed and
    /// `HOME`/`USERPROFILE` pointed at the fixture home.
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir).args(args);
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if name.to_ascii_uppercase().starts_with("GIT_") {
                cmd.env_remove(&key);
            }
        }
        cmd.env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "rbd test")
            .env("GIT_AUTHOR_EMAIL", "rbd-test@localhost")
            .env("GIT_COMMITTER_NAME", "rbd test")
            .env("GIT_COMMITTER_EMAIL", "rbd-test@localhost");
        let output = cmd.output().expect("spawn git");
        assert!(
            output.status.success(),
            "git {args:?} in {} failed: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Create an ordinary repository at `<root>/<name>` with one commit.
    fn init_repo(&self, name: &str, branch: &str) -> PathBuf {
        let dir = self.path(name);
        std::fs::create_dir_all(&dir).expect("create repo dir");
        self.git(&dir, &["init", "-q", "-b", branch]);
        self.git(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
        dir
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Set routing variables for the lifetime of one call and restore them after.
struct EnvGuard {
    saved: Vec<(OsString, Option<OsString>)>,
}

impl EnvGuard {
    fn set(vars: &[(&str, PathBuf)]) -> EnvGuard {
        let saved = vars
            .iter()
            .map(|(key, value)| {
                let key = OsString::from(key);
                let previous = std::env::var_os(&key);
                std::env::set_var(&key, value);
                (key, previous)
            })
            .collect();
        EnvGuard { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, previous) in &self.saved {
            match previous {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

fn as_str(path: &Path) -> &str {
    path.to_str().expect("fixture path is UTF-8")
}

#[test]
fn probe_ordinary_repo_returns_git_dir_common_dir_and_toplevel() {
    let _guard = lock();
    let fixture = Fixture::new("ordinary");
    let a = fixture.init_repo("A", "main");

    let info = GitCliProbe
        .probe(&a)
        .expect("probe answers in an ordinary repo");

    assert!(!info.is_bare);
    assert_eq!(info.git_dir, canonicalize(&a.join(".git")));
    assert_eq!(info.common_dir, canonicalize(&a.join(".git")));
    assert_eq!(info.toplevel, Some(canonicalize(&a)));
}

#[test]
fn probe_linked_worktree_differs_in_git_dir_not_common_dir() {
    let _guard = lock();
    let fixture = Fixture::new("worktree");
    let a = fixture.init_repo("A", "main");
    let wt = fixture.path("wt");
    fixture.git(&a, &["worktree", "add", "-q", "--detach", as_str(&wt)]);

    let info = GitCliProbe
        .probe(&wt)
        .expect("probe answers in a linked worktree");

    assert!(!info.is_bare);
    assert_ne!(info.git_dir, info.common_dir);
    assert_eq!(info.common_dir, canonicalize(&a.join(".git")));
    assert_eq!(info.toplevel, Some(canonicalize(&wt)));
}

#[test]
fn probe_bare_container_reports_bare_no_toplevel() {
    let _guard = lock();
    let fixture = Fixture::new("container");
    let b = fixture.init_repo("B", "main");
    fixture.git(&b, &["config", "core.bare", "true"]);

    let info = GitCliProbe
        .probe(&b)
        .expect("probe answers in a bare container");

    assert!(info.is_bare);
    assert_eq!(info.toplevel, None);
    assert_eq!(info.common_dir, canonicalize(&b.join(".git")));
}

#[test]
fn probe_true_bare_repository() {
    let _guard = lock();
    let fixture = Fixture::new("bare");
    let source = fixture.init_repo("src", "main");
    let bare = fixture.path("C.git");
    fixture.git(
        &fixture.root,
        &["clone", "-q", "--bare", as_str(&source), as_str(&bare)],
    );

    let info = GitCliProbe
        .probe(&bare)
        .expect("probe answers in a true bare repository");

    assert!(info.is_bare);
    assert_eq!(info.toplevel, None);
    assert_eq!(info.git_dir, canonicalize(&bare));
    assert_eq!(info.common_dir, canonicalize(&bare));
}

#[test]
fn probe_outside_any_repo_is_none() {
    let _guard = lock();
    let fixture = Fixture::new("outside");
    let plain = fixture.path("X");
    std::fs::create_dir_all(&plain).expect("create plain dir");

    assert_eq!(GitCliProbe.probe(&plain), None);
}

#[test]
fn inherited_routing_variables_are_scrubbed() {
    let _guard = lock();
    let fixture = Fixture::new("env");
    let a = fixture.init_repo("A", "main");

    let hostile_git = fixture.path("hostile.git");
    fixture.git(
        &fixture.root,
        &["init", "-q", "--bare", as_str(&hostile_git)],
    );
    let hostile_config = fixture.path("hostile.gitconfig");
    std::fs::write(&hostile_config, "[core]\n\tbare = true\n").expect("write hostile config");

    let _env = EnvGuard::set(&[
        ("GIT_DIR", hostile_git.clone()),
        ("GIT_COMMON_DIR", hostile_git.clone()),
        ("GIT_CEILING_DIRECTORIES", a.clone()),
        ("GIT_CONFIG_GLOBAL", hostile_config.clone()),
    ]);

    let info = GitCliProbe
        .probe(&a)
        .expect("probe still answers A's own repo");

    assert!(!info.is_bare);
    assert_eq!(info.git_dir, canonicalize(&a.join(".git")));
    assert_eq!(info.common_dir, canonicalize(&a.join(".git")));
    assert_eq!(info.toplevel, Some(canonicalize(&a)));
}

#[test]
fn canonicalize_resolves_dot_dot_and_missing_paths() {
    let _guard = lock();
    let fixture = Fixture::new("canon");
    let nested = fixture.path("a/b");
    std::fs::create_dir_all(&nested).expect("create nested dirs");

    assert_eq!(
        canonicalize(&fixture.path("a/b/../b/.")),
        canonicalize(&nested)
    );
    // A missing leaf keeps the lexically cleaned absolute path, even when the
    // path that names it contains `..`.
    assert_eq!(
        canonicalize(&fixture.path("a/b/missing/../leaf")),
        canonicalize(&fixture.path("a")).join("b/leaf")
    );
    assert_eq!(
        canonicalize(&fixture.path("a/./b/../../missing")),
        fixture.path("missing")
    );
    // Relative paths are absolutised against the current directory.
    assert!(canonicalize(Path::new(".")).is_absolute());
}

#[test]
fn path_eq_is_case_insensitive_only_on_windows_and_macos() {
    let _guard = lock();
    let upper = Path::new("/Work/Repo");
    let lower = Path::new("/work/repo");

    assert!(path_eq(upper, upper));
    assert!(path_eq(upper, Path::new("/Work/Repo")));

    #[cfg(any(windows, target_os = "macos"))]
    assert!(path_eq(upper, lower));
    #[cfg(not(any(windows, target_os = "macos")))]
    assert!(!path_eq(upper, lower));
}

#[test]
fn a_ceiling_directory_does_not_hide_an_ancestor_repo() {
    let _guard = lock();
    let fixture = Fixture::new("ceiling");
    let a = fixture.init_repo("A", "main");
    let sub = a.join("sub");
    std::fs::create_dir_all(&sub).expect("create sub dir");

    // With GIT_CEILING_DIRECTORIES at `A`, an unscrubbed git would stop at `A`
    // and report no repository from `A/sub`; the scrub must remove it.
    let _env = EnvGuard::set(&[("GIT_CEILING_DIRECTORIES", a.clone())]);

    let info = GitCliProbe
        .probe(&sub)
        .expect("probe from A/sub still finds A's repo");

    assert!(!info.is_bare);
    assert_eq!(info.git_dir, canonicalize(&a.join(".git")));
    assert_eq!(info.common_dir, canonicalize(&a.join(".git")));
    assert_eq!(info.toplevel, Some(canonicalize(&a)));
}

#[test]
fn canonicalize_strips_a_windows_verbatim_prefix() {
    let _guard = lock();
    let fixture = Fixture::new("verbatim");
    let nested = fixture.path("a/b");
    std::fs::create_dir_all(&nested).expect("create nested dirs");

    for path in [&nested, &fixture.path("a/b/missing")] {
        let resolved = canonicalize(path);
        assert!(
            !resolved.to_string_lossy().starts_with(r"\\?\"),
            "canonicalize must strip the Windows verbatim prefix, got {}",
            resolved.display()
        );
    }
}
