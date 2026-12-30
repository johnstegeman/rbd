//! Formula files (ADR 0018; spec "Formula files" and "Pour -> Variables").
//!
//! A formula is a TOML file in bd's formula format, read in a strict subset:
//! unknown keys at any level, a `type` other than `workflow`, a non-human gate
//! type, a duplicate step id, an unknown/self/cyclic `needs`, a `molecule` step
//! type, a priority outside 0..=4, an undeclared `{{var}}`, a `step:` label and
//! a name that does not match the file base are all [`Error::Validation`]
//! (exit 6) naming the offender.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::gates::GATE_TYPES;
use crate::issues::{DEFAULT_PRIORITY, DEFAULT_TYPE, TYPES};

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

/// A step's `[steps.gate]` table: exactly one key, `type`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateSpec {
    pub type_: String,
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
}

/// Parse and validate the text of the formula file found under `name` (the
/// file base before `.formula.toml`). Every failure is [`Error::Validation`]
/// naming the offending key, step id or variable.
pub fn parse_formula(name: &str, text: &str) -> Result<Formula> {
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
            if !GATE_TYPES.contains(&gate.r#type.as_str()) {
                return Err(Error::Validation(format!(
                    "formula {name}: step {:?}: gate type {:?} is not supported",
                    step.id, gate.r#type
                )));
            }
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
                gate: step.gate.map(|gate| GateSpec { type_: gate.r#type }),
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

/// Variable references in `text`: the inside of each `{{` ... `}}` pair.
fn variable_refs(text: &str) -> Vec<&str> {
    let mut refs = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                refs.push(&after[..end]);
                rest = &after[end + 2..];
            }
            None => break,
        }
    }
    refs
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
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let key = &after[..end];
                out.push_str(&rest[..start]);
                match values.get(key) {
                    Some(value) => out.push_str(value),
                    None => {
                        out.push_str("{{");
                        out.push_str(key);
                        out.push_str("}}");
                    }
                }
                rest = &after[end + 2..];
            }
            None => break,
        }
    }
    out.push_str(rest);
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
