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

/// The body of every section whose `Applies to:` line names `user`.
fn section_bodies<'a>(sections: &'a [(String, String)], user: &str) -> Vec<&'a str> {
    sections
        .iter()
        .filter(|(applies_to, _)| applies_to.split(", ").any(|entry| entry == user))
        .map(|(_, body)| body.as_str())
        .collect()
}

/// The SPDX identifiers in a licence expression, mirroring the renderer: `OR`, `AND`,
/// parentheses and `/` divide identifiers, and the identifier after `WITH` is an
/// exception rather than a family of its own.
fn licence_identifiers(expression: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut exception = false;
    for token in expression
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '/'))
        .filter(|token| !token.is_empty())
    {
        match token.to_ascii_uppercase().as_str() {
            "OR" | "AND" => exception = false,
            "WITH" => exception = true,
            _ if exception => exception = false,
            _ => {
                if !out.iter().any(|identifier| identifier == token) {
                    out.push(token.to_string());
                }
            }
        }
    }
    out
}

/// The body markers that prove a section carries a family's licence rather than a
/// pointer notice or a one-line stub. `None` for identifiers with no distinct marker
/// (SPDX exceptions), which any section naming the crate covers.
fn body_markers(identifier: &str) -> Option<Vec<&'static str>> {
    match identifier {
        "Apache-2.0" => Some(vec!["Apache License", APACHE_BODY]),
        "MIT" | "MIT-0" => Some(vec!["Permission is hereby granted"]),
        "BSD-2-Clause" => Some(vec!["Redistribution and use in source and binary forms"]),
        "Unicode-3.0" => Some(vec!["unicode", "license"]),
        "BSL-1.0" => Some(vec!["Boost Software License"]),
        "Zlib" => Some(vec!["altered source versions"]),
        "Unlicense" => Some(vec!["free and unencumbered software"]),
        _ => None,
    }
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
        let bodies = section_bodies(&sections, &user);
        assert!(!bodies.is_empty(), "no licence section applies to {user}");
        assert!(
            bodies
                .iter()
                .any(|body| body.contains("Apache License") && body.contains(APACHE_BODY)),
            "no section for {user} carries the Apache licence text"
        );
        checked += 1;
    }
    assert!(checked > 0, "the table lists no Apache-2.0 crate");
}

/// Every licence family named in the table has its full text in a section that applies
/// to a crate using it: no family is listed without its text.
#[test]
fn every_licence_family_has_its_text() {
    let text = render();
    let sections = licence_sections(&text);
    let mut checked = 0;
    for (name, version, licence) in table_entries(&text) {
        let user = format!("{name} {version}");
        let bodies = section_bodies(&sections, &user);
        for identifier in licence_identifiers(licence) {
            match body_markers(&identifier) {
                Some(markers) => {
                    let found = bodies.iter().any(|body| {
                        let lower = body.to_ascii_lowercase();
                        markers
                            .iter()
                            .all(|marker| lower.contains(&marker.to_ascii_lowercase()))
                    });
                    assert!(
                        found,
                        "no section for {user} carries the {identifier} licence text"
                    );
                    checked += 1;
                }
                None => assert!(
                    !bodies.is_empty(),
                    "no section applies to {user} (declares {identifier})"
                ),
            }
        }
    }
    assert!(checked > 0, "the table names no licence families");
}

/// A crate licensed under MIT alone carries the MIT licence body, not just a label.
#[test]
fn mit_only_crate_has_the_mit_licence_text() {
    let text = render();
    let sections = licence_sections(&text);
    let (name, version, licence) = table_entries(&text)
        .into_iter()
        .find(|(name, _, _)| *name == "bytes")
        .expect("bytes is listed in the crates table");
    assert_eq!(licence, "MIT");
    let user = format!("{name} {version}");
    let found = section_bodies(&sections, &user)
        .iter()
        .any(|body| body.contains("Permission is hereby granted"));
    assert!(
        found,
        "the section for {user} does not carry the MIT licence text"
    );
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
