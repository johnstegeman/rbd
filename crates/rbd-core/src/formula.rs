//! Formula files (ADR 0018; spec "Formula files", "Pour -> Variables" and
//! "Search and `formula list`").
//!
//! A formula is a TOML file in bd's formula format, read in a strict subset:
//! unknown keys at any level, a `type` other than `workflow`, a gate the
//! shared gate rules refuse (`gates::validate_fields`), a duplicate step id, an
//! unknown/self/cyclic `needs`, a `molecule` step
//! type, a priority outside 0..=4, an undeclared `{{var}}`, a `step:` label and
//! a name that does not match the file base are all [`Error::Validation`]
//! (exit 6) naming the offender.
//!
//! The file is found by name on the formula search path ([`formula_dirs`]) or
//! named directly; [`list_formulas`] lists every file on that path.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::gates::GateFields;
use crate::issues::{DEFAULT_PRIORITY, DEFAULT_TYPE, TYPES};

/// The suffix a formula file's name carries; the name is the base before it.
const FORMULA_SUFFIX: &str = ".formula.toml";

/// One formula file: its name (the file base before `.formula.toml`), optional
/// description, version as a string (an integer `3` becomes `"3"`), declared
/// variables and steps in file order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Formula {
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub vars: BTreeMap<String, VarDef>,
    pub steps: Vec<Step>,
}

/// One declared variable under `[vars.<name>]`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VarDef {
    pub description: Option<String>,
    pub required: bool,
    pub default: Option<String>,
}

/// One `[[steps]]` entry, before defaults and `{{var}}` substitution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    /// `None` means the default issue type `task`.
    pub type_: Option<String>,
    /// `None` means the default priority 2.
    pub priority: Option<i64>,
    pub labels: Vec<String>,
    pub needs: Vec<String>,
    pub gate: Option<GateSpec>,
}

/// A step's `[steps.gate]` table: `type` and the optional `timeout` and
/// `await_id` (`docs/superpowers/specs/2026-12-30-gate-types-design.md`). All
/// three are literals: `{{var}}` is never substituted in them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateSpec {
    pub type_: String,
    pub timeout: Option<String>,
    pub await_id: Option<String>,
}

/// One step after `resolve`: defaults filled and `{{var}}` substituted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStep {
    pub key: String,
    pub title: String,
    pub description: Option<String>,
    pub type_: String,
    pub priority: i64,
    pub labels: Vec<String>,
    pub needs: Vec<String>,
    pub gate: Option<GateSpec>,
}

/// A formula after `resolve`: the pour input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFormula {
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub steps: Vec<ResolvedStep>,
}

// --- the TOML shape --------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFormula {
    formula: String,
    description: Option<String>,
    version: Option<RawVersion>,
    #[serde(rename = "type")]
    r#type: Option<String>,
    #[serde(default)]
    vars: BTreeMap<String, RawVar>,
    #[serde(default)]
    steps: Vec<RawStep>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawVersion {
    Int(i64),
    Str(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVar {
    description: Option<String>,
    #[serde(default)]
    required: bool,
    default: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    id: String,
    title: String,
    description: Option<String>,
    #[serde(rename = "type")]
    r#type: Option<String>,
    priority: Option<i64>,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    needs: Vec<String>,
    gate: Option<RawGate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGate {
    #[serde(rename = "type")]
    r#type: String,
    #[serde(default)]
    timeout: Option<String>,
    #[serde(default)]
    await_id: Option<String>,
}

/// Refuse an unknown key at any level before serde does, naming the step id for
/// a key inside a `[[steps]]` entry or its `[steps.gate]` table (spec "Formula
/// files": the message names the key and the step id when it is a step key).
// The key lists below are string literals, so they duplicate the fields of the
// `Raw*` structs: keep them in step with `RawFormula`, `RawVar`, `RawStep` and
// `RawGate` (a field added to one must be added here too).
fn check_unknown_keys(name: &str, value: &toml::Value) -> Result<()> {
    let Some(table) = value.as_table() else {
        return Ok(());
    };
    for key in table.keys() {
        if !matches!(
            key.as_str(),
            "formula" | "description" | "version" | "type" | "vars" | "steps"
        ) {
            return Err(Error::Validation(format!(
                "formula {name}: unknown key {key:?}"
            )));
        }
    }
    if let Some(vars) = table.get("vars").and_then(toml::Value::as_table) {
        for (var, def) in vars {
            let Some(def) = def.as_table() else {
                continue;
            };
            for key in def.keys() {
                if !matches!(key.as_str(), "description" | "required" | "default") {
                    return Err(Error::Validation(format!(
                        "formula {name}: var {var:?}: unknown key {key:?}"
                    )));
                }
            }
        }
    }
    if let Some(steps) = table.get("steps").and_then(toml::Value::as_array) {
        for step in steps {
            let Some(step) = step.as_table() else {
                continue;
            };
            let id = step.get("id").and_then(toml::Value::as_str);
            for key in step.keys() {
                if !matches!(
                    key.as_str(),
                    "id" | "title"
                        | "description"
                        | "type"
                        | "priority"
                        | "labels"
                        | "needs"
                        | "gate"
                ) {
                    return Err(unknown_step_key(name, id, key));
                }
            }
            if let Some(gate) = step.get("gate").and_then(toml::Value::as_table) {
                for key in gate.keys() {
                    if !matches!(key.as_str(), "type" | "timeout" | "await_id") {
                        return Err(unknown_step_key(name, id, key));
                    }
                }
            }
        }
    }
    Ok(())
}

fn unknown_step_key(name: &str, id: Option<&str>, key: &str) -> Error {
    match id {
        Some(id) => Error::Validation(format!("formula {name}: step {id:?}: unknown key {key:?}")),
        None => Error::Validation(format!("formula {name}: step entry: unknown key {key:?}")),
    }
}

/// Refuse a formula name that could leave the formula search path.
///
/// The name is joined onto each search directory as `<dir>/<name>.formula.toml`,
/// so it may only be a plain file base: ASCII letters, digits, `.`, `_` and
/// `-`, not empty, and neither `.` nor `..`. A name that breaks any of these is
/// [`Error::Usage`] (exit 2), never a lookup: the check runs before any
/// directory is read, so a name like `../../x` cannot probe outside the search
/// path.
pub fn validate_formula_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(Error::Usage("formula name must not be empty".to_string()));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(Error::Usage(format!(
            "formula name {name:?} must not contain a path separator"
        )));
    }
    if name == "." || name == ".." {
        return Err(Error::Usage(format!(
            "formula name {name:?} is not a valid formula name"
        )));
    }
    if let Some(bad) = name
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
    {
        return Err(Error::Usage(format!(
            "formula name {name:?} contains {bad:?}; a formula name may only hold \
             letters, digits, '.', '_' and '-'"
        )));
    }
    Ok(())
}

/// Parse and validate the text of the formula file found under `name` (the
/// file base before `.formula.toml`). Every failure is [`Error::Validation`]
/// naming the offending key, step id or variable.
pub fn parse_formula(name: &str, text: &str) -> Result<Formula> {
    // The unknown-key check runs over the parsed table first so a bad key
    // inside a `[[steps]]` entry or its `[steps.gate]` table names the step id,
    // which `deny_unknown_fields`'s own error cannot say.
    let value: toml::Value =
        toml::from_str(text).map_err(|err| Error::Validation(format!("formula {name}: {err}")))?;
    check_unknown_keys(name, &value)?;
    let raw: RawFormula =
        toml::from_str(text).map_err(|err| Error::Validation(format!("formula {name}: {err}")))?;

    if raw.formula.is_empty() {
        return Err(Error::Validation(format!(
            "formula {name}: formula key must not be empty"
        )));
    }
    if raw.formula != name {
        return Err(Error::Validation(format!(
            "formula {name}: formula key {:?} does not match the file name {name:?}",
            raw.formula
        )));
    }
    if let Some(type_) = &raw.r#type {
        if type_ != "workflow" {
            return Err(Error::Validation(format!(
                "formula {name}: type {type_:?} is not supported; only \"workflow\" is allowed"
            )));
        }
    }
    if raw.steps.is_empty() {
        return Err(Error::Validation(format!(
            "formula {name}: steps must contain at least one step"
        )));
    }

    let declared: BTreeSet<&str> = raw.vars.keys().map(String::as_str).collect();
    if let Some(description) = &raw.description {
        check_interpolations(name, "description", description, &declared)?;
    }

    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for step in &raw.steps {
        if !valid_step_id(&step.id) {
            return Err(Error::Validation(format!(
                "formula {name}: step id {:?} is not a valid step id \
                 (lowercase letters, digits, '_' and '-', starting with a letter or digit, at most 64 characters)",
                step.id
            )));
        }
        if step.title.trim().is_empty() {
            return Err(Error::Validation(format!(
                "formula {name}: step {:?}: title must not be empty",
                step.id
            )));
        }
        if !ids.insert(step.id.as_str()) {
            return Err(Error::Validation(format!(
                "formula {name}: duplicate step id {:?}",
                step.id
            )));
        }
        if let Some(type_) = &step.r#type {
            if type_ == "molecule" {
                return Err(Error::Validation(format!(
                    "formula {name}: step {:?}: type \"molecule\" is not allowed for a step",
                    step.id
                )));
            }
            if !TYPES.contains(&type_.as_str()) {
                return Err(Error::Validation(format!(
                    "formula {name}: step {:?}: unknown type {type_:?}",
                    step.id
                )));
            }
        }
        if let Some(priority) = step.priority {
            if !(0..=4).contains(&priority) {
                return Err(Error::Validation(format!(
                    "formula {name}: step {:?}: priority {priority} is outside 0..=4",
                    step.id
                )));
            }
        }
        for label in &step.labels {
            if label.starts_with("step:") {
                return Err(Error::Validation(format!(
                    "formula {name}: step {:?}: label {label:?} uses the reserved step: prefix",
                    step.id
                )));
            }
        }
        if let Some(gate) = &step.gate {
            // One shared validator with `gate add`; a refusal here is exit 6
            // naming the formula and the step id.
            crate::gates::validate_fields(&GateFields {
                type_: gate.r#type.clone(),
                timeout: gate.timeout.clone(),
                await_id: gate.await_id.clone(),
            })
            .map_err(|err| {
                Error::Validation(format!("formula {name}: step {:?}: {err}", step.id))
            })?;
        }
        check_interpolations(
            name,
            &format!("step {:?} title", step.id),
            &step.title,
            &declared,
        )?;
        if let Some(description) = &step.description {
            check_interpolations(
                name,
                &format!("step {:?} description", step.id),
                description,
                &declared,
            )?;
        }
    }

    let mut edges: Vec<(String, String)> = Vec::new();
    for step in &raw.steps {
        for need in &step.needs {
            if need == &step.id {
                return Err(Error::Validation(format!(
                    "formula {name}: step {:?} needs itself",
                    step.id
                )));
            }
            if !ids.contains(need.as_str()) {
                return Err(Error::Validation(format!(
                    "formula {name}: step {:?} needs unknown step {need:?}",
                    step.id
                )));
            }
            edges.push((need.clone(), step.id.clone()));
        }
    }
    let cycles = crate::deps::find_cycles(&edges);
    if let Some(cycle) = cycles.first() {
        return Err(Error::Validation(format!(
            "formula {name}: needs cycle: {}",
            cycle.join(" -> ")
        )));
    }

    Ok(Formula {
        name: name.to_string(),
        description: raw.description,
        version: raw.version.map(|version| match version {
            RawVersion::Int(value) => value.to_string(),
            RawVersion::Str(value) => value,
        }),
        vars: raw
            .vars
            .into_iter()
            .map(|(key, var)| {
                (
                    key,
                    VarDef {
                        description: var.description,
                        required: var.required,
                        default: var.default,
                    },
                )
            })
            .collect(),
        steps: raw
            .steps
            .into_iter()
            .map(|step| Step {
                id: step.id,
                title: step.title,
                description: step.description,
                type_: step.r#type,
                priority: step.priority,
                labels: step.labels,
                needs: step.needs,
                gate: step.gate.map(|gate| GateSpec {
                    type_: gate.r#type,
                    timeout: gate.timeout,
                    await_id: gate.await_id,
                }),
            })
            .collect(),
    })
}

/// A step id: lowercase ASCII letters, digits, `_` and `-`, starting with a
/// letter or digit, at most 64 characters (builder call).
fn valid_step_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 64 {
        return false;
    }
    let mut chars = id.chars();
    let first = chars.next().expect("non-empty");
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Each `{{key}}` in `text`: its byte span (`start`, `end` exclusive, covering
/// the braces) and the key inside. An unterminated `{{` ends the scan.
fn interpolations(text: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut rest = text;
    let mut offset = 0usize;
    std::iter::from_fn(move || {
        let start = rest.find("{{")?;
        let after_start = start + 2;
        let after = &rest[after_start..];
        let end = after.find("}}")?;
        let key = &after[..end];
        let span_start = offset + start;
        let span_end = span_start + 2 + end + 2;
        rest = &after[end + 2..];
        offset = span_end;
        Some((span_start, span_end, key))
    })
}

/// Variable references in `text`: the inside of each `{{` ... `}}` pair.
fn variable_refs(text: &str) -> Vec<&str> {
    interpolations(text).map(|(_, _, key)| key).collect()
}

fn check_interpolations(
    name: &str,
    where_: &str,
    text: &str,
    declared: &BTreeSet<&str>,
) -> Result<()> {
    for var in variable_refs(text) {
        if !declared.contains(var) {
            return Err(Error::Validation(format!(
                "formula {name}: {where_} refers to undeclared variable {var:?}"
            )));
        }
    }
    Ok(())
}

/// Replace each `{{name}}` whose `name` is in `values` with its value once;
/// values are never re-scanned (Review Focus 1).
fn substitute(text: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    for (start, end, key) in interpolations(text) {
        out.push_str(&text[last..start]);
        match values.get(key) {
            Some(value) => out.push_str(value),
            None => out.push_str(&text[start..end]),
        }
        last = end;
    }
    out.push_str(&text[last..]);
    out
}

/// Substitute `{{var}}` in the formula description and each step title and
/// description, check the given variables against the declarations and fill
/// defaults.
///
/// A key given twice is [`Error::Usage`] (exit 2); a key the formula does not
/// declare and a required variable that is missing or explicitly empty are
/// [`Error::Validation`] (exit 6). An unset non-required variable without a
/// default is the empty string.
pub fn resolve(formula: &Formula, given: &[(String, String)]) -> Result<ResolvedFormula> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (key, _) in given {
        if !seen.insert(key.as_str()) {
            return Err(Error::Usage(format!(
                "formula {}: variable {key:?} was given more than once",
                formula.name
            )));
        }
        if !formula.vars.contains_key(key) {
            return Err(Error::Validation(format!(
                "formula {}: variable {key:?} is not declared",
                formula.name
            )));
        }
    }
    let given_by_key: BTreeMap<&str, &str> = given
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();

    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for (key, def) in &formula.vars {
        let value = match given_by_key.get(key.as_str()) {
            Some(value) => (*value).to_string(),
            None => def.default.clone().unwrap_or_default(),
        };
        if def.required && value.is_empty() {
            return Err(Error::Validation(format!(
                "formula {}: required variable {key:?} is missing or empty",
                formula.name
            )));
        }
        values.insert(key.clone(), value);
    }

    Ok(ResolvedFormula {
        name: formula.name.clone(),
        description: formula
            .description
            .as_deref()
            .map(|description| substitute(description, &values)),
        version: formula.version.clone(),
        steps: formula
            .steps
            .iter()
            .map(|step| ResolvedStep {
                key: step.id.clone(),
                title: substitute(&step.title, &values),
                description: step
                    .description
                    .as_deref()
                    .map(|description| substitute(description, &values)),
                type_: step
                    .type_
                    .clone()
                    .unwrap_or_else(|| DEFAULT_TYPE.to_string()),
                priority: step.priority.unwrap_or(DEFAULT_PRIORITY),
                labels: step.labels.clone(),
                needs: step.needs.clone(),
                gate: step.gate.clone(),
            })
            .collect(),
    })
}

// --- search and listing ------------------------------------------------

/// One row of `rbd formula list`: one file found on the search path, with its
/// description and version (`None` when the file has none or does not parse),
/// the directory that holds it and whether an earlier hit of the same name
/// shadows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FormulaHit {
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub source: String,
    pub shadowed: bool,
}

/// Split a `RBD_FORMULA_PATH` value on `sep` (`:` on Unix, `;` on Windows);
/// empty segments are dropped.
pub fn split_formula_path(value: &str, sep: char) -> Vec<PathBuf> {
    value
        .split(sep)
        .filter(|segment| !segment.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// The directories searched for a formula, in order: each `RBD_FORMULA_PATH`
/// entry (a relative entry resolves against the working directory), then
/// `<store>/formulas/`, then `~/.rbd/formulas/` (skipped when the account home
/// cannot be found). `store` is the `.rbd` directory. The list is the whole
/// search path; a directory that does not exist or is not a directory is
/// skipped while searching, not here.
pub fn formula_dirs(store: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let sep = if cfg!(windows) { ';' } else { ':' };
    if let Some(value) = std::env::var_os("RBD_FORMULA_PATH") {
        let value = value.to_string_lossy();
        let cwd = std::env::current_dir().ok();
        for entry in split_formula_path(&value, sep) {
            let dir = match &cwd {
                Some(cwd) if entry.is_relative() => cwd.join(entry),
                _ => entry,
            };
            dirs.push(dir);
        }
    }
    dirs.push(store.join("formulas"));
    if let Some(home) = crate::resolve::account_home_dir() {
        dirs.push(home.join(".rbd").join("formulas"));
    }
    dirs
}

/// Whether the search can read `dir`: a missing path, a regular file and a
/// directory that cannot be read are all skipped.
fn searchable(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok()
}

/// The directories on [`formula_dirs`] with duplicates removed: a directory
/// whose canonical path was already seen is skipped, so the same directory
/// named twice on the search path (an `RBD_FORMULA_PATH` entry repeated, or
/// naming `<store>/formulas`) is searched once instead of shadowing itself. A
/// directory that cannot be canonicalised is keyed by its own path.
fn unique_dirs(dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut unique = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if seen.insert(key) {
            unique.push(dir);
        }
    }
    unique
}

/// Search [`formula_dirs`] for `<name>.formula.toml`; the first hit wins. The
/// name is checked first by [`validate_formula_name`] so no caller can search
/// with a name that leaves the search path. No hit anywhere is
/// [`Error::NotFound`] (exit 3) naming every candidate directory on the search
/// path, marking the ones that cannot be read (missing, not a directory or
/// unreadable).
pub fn find_formula(store: &Path, name: &str) -> Result<PathBuf> {
    validate_formula_name(name)?;
    let file = format!("{name}{FORMULA_SUFFIX}");
    let candidates = unique_dirs(formula_dirs(store));
    for dir in candidates.iter().filter(|dir| searchable(dir)) {
        let candidate = dir.join(&file);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(Error::NotFound(not_found_message(name, &candidates)))
}

/// Why a candidate directory on the search path could not be searched, for the
/// not-found message: `None` when it can be read.
fn unreadable_mark(dir: &Path) -> Option<&'static str> {
    if searchable(dir) {
        None
    } else if !dir.exists() {
        Some("does not exist")
    } else if !dir.is_dir() {
        Some("not a directory")
    } else {
        Some("cannot be read")
    }
}

/// The exit-3 message: every candidate directory on the search path in
/// [`formula_dirs`] order, each unreadable one marked with the reason (a typo
/// in `RBD_FORMULA_PATH` is how a candidate comes to be missing).
fn not_found_message(name: &str, candidates: &[PathBuf]) -> String {
    let dirs: Vec<String> = candidates
        .iter()
        .map(|dir| match unreadable_mark(dir) {
            Some(mark) => format!("{} ({mark})", dir.display()),
            None => dir.display().to_string(),
        })
        .collect();
    format!("formula \"{name}\" not found in: {}", dirs.join(", "))
}

/// Read and validate the formula file at `path` under `name`. A missing file
/// is [`Error::NotFound`] (exit 3); any other read failure is
/// [`Error::Unexpected`] (exit 1); a file outside the strict subset is
/// [`Error::Validation`] (exit 6).
pub fn read_formula_file(path: &Path, name: &str) -> Result<Formula> {
    let text = std::fs::read_to_string(path).map_err(|err| match err.kind() {
        // Only a file that is really gone is exit 3. Windows reports a
        // directory read as NotFound too, so check that the path does not
        // exist: a directory, or any other existing path that cannot be read,
        // is exit 1.
        std::io::ErrorKind::NotFound if !path.exists() => {
            Error::NotFound(format!("{} not found", path.display()))
        }
        _ => Error::Unexpected(format!("cannot read {}: {err}", path.display())),
    })?;
    parse_formula(name, &text)
}

/// Every `<name>.formula.toml` file on [`formula_dirs`], one row per file:
/// ordered by name, then by search order, the first hit of a name not
/// shadowed and every later hit shadowed. A file that does not parse is listed
/// with a null description and version: this function never fails on a broken
/// file (the error surfaces when pouring it).
pub fn list_formulas(store: &Path) -> Result<Vec<FormulaHit>> {
    // name -> (search position, directory, path) for every file found, one
    // per file.
    let mut found: BTreeMap<String, Vec<(usize, PathBuf, PathBuf)>> = BTreeMap::new();
    for (position, dir) in unique_dirs(formula_dirs(store)).into_iter().enumerate() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(file) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(name) = file.strip_suffix(FORMULA_SUFFIX) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            found
                .entry(name.to_string())
                .or_default()
                .push((position, dir.clone(), path));
        }
    }

    let mut hits = Vec::new();
    for (name, mut files) in found {
        files.sort_by_key(|(position, _, _)| *position);
        for (hit_index, (_, dir, path)) in files.into_iter().enumerate() {
            let parsed = read_formula_file(&path, &name).ok();
            hits.push(FormulaHit {
                name: name.clone(),
                description: parsed.as_ref().and_then(|f| f.description.clone()),
                version: parsed.as_ref().and_then(|f| f.version.clone()),
                source: dir.to_string_lossy().into_owned(),
                shadowed: hit_index > 0,
            });
        }
    }
    Ok(hits)
}
