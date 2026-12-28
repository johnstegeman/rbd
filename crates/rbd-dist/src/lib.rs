//! rbd-dist: the release packaging tool behind the `dist`, `sums` and `notices`
//! mise tasks. The logic lives here as library functions so the tests drive it
//! directly; `src/main.rs` is only the clap front end.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

pub mod notices;
mod package;

pub use package::{binary_name, package, write_sums};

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

/// Run `cargo <args>` in `cwd` with its output passed through to this process instead of
/// captured, so a long build's progress and any warnings reach the terminal. A failed
/// invocation returns its exit status (cargo has already printed why).
pub fn run_cargo_streaming(args: &[&str], cwd: &Path) -> Result<(), String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let program = cargo.to_string_lossy().into_owned();
    let status = Command::new(&cargo)
        .args(args)
        .current_dir(cwd)
        .status()
        .map_err(|err| format!("failed to run {program} {}: {err}", args.join(" ")))?;
    if !status.success() {
        return Err(format!(
            "{program} {} failed ({status}) in {}",
            args.join(" "),
            cwd.display()
        ));
    }
    Ok(())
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

/// The version of the `rbd-cli` package from `cargo metadata`: the version every release
/// archive is named with.
pub fn release_version(root: &Path) -> Result<String, String> {
    let json = run_cargo(
        &[
            "metadata",
            "--offline",
            "--locked",
            "--no-deps",
            "--format-version",
            "1",
        ],
        root,
    )?;
    let metadata: Value =
        serde_json::from_str(&json).map_err(|err| format!("cargo metadata is not JSON: {err}"))?;
    metadata
        .get("packages")
        .and_then(Value::as_array)
        .and_then(|packages| {
            packages
                .iter()
                .find(|package| package.get("name").and_then(Value::as_str) == Some("rbd-cli"))
                .and_then(|package| package.get("version").and_then(Value::as_str))
        })
        .map(str::to_string)
        .ok_or_else(|| "cargo metadata has no version for the rbd-cli package".to_string())
}

/// The target triple the running `rustc` builds for: the `host:` line of `rustc -vV`.
///
/// `$RUSTC` is tried first when it is set (cargo sets it for the processes it runs), then
/// plain `rustc`: `$RUSTC` may be a wrapper such as `sccache` whose `-vV` has no `host:`
/// line, and the host triple does not depend on the wrapper.
pub fn host_target() -> Result<String, String> {
    let mut candidates: Vec<std::ffi::OsString> = Vec::new();
    if let Some(rustc) = std::env::var_os("RUSTC") {
        if !rustc.is_empty() {
            candidates.push(rustc);
        }
    }
    candidates.push("rustc".into());

    let mut last_error = None;
    for rustc in &candidates {
        match host_from(rustc) {
            Ok(Some(host)) => return Ok(host),
            Ok(None) => {}
            Err(err) => last_error = Some(err),
        }
    }
    Err(last_error.unwrap_or_else(|| "rustc -vV has no host line".to_string()))
}

/// The `host:` line of `<rustc> -vV`, or `None` when its output has none.
fn host_from(rustc: &std::ffi::OsStr) -> Result<Option<String>, String> {
    let program = rustc.to_string_lossy();
    let output = Command::new(rustc)
        .arg("-vV")
        .output()
        .map_err(|err| format!("failed to run {program} -vV: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "{program} -vV failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8(output.stdout)
        .map_err(|err| format!("{program} -vV produced non-UTF-8 output: {err}"))?;
    Ok(text
        .lines()
        .find_map(|line| line.strip_prefix("host:"))
        .map(|host| host.trim().to_string())
        .filter(|host| !host.is_empty()))
}
