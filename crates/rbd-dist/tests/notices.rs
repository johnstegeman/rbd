use std::path::Path;

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
}

fn render() -> String {
    rbd_dist::notices::render_notices(workspace_root()).expect("render notices")
}

/// The `(crate, version, licence)` rows of the `## Crates` table, header and rule excluded.
fn table_entries(text: &str) -> Vec<(&str, &str, &str)> {
    text.lines()
        .filter(|line| line.starts_with("| "))
        .filter_map(|line| {
            let mut fields = line.split('|').map(str::trim).skip(1);
            let name = fields.next()?;
            let version = fields.next()?;
            let licence = fields.next()?;
            (name != "crate" && !name.starts_with("---")).then_some((name, version, licence))
        })
        .collect()
}

fn table_names(text: &str) -> Vec<&str> {
    table_entries(text)
        .into_iter()
        .map(|(name, _, _)| name)
        .collect()
}

/// The licence sections as `(applies_to, body)` pairs. `applies_to` keeps the comma
/// separated `name version` list from the `Applies to:` line; `body` is the text after it.
fn licence_sections(text: &str) -> Vec<(String, String)> {
    let mut sections: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if line.starts_with("### ") {
            sections.push((String::new(), String::new()));
        } else if let Some(section) = sections.last_mut() {
            match line.strip_prefix("Applies to: ") {
                Some(users) => section.0 = users.to_string(),
                None => {
                    section.1.push_str(line);
                    section.1.push('\n');
                }
            }
        }
    }
    sections
}

const APACHE_BODY: &str = "TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION";

#[test]
fn notices_match_the_committed_file() {
    let got = render();
    let committed = std::fs::read_to_string(workspace_root().join("THIRDPARTY-NOTICES.md"))
        .expect("THIRDPARTY-NOTICES.md is committed at the repository root");
    assert_eq!(got, committed);
}

#[test]
fn relate_and_apache_crates_have_full_text() {
    let text = render();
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

/// Every crate whose licence mentions Apache-2.0 gets a section that carries the Apache
/// licence body — not a pointer notice and not a one-line stub like `MIT OR Apache-2.0`.
#[test]
fn every_apache_crate_has_the_apache_licence_text() {
    let text = render();
    let sections = licence_sections(&text);
    let mut checked = 0;
    for (name, version, licence) in table_entries(&text) {
        if !licence.contains("Apache-2.0") {
            continue;
        }
        let user = format!("{name} {version}");
        let body = sections
            .iter()
            .find(|(applies_to, _)| applies_to.split(", ").any(|entry| entry == user))
            .map(|(_, body)| body)
            .unwrap_or_else(|| panic!("no licence section applies to {user}"));
        assert!(
            body.contains("Apache License") && body.contains(APACHE_BODY),
            "the section for {user} does not carry the Apache licence text"
        );
        checked += 1;
    }
    assert!(checked > 0, "the table lists no Apache-2.0 crate");
}

#[test]
fn render_is_deterministic() {
    let a = render();
    let b = render();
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
    let text = render();
    let listed = table_names(&text);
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

/// Workspace feature unification enables `rmcp`'s client features through `rbd-cli`'s
/// dev-dependencies; those crates reach `rmcp` in the metadata resolve but are not
/// linked into the binary, so the notices file must not list them.
#[test]
fn dev_only_dependencies_are_not_listed() {
    let text = render();
    let listed = table_names(&text);
    for absent in [
        "log",
        "nix",
        "process-wrap",
        "signal-hook-registry",
        "tokio-stream",
        "windows-collections",
        "windows-core",
        "windows-future",
        "windows-numerics",
        "windows-threading",
    ] {
        assert!(
            !listed.contains(&absent),
            "{absent} is not linked into the rbd binary, so it must not be listed"
        );
    }
    assert!(
        table_entries(&text).contains(&("relate", "1.7.0", "Apache-2.0")),
        "relate 1.7.0 is linked into the rbd binary and must be listed"
    );
}
