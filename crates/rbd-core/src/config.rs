//! `config.yaml`: the strict flat YAML subset (D11), plus the store directory
//! check and the issue prefix helpers (D12).

use std::path::Path;

use crate::error::{Error, Result};
use crate::ids;

/// The file name of a store's configuration, directly inside the store
/// directory.
pub const CONFIG_FILE: &str = "config.yaml";

/// The data branch used when `config.yaml` does not name one.
pub const DEFAULT_BRANCH: &str = "rbd-data";

/// The only `schema_version` this build understands.
pub const SCHEMA_VERSION: u32 = 1;

/// The contents of `config.yaml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The config format version; newer than [`SCHEMA_VERSION`] is refused.
    pub schema_version: u32,
    /// The issue id prefix; the rule is [`ids::prefix_reason`].
    pub prefix: String,
    /// The remote name; empty means local-only.
    pub remote: String,
    /// The data branch name.
    pub branch: String,
    /// Keys this build does not know, kept in input order for rewriting.
    pub unknown: Vec<(String, String)>,
}

impl Config {
    /// Parse the strict flat YAML subset: one `key: value` per line, blank
    /// lines and lines whose first non-space character is `#` ignored, no
    /// nesting (an indented `key: value` line is rejected), and one matching
    /// pair of surrounding single or double quotes stripped from a value.
    /// `schema_version` and `prefix` are required;
    /// `remote` defaults to `""` and `branch` to [`DEFAULT_BRANCH`].
    pub fn parse(text: &str) -> Result<Config> {
        let mut schema_version: Option<u32> = None;
        let mut prefix: Option<String> = None;
        let mut remote: Option<String> = None;
        let mut branch: Option<String> = None;
        let mut unknown: Vec<(String, String)> = Vec::new();

        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let line_number = index + 1;
            if raw.starts_with(char::is_whitespace) {
                return Err(Error::Validation(format!(
                    "{CONFIG_FILE} line {line_number}: unexpected leading whitespace, this format has no nesting: {raw:?}"
                )));
            }
            let (key, value) = line.split_once(':').ok_or_else(|| {
                Error::Validation(format!(
                    "{CONFIG_FILE} line {line_number}: expected `key: value`, got {raw:?}"
                ))
            })?;
            let key = key.trim();
            if key.is_empty() {
                return Err(Error::Validation(format!(
                    "{CONFIG_FILE} line {line_number}: missing key before `:`"
                )));
            }
            let value = parse_value(value.trim());
            match key {
                "schema_version" => {
                    let parsed = value.parse::<u32>().map_err(|_| {
                        Error::Validation(format!(
                            "{CONFIG_FILE}: schema_version must be a non-negative integer, got {value:?}"
                        ))
                    })?;
                    schema_version = Some(parsed);
                }
                "prefix" => prefix = Some(value),
                "remote" => remote = Some(value),
                "branch" => branch = Some(value),
                _ => unknown.push((key.to_string(), value)),
            }
        }

        let schema_version = schema_version.ok_or_else(|| {
            Error::Validation(format!(
                "{CONFIG_FILE}: missing required key `schema_version`"
            ))
        })?;
        if schema_version > SCHEMA_VERSION {
            return Err(Error::Validation(format!(
                "{CONFIG_FILE}: schema_version {schema_version} is newer than supported version {SCHEMA_VERSION}"
            )));
        }
        let prefix = prefix.ok_or_else(|| {
            Error::Validation(format!("{CONFIG_FILE}: missing required key `prefix`"))
        })?;
        if let Some(reason) = ids::prefix_reason(&prefix) {
            return Err(Error::Usage(format!(
                "{CONFIG_FILE}: invalid prefix {prefix:?}: {reason}"
            )));
        }

        Ok(Config {
            schema_version,
            prefix,
            remote: remote.unwrap_or_default(),
            branch: branch.unwrap_or_else(|| DEFAULT_BRANCH.to_string()),
            unknown,
        })
    }

    /// Load and parse `<store>/config.yaml`.
    pub fn load(store: &Path) -> Result<Config> {
        let path = store.join(CONFIG_FILE);
        let text = std::fs::read_to_string(&path).map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => {
                Error::NotFound(format!("no {CONFIG_FILE} at {}", path.display()))
            }
            _ => Error::Unexpected(format!("cannot read {}: {err}", path.display())),
        })?;
        Config::parse(&text)
    }

    /// Render the file: the four known keys in order, then the unknown keys
    /// in input order, with LF line endings. A value is double-quoted when it
    /// is empty, contains `:` or `#`, or would reparse as a quoted pair, with
    /// `\` and `"` escaped.
    pub fn render(&self) -> String {
        let mut out = String::new();
        push_line(&mut out, "schema_version", &self.schema_version.to_string());
        push_line(&mut out, "prefix", &self.prefix);
        push_line(&mut out, "remote", &self.remote);
        push_line(&mut out, "branch", &self.branch);
        for (key, value) in &self.unknown {
            push_line(&mut out, key, value);
        }
        out
    }

    /// Write the rendered file to `<store>/config.yaml`. The store directory
    /// must already exist; this does not create it.
    pub fn write(&self, store: &Path) -> Result<()> {
        let path = store.join(CONFIG_FILE);
        std::fs::write(&path, self.render())
            .map_err(|err| Error::Unexpected(format!("cannot write {}: {err}", path.display())))
    }
}

/// True when `dir` is a directory holding a `config.yaml` file. The contents
/// are not validated here: a store with a bad `config.yaml` still resolves,
/// and its load reports the config error.
pub fn is_store(dir: &Path) -> bool {
    dir.is_dir() && dir.join(CONFIG_FILE).is_file()
}

/// The derived default prefix: the store's parent directory name, lowercased,
/// ASCII letters and digits only, first 8 characters, or `rbd` if empty or if
/// the derived prefix fails the prefix rule ([`ids::prefix_reason`]).
pub fn default_prefix(store: &Path) -> String {
    let derived: String = store
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .take(8)
        .collect();
    if derived.is_empty() || ids::prefix_reason(&derived).is_some() {
        "rbd".to_string()
    } else {
        derived
    }
}

/// Check an explicit prefix against the prefix rule in [`ids::prefix_reason`]:
/// segments of `[a-z0-9]+` joined by single dashes, at most 32 characters, and
/// not reserved.
pub fn validate_prefix(prefix: &str) -> Result<()> {
    match ids::prefix_reason(prefix) {
        Some(reason) => Err(Error::Usage(format!("invalid prefix {prefix:?}: {reason}"))),
        None => Ok(()),
    }
}

/// The config key prefix of the additive lint rules: `lint_sections_<type>`.
pub const LINT_SECTIONS_PREFIX: &str = "lint_sections_";

/// The section names a lint rule may require, in the documented order.
pub const LINT_SECTIONS: &[&str] = &["description", "design", "acceptance", "notes"];

/// The `lint_sections_<type>` keys of `config.unknown`, parsed into per-type
/// extra required sections in key order (ADR 0019). Only `lint` calls this, on
/// the CLI and in the MCP server, so a mistyped key never makes `list`,
/// `ready` or `close` fail: every other command ignores the keys.
/// An unknown issue type or section name is exit 6 naming the key.
pub fn lint_sections(config: &Config) -> Result<Vec<(String, Vec<String>)>> {
    let mut parsed: Vec<(String, Vec<String>)> = Vec::new();
    for (key, value) in &config.unknown {
        let Some(type_) = key.strip_prefix(LINT_SECTIONS_PREFIX) else {
            continue;
        };
        if !crate::issues::TYPES.contains(&type_) {
            return Err(Error::Validation(format!(
                "{CONFIG_FILE}: unknown issue type in key `{key}`: {type_:?}; expected one of {}",
                crate::issues::TYPES.join(", ")
            )));
        }
        let mut sections = Vec::new();
        for piece in value.split(',') {
            let section = piece.trim();
            if !LINT_SECTIONS.contains(&section) {
                return Err(Error::Validation(format!(
                    "{CONFIG_FILE}: unknown section {section:?} in key `{key}`; expected one of {}",
                    LINT_SECTIONS.join(", ")
                )));
            }
            sections.push(section.to_string());
        }
        parsed.push((type_.to_string(), sections));
    }
    Ok(parsed)
}
fn parse_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if first == last && (first == b'"' || first == b'\'') {
            let inner = &trimmed[1..trimmed.len() - 1];
            return if first == b'"' {
                unescape_double(inner)
            } else {
                inner.to_string()
            };
        }
    }
    trimmed.to_string()
}

fn unescape_double(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn push_line(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push_str(": ");
    out.push_str(&quote_value(value));
    out.push('\n');
}

fn quote_value(value: &str) -> String {
    if value.is_empty() || value.contains(':') || value.contains('#') || is_quoted_pair(value) {
        let mut quoted = String::with_capacity(value.len() + 2);
        quoted.push('"');
        for c in value.chars() {
            match c {
                '\\' => quoted.push_str("\\\\"),
                '"' => quoted.push_str("\\\""),
                other => quoted.push(other),
            }
        }
        quoted.push('"');
        quoted
    } else {
        value.to_string()
    }
}

/// True when `value` starts and ends with a matching single or double quote,
/// so rendering it unquoted would make [`parse_value`] strip them.
fn is_quoted_pair(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && bytes[0] == bytes[bytes.len() - 1]
        && (bytes[0] == b'"' || bytes[0] == b'\'')
}
