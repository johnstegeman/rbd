// The commit string printed by `rbd --version`.
//
// This file is both a module of the CLI test build and `include!`d by
// `build.rs`, so it must not use crate-internal paths.

use std::path::Path;
use std::process::Command;

/// The commit for a build: the override when given, else the short commit of
/// `dir`, else `"unknown"`.
pub fn resolve_with(dir: &Path, override_value: Option<&str>) -> String {
    if let Some(value) = override_value.filter(|v| !v.is_empty()) {
        return value.to_string();
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--short", "HEAD"])
        .output();
    match output {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                "unknown".to_string()
            } else {
                trimmed.to_string()
            }
        }
        _ => "unknown".to_string(),
    }
}

/// Resolve from `RBD_GIT_COMMIT`, else from the git checkout at `dir`.
/// Called by `build.rs`; the CLI compiles this module only for tests.
pub fn resolve(dir: &Path) -> String {
    resolve_with(dir, std::env::var("RBD_GIT_COMMIT").ok().as_deref())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use super::*;

    /// `RBD_GIT_COMMIT` is process-wide, so every test in this module takes this lock:
    /// one test sets the variable while the others read the repository or the environment.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn lock_env() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn override_wins() {
        let _guard = lock_env();
        assert_eq!(resolve_with(Path::new("."), Some("abc1234")), "abc1234");
    }

    #[test]
    fn empty_override_is_ignored() {
        let _guard = lock_env();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let got = resolve_with(root, Some(""));
        assert!(
            got == "unknown" || (got.len() >= 7 && got.chars().all(|c| c.is_ascii_hexdigit())),
            "got {got:?}"
        );
    }

    #[test]
    fn unknown_without_git() {
        let _guard = lock_env();
        let dir = std::env::temp_dir().join(format!("rbd-commit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(resolve_with(&dir, None), "unknown");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_honours_the_env_override() {
        let _guard = lock_env();
        let previous = std::env::var_os("RBD_GIT_COMMIT");
        std::env::set_var("RBD_GIT_COMMIT", "feed123");
        let got = resolve(Path::new("."));
        match previous {
            Some(value) => std::env::set_var("RBD_GIT_COMMIT", value),
            None => std::env::remove_var("RBD_GIT_COMMIT"),
        }
        assert_eq!(got, "feed123");
    }

    #[test]
    fn reads_the_repo_commit() {
        let _guard = lock_env();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let got = resolve_with(root, None);
        assert!(
            got == "unknown" || (got.len() >= 7 && got.chars().all(|c| c.is_ascii_hexdigit())),
            "got {got:?}"
        );
    }
}
