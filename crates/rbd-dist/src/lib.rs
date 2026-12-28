//! rbd-dist: the release packaging tool behind the `dist`, `sums` and `notices`
//! mise tasks. The logic lives here as library functions so the tests drive it
//! directly; `src/main.rs` is only the clap front end.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

pub mod notices;

/// The five release targets, in the order the release workflow builds them.
pub const RELEASE_TARGETS: [&str; 5] = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
];

/// Run `cargo <args>` in `cwd` and return its stdout.
///
/// Uses `$CARGO` when it is set (cargo sets it for the test binaries it runs), else `cargo`.
/// A failed invocation returns cargo's stderr so the caller can report it.
pub fn run_cargo(args: &[&str], cwd: &Path) -> Result<String, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let program = cargo.to_string_lossy().into_owned();
    let output = Command::new(&cargo)
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|err| format!("failed to run {program} {}: {err}", args.join(" ")))?;
    if !output.status.success() {
        return Err(format!(
            "{program} {} failed ({}) in {}: {}",
            args.join(" "),
            output.status,
            cwd.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|err| {
        format!(
            "{program} {} produced non-UTF-8 output: {err}",
            args.join(" ")
        )
    })
}

/// The root of the workspace that contains `cwd`, as `cargo metadata` reports it.
pub fn workspace_root(cwd: &Path) -> Result<PathBuf, String> {
    let json = run_cargo(
        &[
            "metadata",
            "--offline",
            "--locked",
            "--no-deps",
            "--format-version",
            "1",
        ],
        cwd,
    )?;
    let metadata: Value =
        serde_json::from_str(&json).map_err(|err| format!("cargo metadata is not JSON: {err}"))?;
    metadata
        .get("workspace_root")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| "cargo metadata has no workspace_root".to_string())
}
