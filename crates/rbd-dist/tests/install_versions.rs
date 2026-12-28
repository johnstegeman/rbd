//! The version literals baked into the install scripts match the workspace version,
//! and both scripts carry the same repository constant.

use std::fs;
use std::path::Path;

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/rbd-dist lives two levels below the workspace root")
}

/// The `version` value under `[workspace.package]` in the workspace `Cargo.toml`.
fn workspace_version() -> String {
    let manifest =
        fs::read_to_string(workspace_root().join("Cargo.toml")).expect("read workspace Cargo.toml");
    let mut in_package = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[workspace.package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some((key, value)) = trimmed.split_once('=') {
            if key.trim() == "version" {
                return value.trim().trim_matches('"').to_string();
            }
        }
    }
    panic!("no version under [workspace.package] in Cargo.toml");
}

#[test]
fn scripts_carry_the_workspace_version_and_the_repository() {
    let version = workspace_version();

    let install_sh =
        fs::read_to_string(workspace_root().join("install.sh")).expect("read install.sh");
    assert!(
        install_sh.contains(&format!("RBD_VERSION=\"${{RBD_VERSION:-{version}}}\"")),
        "install.sh must carry the workspace version {version} as its default RBD_VERSION"
    );
    assert!(
        install_sh.contains("RBD_REPO=\"johnstegeman/rbd\""),
        "install.sh must carry the repository constant johnstegeman/rbd"
    );

    let install_ps1 =
        fs::read_to_string(workspace_root().join("install.ps1")).expect("read install.ps1");
    assert!(
        install_ps1.contains(&format!("'{version}'")),
        "install.ps1 must carry the workspace version {version} as its default"
    );
    assert!(
        install_ps1.contains("$RbdRepo = \"johnstegeman/rbd\""),
        "install.ps1 must carry the repository constant johnstegeman/rbd"
    );
}
