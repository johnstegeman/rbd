//! `THIRDPARTY-NOTICES.md`: the crates the shipped binary links and the licence
//! texts that travel with it.
//!
//! The list is what the `rbd` binary links: the crates reachable from the shipped
//! workspace crates (`rbd-core`, `rbd-cli`, `rbd-mcp`) over normal (non-dev,
//! non-build) dependency edges in `cargo metadata` for each release target, unioned
//! across the five targets. `rbd-dist` is the packaging tool and is never shipped,
//! so neither it nor its own dependencies are listed. Relate is linked statically
//! under Apache-2.0, so it and every crate whose licence expression mentions
//! `Apache-2.0` carry their full licence text in the notices file.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{run_cargo, RELEASE_TARGETS};

/// The canonical Apache-2.0 text, copied from relate 1.7.0's `LICENSE`. It is used
/// for every Apache-2.0 crate that ships no licence file of its own.
const APACHE_2_0: &str = include_str!("apache-2.0.txt");

/// The workspace crates whose code goes into the shipped `rbd` binary. `rbd-dist` is
/// the packaging tool behind the mise tasks: it is never shipped, so its own
/// dependencies are not part of the notices.
const SHIPPED_CRATES: [&str; 3] = ["rbd-core", "rbd-cli", "rbd-mcp"];

/// The licence file name prefixes looked for beside a crate's `Cargo.toml`.
const LICENCE_FILE_PREFIXES: [&str; 4] = ["LICENSE", "LICENCE", "COPYING", "UNLICENSE"];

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
    for group in licence_texts(&linked) {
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
    let mut found: BTreeMap<(String, String), LinkedCrate> = BTreeMap::new();
    for target in RELEASE_TARGETS {
        let json = run_cargo(
            &[
                "metadata",
                "--offline",
                "--locked",
                "--format-version",
                "1",
                "--filter-platform",
                target,
            ],
            root,
        )?;
        let metadata: Value = serde_json::from_str(&json)
            .map_err(|err| format!("cargo metadata for {target} is not JSON: {err}"))?;
        for krate in target_packages(&metadata, target)? {
            found
                .entry((krate.name.clone(), krate.version.clone()))
                .or_insert(krate);
        }
    }
    Ok(found.into_values().collect())
}

/// The non-workspace crates reachable from the shipped workspace crates over normal
/// dependency edges, as `cargo metadata` resolved them for one target.
fn target_packages(metadata: &Value, target: &str) -> Result<Vec<LinkedCrate>, String> {
    let missing = |what: &str| format!("cargo metadata for {target} has no {what}");

    let packages = metadata
        .get("packages")
        .and_then(Value::as_array)
        .ok_or_else(|| missing("packages array"))?;
    let by_id: HashMap<&str, &Value> = packages
        .iter()
        .filter_map(|package| Some((package.get("id")?.as_str()?, package)))
        .collect();
    let nodes = metadata
        .pointer("/resolve/nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| missing("resolve.nodes array"))?;
    let nodes_by_id: HashMap<&str, &Value> = nodes
        .iter()
        .filter_map(|node| Some((node.get("id")?.as_str()?, node)))
        .collect();
    // Only the shipped crates are walk roots: rbd-dist is the packaging tool, and
    // its dependencies (tar, flate2, zip) do not go into the binary.
    let members: Vec<&str> = metadata
        .get("workspace_members")
        .and_then(Value::as_array)
        .ok_or_else(|| missing("workspace_members array"))?
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| {
            by_id
                .get(id)
                .and_then(|package| package.get("name"))
                .and_then(Value::as_str)
                .is_some_and(|name| SHIPPED_CRATES.contains(&name))
        })
        .collect();

    let mut reached: HashSet<&str> = HashSet::new();
    let mut stack: Vec<&str> = members;
    while let Some(id) = stack.pop() {
        let Some(node) = nodes_by_id.get(id) else {
            continue;
        };
        for dep_id in normal_dep_ids(node) {
            if reached.insert(dep_id) {
                stack.push(dep_id);
            }
        }
    }

    let mut out = Vec::new();
    for id in reached {
        let package = by_id
            .get(id)
            .copied()
            .ok_or_else(|| format!("cargo metadata for {target} names unexplained package {id}"))?;
        // Workspace members are rbd itself, not third parties, and rbd-dist is the
        // packaging tool, never shipped.
        let name = package.get("name").and_then(Value::as_str);
        if package.get("source").is_none_or(Value::is_null) || name == Some("rbd-dist") {
            continue;
        }
        out.push(linked_crate(package, target)?);
    }
    Ok(out)
}

/// The targets of a resolve node's normal dependency edges (`kind` absent or null).
fn normal_dep_ids(node: &Value) -> Vec<&str> {
    node.get("deps")
        .and_then(Value::as_array)
        .map(|deps| {
            deps.iter()
                .filter(|dep| {
                    dep.get("dep_kinds")
                        .and_then(Value::as_array)
                        .is_none_or(|kinds| {
                            kinds
                                .iter()
                                .any(|kind| kind.get("kind").is_none_or(Value::is_null))
                        })
                })
                .filter_map(|dep| dep.get("pkg").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default()
}

fn linked_crate(package: &Value, target: &str) -> Result<LinkedCrate, String> {
    let text = |key: &str| -> Result<String, String> {
        package
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("cargo metadata for {target} has a package without {key}"))
    };
    let name = text("name")?;
    let version = text("version")?;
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
    let manifest_path = text("manifest_path")?;
    let manifest_dir = Path::new(&manifest_path)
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
fn licence_texts(linked: &[LinkedCrate]) -> Vec<TextGroup> {
    let canonical = normalize(APACHE_2_0);
    let mut groups: Vec<TextGroup> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();

    for krate in linked {
        let is_apache = krate.name == "relate"
            || krate
                .licence
                .as_deref()
                .is_some_and(|licence| licence.contains("Apache-2.0"));
        if !is_apache {
            continue;
        }
        let text = licence_file_text(&krate.manifest_dir).unwrap_or_else(|| canonical.clone());
        let label = if text == canonical {
            "Apache-2.0".to_string()
        } else {
            krate.label.clone()
        };
        let user = (krate.name.clone(), krate.version.clone());
        match index.get(&text) {
            Some(&at) => groups[at].crates.push(user),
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
    groups
}

/// The first licence file beside a crate's `Cargo.toml`, normalized; `None` when the
/// crate ships none.
fn licence_file_text(dir: &Path) -> Option<String> {
    let entries = std::fs::read_dir(dir).ok()?;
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
        .into_iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
        .map(|text| normalize(&text))
}

/// Trim trailing whitespace from every line and from the end, and end with one newline.
fn normalize(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}
