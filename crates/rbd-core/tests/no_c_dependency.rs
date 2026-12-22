//! ADR 0001: `relate = { version = "1.7.0", default-features = false }` keeps
//! parquet, arrow and `zstd-sys` (the dependency tree's only C code) out.
//!
//! The check runs `cargo tree --workspace --target all --offline --locked` in the workspace
//! root and fails if any package named `parquet` or `zstd-sys` appears.

use std::path::Path;
use std::process::Command;

const FORBIDDEN: [&str; 2] = ["parquet", "zstd-sys"];

fn workspace_root() -> &'static str {
    // CARGO_MANIFEST_DIR is <workspace>/crates/rbd-core.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .and_then(|p| p.to_str())
        .expect("workspace root is a UTF-8 path")
}

#[test]
fn workspace_tree_has_no_c_dependency() {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "tree",
            "--workspace",
            "--target",
            "all",
            "--offline",
            "--locked",
            "--prefix",
            "none",
        ])
        .current_dir(workspace_root())
        .output()
        .expect("run cargo tree");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let tree = String::from_utf8(output.stdout).expect("cargo tree output is UTF-8");
    let found: Vec<&str> = tree
        .lines()
        .filter_map(|line| {
            let name = line.split_whitespace().next()?;
            FORBIDDEN.contains(&name).then_some(name)
        })
        .collect();

    assert!(
        found.is_empty(),
        "the dependency tree contains a forbidden package ({found:?}); \
         relate must stay at default-features = false"
    );
    // Guard against a broken invocation matching nothing at all.
    assert!(
        tree.lines().any(|line| line.starts_with("relate v")),
        "cargo tree did not list the relate package:\n{tree}"
    );
}
