//! ADR 0023: no write binds a body property without escape_body_text.
//! The scan is a heuristic: it only sees a function that contains a write word
//! and mentions one of the four property names. A write built another way (a
//! name in a variable, another call pattern) is not seen, so a new write path
//! still needs review.

use std::path::{Path, PathBuf};

use rbd_core::store::BODY_PROPERTY_NAMES;

/// The words that mark a function as a write: a Cypher `CREATE` or `SET`
/// clause, or a call that pushes a property into the assignment list or the
/// bound parameter map.
const WRITE_WORDS: [&str; 7] = [
    "CREATE ",
    "SET ",
    "push_opt(",
    "props.insert(",
    "props.push(",
    "assignments.push(",
    "bound.insert(",
];

/// Writes of body text that an earlier call already escaped.
const ALLOWED: &[(&str, &str)] = &[
    // mol pour writes the post-substitution step description through create_note,
    // which escapes it (the description is escaped after {{var}} substitution).
    ("crates/rbd-core/src/mol.rs", "write_note"),
];

/// The functions the scan must see: every write path that binds a body
/// property. Pinning the whole set (not just its non-emptiness) fails when a
/// write path is added or its scan hits change, so the allowlist and the
/// escaping genuinely cover everything.
const EXPECTED_HITS: &[(&str, &str)] = &[
    ("crates/rbd-core/src/comments.rs", "add_comment"),
    ("crates/rbd-core/src/convert/store.rs", "write_comment"),
    ("crates/rbd-core/src/convert/store.rs", "write_note"),
    ("crates/rbd-core/src/issues.rs", "create_note"),
    ("crates/rbd-core/src/issues.rs", "update_issue"),
    ("crates/rbd-core/src/memories.rs", "create_memory"),
    ("crates/rbd-core/src/memories.rs", "update_memory"),
    ("crates/rbd-core/src/mol.rs", "write_note"),
];
/// The source directories the scan reads, relative to the workspace root.
const SOURCE_DIRS: [&str; 3] = [
    "crates/rbd-core/src",
    "crates/rbd-cli/src",
    "crates/rbd-mcp/src",
];

/// The line prefixes that open a function, as the trimmed line starts with
/// them. A write path that opens another way (`pub async fn`, a macro) is not
/// split out: its lines stay with the function above it, which is still
/// scanned.
const OPENERS: [&str; 8] = [
    "fn ",
    "pub fn ",
    "pub(crate) fn ",
    "pub(super) fn ",
    "async fn ",
    "pub async fn ",
    "pub(crate) async fn ",
    "pub unsafe fn ",
];

/// One function the scan saw: the file it lives in (relative to the workspace
/// root, with forward slashes), its name and its text.
struct Scanned {
    file: String,
    name: String,
    text: String,
}

#[test]
fn no_write_binds_a_body_property_without_escape_body_text() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("the workspace root is two levels above crates/rbd-core")
        .to_path_buf();
    let mut paths: Vec<PathBuf> = Vec::new();
    for dir in SOURCE_DIRS {
        walk(&root.join(dir), &mut paths);
    }
    assert!(!paths.is_empty(), "the scan found no source file to read");

    let mut hits: Vec<Scanned> = Vec::new();
    for path in &paths {
        let file = path
            .strip_prefix(&root)
            .expect("a scanned file is under the workspace root")
            .to_string_lossy()
            .replace('\\', "/");
        let source = std::fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        for (name, text) in functions(&production_lines(&source)) {
            if !is_write(&text) || !mentions_a_body_name(&text) {
                continue;
            }
            hits.push(Scanned {
                file: file.clone(),
                name,
                text,
            });
        }
    }

    let offenders: Vec<String> = hits
        .iter()
        .filter(|hit| !hit.text.contains("escape_body_text(") && !is_allowed(hit))
        .map(|hit| format!("{}::{}", hit.file, hit.name))
        .collect();
    let seen: Vec<String> = hits
        .iter()
        .map(|hit| {
            format!(
                "  {}::{} (escape_body_text: {})",
                hit.file,
                hit.name,
                hit.text.contains("escape_body_text(")
            )
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "these writes bind a body property without escaping it:\n{}\n\
         every hit the scan saw:\n{}\n\
         bind the text through escape_body_text, or add (file, fn) to ALLOWED with its reason",
        offenders.join("\n"),
        seen.join("\n"),
    );

    for (file, name) in ALLOWED {
        assert!(
            hits.iter()
                .any(|hit| hit.file == *file && hit.name == *name),
            "stale ALLOWED entry ({file}, {name}): no write in that function is a hit \
             any more, so the entry hides nothing; remove it"
        );
    }

    let mut found: Vec<String> = hits
        .iter()
        .map(|hit| format!("{}::{}", hit.file, hit.name))
        .collect();
    found.sort();
    let mut expected: Vec<String> = EXPECTED_HITS
        .iter()
        .map(|(file, name)| format!("{file}::{name}"))
        .collect();
    expected.sort();
    assert_eq!(
        found, expected,
        "the scan's hit set changed: add the new write path to EXPECTED_HITS (and escape its \
         text, or allowlist it with a reason) and drop a path that is no longer a hit"
    );
}

/// Every `.rs` file under `dir`, in a stable order.
fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("read {}: {err}", dir.display()))
        .map(|entry| entry.expect("a directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            walk(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The lines of a source file before its test module: the first
/// `#[cfg(test)]` line followed by a line whose trimmed text starts with
/// `mod tests` starts the tests, and nothing after it is scanned. A
/// `#[cfg(test)]` item in the middle of a file is not the test module.
fn production_lines(source: &str) -> Vec<&str> {
    let lines: Vec<&str> = source.lines().collect();
    let cut = lines
        .windows(2)
        .position(|pair| pair[0] == "#[cfg(test)]" && pair[1].trim_start().starts_with("mod tests"))
        .unwrap_or(lines.len());
    lines[..cut].to_vec()
}

/// Split production lines into functions: a line whose trimmed text starts
/// with one of [`OPENERS`] opens a function named by its identifier, and its
/// body runs to the next such line.
fn functions(lines: &[&str]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut open: Option<(String, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        let Some(name) = function_name(line.trim_start()) else {
            continue;
        };
        if let Some((previous, start)) = open.take() {
            out.push((previous, lines[start..i].join("\n")));
        }
        open = Some((name, i));
    }
    if let Some((name, start)) = open {
        out.push((name, lines[start..].join("\n")));
    }
    out
}

/// The identifier of the function a trimmed line opens, or `None` when the
/// line does not open one.
fn function_name(trimmed: &str) -> Option<String> {
    let rest = OPENERS
        .iter()
        .find_map(|opener| trimmed.strip_prefix(opener))?;
    let name: String = rest
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// True when a function's text carries one of [`WRITE_WORDS`].
fn is_write(text: &str) -> bool {
    WRITE_WORDS.iter().any(|word| text.contains(word))
}

/// True when a function's text mentions one of [`BODY_PROPERTY_NAMES`] as a
/// quoted string, a field access or a property key.
fn mentions_a_body_name(text: &str) -> bool {
    BODY_PROPERTY_NAMES.iter().any(|name| {
        text.contains(&format!("\"{name}\""))
            || text.contains(&format!(".{name}"))
            || text.contains(&format!("{name}:"))
    })
}

/// True when a hit is an allowed one: a write of text an earlier call escaped.
fn is_allowed(hit: &Scanned) -> bool {
    ALLOWED
        .iter()
        .any(|(file, name)| hit.file == *file && hit.name == *name)
}
