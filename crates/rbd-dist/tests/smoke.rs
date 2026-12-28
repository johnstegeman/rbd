//! `scripts/smoke.sh`: the end-to-end smoke script, driven here against the
//! debug binary cargo built for the test; `mise run smoke` runs the same script
//! against the release binary.

use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/rbd-dist lives two levels below the workspace root")
}

/// The cargo target directory: `CARGO_TARGET_DIR` when set, else `<workspace>/target`.
fn target_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => workspace_root().join("target"),
    }
}

/// The debug binary cargo builds for this test (`rbd.exe` on Windows).
fn debug_binary() -> PathBuf {
    let name = if cfg!(windows) { "rbd.exe" } else { "rbd" };
    target_dir().join("debug").join(name)
}

/// The shell that runs `scripts/smoke.sh`: on Windows, Git's bash (Git Bash is the
/// Windows leg; `sh` is not always on the runner's PATH); `sh` elsewhere.
fn shell() -> PathBuf {
    #[cfg(windows)]
    {
        let git_bash = Path::new(r"C:\Program Files\Git\bin\bash.exe");
        if git_bash.is_file() {
            return git_bash.to_path_buf();
        }
    }
    PathBuf::from("sh")
}

#[test]
fn smoke_script_passes_against_the_debug_binary() {
    let binary = debug_binary();
    assert!(
        binary.is_file(),
        "the debug binary {} is missing; this test runs `target/debug/rbd`, so build it with `cargo build --workspace` (`mise run build` builds the release binary that `mise run smoke` uses, not this one)",
        binary.display()
    );
    let script = workspace_root().join("scripts").join("smoke.sh");
    // Git Bash (the Windows leg) reads forward-slash drive paths reliably.
    let rbd_bin = binary.to_string_lossy().replace('\\', "/");
    let output = Command::new(shell())
        .arg(&script)
        .current_dir(workspace_root())
        .env("RBD_BIN", &rbd_bin)
        .env_remove("RBD_DIR")
        .output()
        .expect("run `sh scripts/smoke.sh`");
    if !output.status.success() {
        panic!(
            "scripts/smoke.sh failed with {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
