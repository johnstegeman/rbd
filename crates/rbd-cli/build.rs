//! Stamps the CLI build with the short commit for `rbd --version`.

use std::path::Path;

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

    // Watch the repository root's git metadata (this checkout is a linked
    // worktree, so `.git` sits at the workspace root) so a new commit
    // re-stamps the binary.
    if let Some(root) = manifest_dir.parent().and_then(Path::parent) {
        let dot_git = root.join(".git");
        println!("cargo:rerun-if-changed={}", dot_git.display());
        let refs = dot_git.join("refs").join("heads");
        if refs.exists() {
            println!("cargo:rerun-if-changed={}", refs.display());
        }
    }
}
