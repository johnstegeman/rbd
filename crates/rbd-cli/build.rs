//! Stamps the CLI build with the short commit for `rbd --version`.

use std::path::{Path, PathBuf};
use std::process::Command;

mod commit {
    include!("src/commit.rs");
}

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set");
    let manifest_dir = Path::new(&manifest_dir);

    let value = commit::resolve(manifest_dir);
    println!("cargo:rustc-env=RBD_GIT_COMMIT={value}");
    println!("cargo:rerun-if-env-changed=RBD_GIT_COMMIT");
    println!("cargo:rerun-if-changed=src/commit.rs");

    if let Some(root) = manifest_dir.parent().and_then(Path::parent) {
        watch_git(root);
    }
}

/// Watch the checkout's real git metadata so a new commit re-stamps the
/// binary. In a linked worktree (as here) `.git` at the workspace root is a
/// file pointing at `<common>/worktrees/<name>`, whose `HEAD` changes on
/// every commit; a source tarball has no `.git` and watches nothing.
fn watch_git(root: &Path) {
    let Some((git_dir, common_dir)) = git_dirs(root) else {
        return;
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for dir in [git_dir, common_dir] {
        paths.push(dir.join("HEAD"));
        paths.push(dir.join("refs").join("heads"));
    }
    paths.sort();
    paths.dedup();
    for path in paths {
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

/// The checkout's git dir and common dir, or `None` outside git.
fn git_dirs(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--git-dir", "--git-common-dir"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let git_dir = root.join(lines.next()?);
    let common_dir = root.join(lines.next()?);
    Some((git_dir, common_dir))
}
