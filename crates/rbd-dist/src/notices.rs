//! `THIRDPARTY-NOTICES.md`: the crates the shipped binary links and the licence
//! texts that travel with it.
//!
//! The list is what the `rbd` binary links: for each release target the packages in
//! `cargo tree -p rbd-cli --edges normal` (whose normal tree covers `rbd-core` and
//! `rbd-mcp`), unioned across the five targets. `cargo tree` rather than the resolve
//! graph of `cargo metadata` is the source, because workspace feature unification
//! turns `rbd-cli`'s dev-dependency on `rmcp`'s client features into normal edges of
//! the resolve; those crates are not linked into the binary. `cargo metadata` supplies
//! the licence fields and manifest paths.
//!
//! Every linked crate carries the full text of each licence family named in its
//! `license` expression: the first licence file beside its `Cargo.toml` that carries
//! that family's body (pointer notices and one-line stubs are rejected by a body
//! marker), else a canonical copy of the family's text embedded here. Sections are
//! deduplicated by normalized text, so a canonical text appears once with every crate
//! that uses it, while a crate-specific text such as an MIT licence with its own
//! copyright line gets its own section.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{run_cargo, RELEASE_TARGETS};

/// The canonical licence texts, copied from crates in the local cargo registry
/// (`crates/rbd-dist/src/licenses/`; `apache-2.0.txt` from relate 1.7.0's
/// `LICENSE`). Each is used for a crate that declares that family but ships no
/// licence file carrying its body.
const APACHE_2_0: &str = include_str!("apache-2.0.txt");
const MIT: &str = include_str!("licenses/mit.txt");
const MIT_0: &str = include_str!("licenses/mit-0.txt");
const BSD_2_CLAUSE: &str = include_str!("licenses/bsd-2-clause.txt");
const UNICODE_3_0: &str = include_str!("licenses/unicode-3.0.txt");
const BSL_1_0: &str = include_str!("licenses/bsl-1.0.txt");
const ZLIB: &str = include_str!("licenses/zlib.txt");
const UNLICENSE: &str = include_str!("licenses/unlicense.txt");

/// The licence families this tool knows how to recognise and carry text for.
const KNOWN_IDENTIFIERS: [&str; 8] = [
    "Apache-2.0",
    "MIT",
    "MIT-0",
    "BSD-2-Clause",
    "Unicode-3.0",
    "BSL-1.0",
    "Zlib",
    "Unlicense",
];

/// The shipped binary crate: its normal dependency tree is what goes into `rbd`.
const SHIPPED_BINARY: &str = "rbd-cli";

/// The licence file name prefixes looked for beside a crate's `Cargo.toml`.
const LICENCE_FILE_PREFIXES: [&str; 4] = ["LICENSE", "LICENCE", "COPYING", "UNLICENSE"];

/// A marker of the Apache-2.0 licence body: a pointer notice names the licence without
/// carrying it, and a one-line stub (`LICENSE` reading `MIT OR Apache-2.0`) names it too.
const APACHE_BODY_MARKER: &str = "TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION";

/// One crate the binary links, with the licence metadata the table shows.
struct LinkedCrate {
    name: String,
    version: String,
    /// The `license` field verbatim (`None` when the crate declares none).
    licence: Option<String>,
    /// The table label: the `license` field, else the `license_file` name, else `unknown`.
    label: String,
    manifest_dir: PathBuf,
}

/// One distinct licence text, with the crates that use it.
struct TextGroup {
    label: String,
    text: String,
    crates: Vec<(String, String)>,
}

/// Render `THIRDPARTY-NOTICES.md` from the dependency tree of the workspace at `root`.
pub fn render_notices(root: &Path) -> Result<String, String> {
    let linked = linked_crates(root)?;

    let mut out = String::new();
    out.push_str("# Third-party notices\n\n");
    out.push_str(
        "The `rbd` binary links the crates listed below statically, and every release archive \
         carries this file alongside the binary.\n\n",
    );
    out.push_str("## Crates\n\n");
    out.push_str("| crate | version | licence |\n");
    out.push_str("| --- | --- | --- |\n");
    for krate in &linked {
        out.push_str(&format!(
            "| {} | {} | {} |\n",
            krate.name, krate.version, krate.label
        ));
    }
    out.push_str("\n## Licence texts\n\n");
    for group in licence_texts(&linked)? {
        out.push_str(&format!("### {}\n\n", group.label));
        let users: Vec<String> = group
            .crates
            .iter()
            .map(|(name, version)| format!("{name} {version}"))
            .collect();
        out.push_str(&format!("Applies to: {}\n\n", users.join(", ")));
        out.push_str(&group.text);
        out.push('\n');
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    Ok(out)
}

/// The linked crates, sorted by name then version.
fn linked_crates(root: &Path) -> Result<Vec<LinkedCrate>, String> {
    let metadata = cargo_metadata(root)?;
    let packages = metadata
        .get("packages")
        .and_then(Value::as_array)
        .ok_or_else(|| "cargo metadata has no packages array".to_string())?;
    let mut by_key: HashMap<(String, String), &Value> = HashMap::new();
    let mut members: HashSet<(String, String)> = HashSet::new();
    for package in packages {
        let key = package_key(package)?;
        if package.get("source").is_none_or(Value::is_null) {
            // Workspace members are rbd itself, not third parties.
            members.insert(key);
        } else {
            by_key.insert(key, package);
        }
    }

    let mut found: BTreeMap<(String, String), LinkedCrate> = BTreeMap::new();
    for target in RELEASE_TARGETS {
        let tree = run_cargo(
            &[
                "tree",
                "-p",
                SHIPPED_BINARY,
                "--edges",
                "normal",
                "--prefix",
                "none",
                "--offline",
                "--locked",
                "--target",
                target,
            ],
            root,
        )?;
        for key in tree_packages(&tree, target)? {
            if members.contains(&key) || found.contains_key(&key) {
                continue;
            }
            let package = by_key.get(&key).copied().ok_or_else(|| {
                format!(
                    "cargo tree for {target} lists {} {}, which cargo metadata does not describe",
                    key.0, key.1
                )
            })?;
            found.insert(key, linked_crate(package, target)?);
        }
    }
    Ok(found.into_values().collect())
}

fn cargo_metadata(root: &Path) -> Result<Value, String> {
    let json = run_cargo(
        &["metadata", "--offline", "--locked", "--format-version", "1"],
        root,
    )?;
    serde_json::from_str(&json).map_err(|err| format!("cargo metadata is not JSON: {err}"))
}

/// The `(name, version)` pairs of `cargo tree --prefix none` output. A line is
/// `name vX.Y.Z`, optionally followed by ` (path)`, ` (proc-macro)` or ` (*)`.
fn tree_packages(tree: &str, target: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for line in tree.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let mut words = line.split_whitespace();
        let parsed = match (words.next(), words.next()) {
            (Some(name), Some(version)) => version
                .strip_prefix('v')
                .map(|version| (name.to_string(), version.to_string())),
            _ => None,
        };
        let pair =
            parsed.ok_or_else(|| format!("unexpected cargo tree line for {target}: {line:?}"))?;
        out.push(pair);
    }
    Ok(out)
}

fn package_key(package: &Value) -> Result<(String, String), String> {
    let field = |key: &str| -> Result<String, String> {
        package
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("cargo metadata has a package without {key}"))
    };
    Ok((field("name")?, field("version")?))
}

fn linked_crate(package: &Value, target: &str) -> Result<LinkedCrate, String> {
    let (name, version) = package_key(package)?;
    let licence = package
        .get("license")
        .and_then(Value::as_str)
        .filter(|licence| !licence.is_empty())
        .map(str::to_string);
    let license_file = package
        .get("license_file")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty());
    let label = match (&licence, license_file) {
        (Some(licence), _) => licence.clone(),
        (None, Some(path)) => Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(path)
            .to_string(),
        (None, None) => "unknown".to_string(),
    };
    let manifest_path = package
        .get("manifest_path")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            format!("cargo metadata for {target} has {name} {version} without manifest_path")
        })?;
    let manifest_dir = Path::new(manifest_path)
        .parent()
        .ok_or_else(|| format!("package {name} {version} has no manifest directory"))?
        .to_path_buf();
    Ok(LinkedCrate {
        name,
        version,
        licence,
        label,
        manifest_dir,
    })
}

/// The distinct licence texts, in the order their first crate appears in `linked`.
fn licence_texts(linked: &[LinkedCrate]) -> Result<Vec<TextGroup>, String> {
    let mut groups: Vec<TextGroup> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();

    for krate in linked {
        let identifiers: Vec<String> = match krate.licence.as_deref() {
            Some(expression) => licence_identifiers(expression),
            // A crate that declares only a `license_file` names no family; take any
            // known family whose body a licence file beside the manifest carries.
            None => KNOWN_IDENTIFIERS
                .iter()
                .filter(|identifier| licence_file_text(&krate.manifest_dir, identifier).is_some())
                .map(|identifier| identifier.to_string())
                .collect(),
        };
        for identifier in identifiers {
            let canonical = canonical_text(&identifier).ok_or_else(|| {
                format!(
                    "{} {} declares licence {identifier}, which rbd-dist has no text for",
                    krate.name, krate.version
                )
            })?;
            let canonical = normalize(canonical);
            let text = licence_file_text(&krate.manifest_dir, &identifier)
                .unwrap_or_else(|| canonical.clone());
            let label = if text == canonical {
                identifier.clone()
            } else {
                krate.label.clone()
            };
            let user = (krate.name.clone(), krate.version.clone());
            match index.get(&text) {
                Some(&at) => {
                    if !groups[at].crates.contains(&user) {
                        groups[at].crates.push(user);
                    }
                }
                None => {
                    index.insert(text.clone(), groups.len());
                    groups.push(TextGroup {
                        label,
                        text,
                        crates: vec![user],
                    });
                }
            }
        }
    }
    Ok(groups)
}

/// The SPDX licence identifiers in an expression: `OR`, `AND`, parentheses and the
/// legacy `/` separator divide identifiers, and the identifier after `WITH` is an
/// exception rather than a licence of its own.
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

/// The embedded canonical text for a licence identifier, or `None` when the
/// identifier is not one of the families this tool knows.
fn canonical_text(identifier: &str) -> Option<&'static str> {
    match identifier {
        "Apache-2.0" => Some(APACHE_2_0),
        "MIT" => Some(MIT),
        "MIT-0" => Some(MIT_0),
        "BSD-2-Clause" => Some(BSD_2_CLAUSE),
        "Unicode-3.0" => Some(UNICODE_3_0),
        "BSL-1.0" => Some(BSL_1_0),
        "Zlib" => Some(ZLIB),
        "Unlicense" => Some(UNLICENSE),
        _ => None,
    }
}

/// The body markers that prove a text carries a licence family's body rather than a
/// pointer notice or a one-line stub. Each outer entry is one acceptable alternative;
/// every marker in an inner slice must appear (case-insensitive). `None` for licence
/// identifiers with no distinct marker (SPDX exceptions). Shared with the tests.
pub fn licence_body_markers(identifier: &str) -> Option<&'static [&'static [&'static str]]> {
    match identifier {
        "Apache-2.0" => Some(&[&["Apache License", APACHE_BODY_MARKER]]),
        "MIT" | "MIT-0" => Some(&[&["Permission is hereby granted"]]),
        "BSD-2-Clause" => Some(&[&["Redistribution and use in source and binary forms"]]),
        "Unicode-3.0" => Some(&[
            &["UNICODE LICENSE V3"],
            &["COPYRIGHT AND PERMISSION NOTICE"],
        ]),
        "BSL-1.0" => Some(&[&["Boost Software License", "Permission is hereby granted"]]),
        "Zlib" => Some(&[&["altered source versions"]]),
        "Unlicense" => Some(&[&["free and unencumbered software"]]),
        _ => None,
    }
}

/// Whether `text` carries the body of the licence family `identifier`.
fn carries_body(identifier: &str, text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    licence_body_markers(identifier).is_some_and(|alternatives| {
        alternatives.iter().any(|markers| {
            markers
                .iter()
                .all(|marker| lower.contains(&marker.to_ascii_lowercase()))
        })
    })
}

/// The licence text for the family `identifier` shipped beside a crate's `Cargo.toml`,
/// normalized: the first licence file (sorted by name) whose contents carry that
/// family's body. A pointer notice and a one-line stub are skipped, and when no
/// candidate carries the body the caller falls back to the canonical copy.
fn licence_file_text(dir: &Path, identifier: &str) -> Option<String> {
    licence_files(dir).into_iter().find_map(|path| {
        let text = normalize(&std::fs::read_to_string(path).ok()?);
        carries_body(identifier, &text).then_some(text)
    })
}

/// The candidate licence files beside a crate's `Cargo.toml`, sorted by path.
fn licence_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut candidates: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_ascii_uppercase();
            LICENCE_FILE_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix))
        })
        .collect();
    candidates.sort();
    candidates
}

/// Trim trailing whitespace from every line, drop leading and trailing blank lines, and
/// end with one newline.
fn normalize(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let start = lines
        .iter()
        .position(|line| !line.is_empty())
        .unwrap_or(lines.len());
    let end = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .map_or(start, |at| at + 1);
    let mut out = lines[start..end].join("\n");
    out.push('\n');
    out
}
