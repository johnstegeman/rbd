use std::path::Path;

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
}

#[test]
fn notices_match_the_committed_file() {
    let got = rbd_dist::notices::render_notices(workspace_root()).expect("render notices");
    let committed = std::fs::read_to_string(workspace_root().join("THIRDPARTY-NOTICES.md"))
        .expect("THIRDPARTY-NOTICES.md is committed at the repository root");
    assert_eq!(got, committed);
}

#[test]
fn relate_and_apache_crates_have_full_text() {
    let text = rbd_dist::notices::render_notices(workspace_root()).expect("render notices");
    assert!(
        text.contains("Apache License"),
        "missing Apache License text"
    );
    assert!(
        text.contains("Version 2.0"),
        "missing Apache License Version 2.0"
    );
    assert!(text.contains("relate 1.7.0"), "missing relate 1.7.0");
    for line in text
        .lines()
        .filter(|l| l.starts_with("| ") && l.contains("Apache-2.0"))
    {
        let name = line.split('|').nth(1).unwrap().trim();
        let version = line.split('|').nth(2).unwrap().trim();
        let needle = format!("{name} {version}");
        assert!(text.contains(&needle), "no notices entry for {needle}");
    }
}

#[test]
fn render_is_deterministic() {
    let a = rbd_dist::notices::render_notices(workspace_root()).unwrap();
    let b = rbd_dist::notices::render_notices(workspace_root()).unwrap();
    assert_eq!(a, b);
}

/// `rbd-dist notices` finds the workspace root from a subdirectory and prints the
/// committed file.
#[test]
fn notices_command_prints_the_committed_file_from_a_subdirectory() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rbd-dist"))
        .arg("notices")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
        .output()
        .expect("run rbd-dist notices");
    assert!(
        out.status.success(),
        "rbd-dist notices failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let printed = String::from_utf8(out.stdout).expect("stdout is UTF-8");
    let committed = std::fs::read_to_string(workspace_root().join("THIRDPARTY-NOTICES.md"))
        .expect("THIRDPARTY-NOTICES.md is committed at the repository root");
    assert_eq!(printed, committed);
}

/// The packaging tool's own dependencies are not linked into the `rbd` binary, so the
/// notices file must not list them.
#[test]
fn packaging_tool_dependencies_are_not_listed() {
    let text = rbd_dist::notices::render_notices(workspace_root()).expect("render notices");
    let listed: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("| "))
        .filter_map(|line| line.split('|').nth(1))
        .map(str::trim)
        .collect();
    for absent in ["rbd-dist", "tar", "flate2", "zip", "zopfli"] {
        assert!(
            !listed.contains(&absent),
            "{absent} is not linked into the rbd binary, so it must not be listed"
        );
    }
    // Guard against the list coming back empty: the binary's real crates are there.
    assert!(listed.contains(&"relate"), "the table lists no relate");
    assert!(
        listed.contains(&"serde_json"),
        "the table lists no serde_json"
    );
}
