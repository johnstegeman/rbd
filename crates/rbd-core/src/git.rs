//! Git subprocess helpers (D1): every `git` child has the routing environment
//! scrubbed, so a stray `GIT_DIR`, `GIT_COMMON_DIR`, `GIT_CEILING_DIRECTORIES`
//! or `GIT_CONFIG_GLOBAL` cannot redirect what rbd sees.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

/// The git routing variables, taken from bd's `gitenv.ScrubRouting` (D1).
/// `GIT_CONFIG*` is covered by prefix in [`is_routing_key`].
const ROUTING_KEYS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_EXEC_PATH",
    "GIT_GRAFT_FILE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_NAMESPACE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_QUARANTINE_PATH",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_SUPER_PREFIX",
    "GIT_TEMPLATE_DIR",
    "GIT_WORK_TREE",
];

/// True when `key` is a git routing variable that must not reach a git
/// child: any key in [`ROUTING_KEYS`], plus any key starting with
/// `GIT_CONFIG`. Case-insensitive on Windows, where environment names are.
pub(crate) fn is_routing_key(key: &str) -> bool {
    if cfg!(windows) {
        let normalized = key.to_ascii_uppercase();
        normalized.starts_with("GIT_CONFIG") || ROUTING_KEYS.contains(&normalized.as_str())
    } else {
        key.starts_with("GIT_CONFIG") || ROUTING_KEYS.contains(&key)
    }
}

/// Remove every routing variable inherited from this process from `cmd`'s
/// environment.
pub(crate) fn scrub_routing_env(cmd: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if is_routing_key(&key.to_string_lossy()) {
            cmd.env_remove(key);
        }
    }
}

/// A `git` command run in `dir` with the routing environment scrubbed.
pub(crate) fn git_command<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir);
    cmd.args(args);
    scrub_routing_env(&mut cmd);
    cmd
}

/// Run git in `dir` and return its trimmed stdout on a zero exit; on any
/// failure return an error carrying git's trimmed stderr (or a short
/// description when stderr is empty or git could not be spawned).
pub(crate) fn git_stdout<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<String, String> {
    let output = git_command(dir, args)
        .output()
        .map_err(|err| format!("cannot run git in {}: {err}", dir.display()))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        Err(format!("git failed with {}", output.status))
    } else {
        Err(stderr)
    }
}

/// Like [`git_stdout`], but `None` on a non-zero exit or a spawn failure.
pub(crate) fn git_stdout_allow_failure<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Option<String> {
    git_stdout(dir, args).ok()
}

#[cfg(test)]
mod tests {
    use super::is_routing_key;

    #[test]
    fn routing_keys_match_the_bd_list_and_config_prefix() {
        for key in [
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_CEILING_DIRECTORIES",
            "GIT_COMMON_DIR",
            "GIT_DIR",
            "GIT_DISCOVERY_ACROSS_FILESYSTEM",
            "GIT_EXEC_PATH",
            "GIT_GRAFT_FILE",
            "GIT_IMPLICIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_INTERNAL_SUPER_PREFIX",
            "GIT_NAMESPACE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_PREFIX",
            "GIT_QUARANTINE_PATH",
            "GIT_REPLACE_REF_BASE",
            "GIT_SHALLOW_FILE",
            "GIT_SUPER_PREFIX",
            "GIT_TEMPLATE_DIR",
            "GIT_WORK_TREE",
            "GIT_CONFIG",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_CONFIG_COUNT",
        ] {
            assert!(is_routing_key(key), "{key} must be scrubbed");
        }
    }

    #[test]
    fn ordinary_git_variables_are_not_routing_keys() {
        assert!(!is_routing_key("GIT_OPTIONAL_LOCKS"));
        assert!(!is_routing_key("GIT_AUTHOR_NAME"));
        assert!(!is_routing_key("PATH"));
        assert!(!is_routing_key(""));
    }
}
