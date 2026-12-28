//! Git subprocess helpers (D1): every `git` child has the routing environment
//! scrubbed, so a stray `GIT_DIR`, `GIT_COMMON_DIR`, `GIT_CEILING_DIRECTORIES`
//! or `GIT_CONFIG_GLOBAL` cannot redirect what rbd sees.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use crate::error::{Error, Result};
use crate::url::redact_urls;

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

/// The repository-routing variables: which repository, index, work tree,
/// object store or namespace a git child operates on. They are removed for
/// remote operations as well, while the user's git config (`url.insteadOf`,
/// credential helpers) and ssh environment are left intact.
const REMOTE_ROUTING_KEYS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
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

/// True when `key` is a repository-routing variable (see
/// [`REMOTE_ROUTING_KEYS`]): removed for every git child, remote operations
/// included. Unlike [`is_routing_key`] it excludes `GIT_CONFIG*`, ssh and
/// credential variables, which remote operations must keep.
pub(crate) fn is_repo_routing_key(key: &str) -> bool {
    if cfg!(windows) {
        let normalized = key.to_ascii_uppercase();
        REMOTE_ROUTING_KEYS.contains(&normalized.as_str())
    } else {
        REMOTE_ROUTING_KEYS.contains(&key)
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

/// Remove every repository-routing variable inherited from this process from
/// `cmd`'s environment, leaving git config, credential and ssh variables in
/// place.
pub(crate) fn scrub_repo_routing_env(cmd: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if is_repo_routing_key(&key.to_string_lossy()) {
            cmd.env_remove(key);
        }
    }
}

/// A `git` command for an operation that talks to a remote (`ls-remote`,
/// `fetch`, and later `push`): only repository-routing variables are removed,
/// so the user's git config (`url.insteadOf`, credential helpers) and ssh
/// environment still apply.
pub(crate) fn git_remote_command<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir);
    cmd.args(args);
    scrub_repo_routing_env(&mut cmd);
    cmd
}

/// `git config --get user.name` in `dir`, with only the repository-routing
/// variables scrubbed (the `--actor` fallback, spec section 5). `None` when
/// git fails or the name is empty.
pub fn git_user_name(dir: &Path) -> Option<String> {
    let output = git_remote_command(dir, &["config", "--get", "user.name"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Run git in `dir` and return its trimmed stdout on a zero exit; `None` on a
/// non-zero exit or when git cannot be spawned.
pub(crate) fn git_stdout_allow_failure<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Option<String> {
    let output = git_command(dir, args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The first tracked path of `dir` whose git mode is `120000` (a symbolic
/// link), or `None` when every tracked entry is a regular file (or a
/// gitlink). The data branch carries regular files only: rbd never reads or
/// writes through a link (design section 10).
pub(crate) fn first_tracked_symlink(dir: &Path) -> Result<Option<String>> {
    let output = git_command(dir, &["ls-files", "-s", "-z"])
        .output()
        .map_err(|err| Error::Unexpected(format!("cannot run git in {}: {err}", dir.display())))?;
    if !output.status.success() {
        return Err(Error::Unexpected(format!(
            "git ls-files -s failed in {}: {}",
            dir.display(),
            redact_urls(String::from_utf8_lossy(&output.stderr).trim())
        )));
    }
    let listed = String::from_utf8_lossy(&output.stdout);
    for entry in listed.split('\0') {
        let Some((info, path)) = entry.split_once('\t') else {
            continue;
        };
        let mode = info.split_whitespace().next().unwrap_or("");
        if mode == "120000" {
            return Ok(Some(path.to_string()));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::{is_repo_routing_key, is_routing_key};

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

    #[test]
    fn repo_routing_keys_are_the_repository_routing_subset() {
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_CEILING_DIRECTORIES",
        ] {
            assert!(
                is_repo_routing_key(key),
                "{key} must not reach a remote child"
            );
            assert!(is_routing_key(key), "{key} is also strictly scrubbed");
        }
    }

    #[test]
    fn remote_config_credential_and_ssh_variables_are_not_repo_routing_keys() {
        for key in [
            "GIT_CONFIG",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_0",
            "GIT_SSH_COMMAND",
            "GIT_ASKPASS",
            "GIT_TERMINAL_PROMPT",
            "GIT_OPTIONAL_LOCKS",
            "PATH",
            "",
        ] {
            assert!(
                !is_repo_routing_key(key),
                "{key} must survive for a remote operation"
            );
        }
        // Git config variables stay strictly scrubbed for local probing.
        assert!(is_routing_key("GIT_CONFIG_COUNT"));
        assert!(!is_routing_key("GIT_SSH_COMMAND"));
        assert!(!is_routing_key("GIT_ASKPASS"));
    }
}
