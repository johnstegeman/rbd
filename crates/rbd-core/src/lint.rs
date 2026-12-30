//! `rbd lint`: per-issue findings for missing required sections (ADR 0019).
//!
//! Findings are data: the command exits 0 whether or not any exist. Wisps
//! (`Wisp` notes) and gates (`Gate` notes) are never linted, because
//! `MATCH (i:Issue)` never reaches them.

use std::collections::BTreeMap;

use relate::{Connection, Value};
use serde::Serialize;

use crate::config::{lint_sections, Config, LINT_SECTIONS};
use crate::error::{Error, Result};
use crate::issues::{
    check_type, opt_i64, opt_str, resolve_issue_id_refusing_wisp, run, text, IdMode,
    DEFAULT_PRIORITY, STATUSES,
};

/// The built-in rule: `acceptance` must be non-empty on these types.
pub const LINTED_TYPES: &[&str] = &[
    "task", "bug", "feature", "epic", "story", "spike", "decision",
];

/// The section the built-in rule requires on [`LINTED_TYPES`].
pub const DEFAULT_LINT_SECTION: &str = "acceptance";

/// The lint rules: the required sections of each issue type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LintRules {
    per_type: BTreeMap<String, Vec<String>>,
}

impl LintRules {
    /// The built-in rules only: `acceptance` on task, bug, feature, epic,
    /// story, spike and decision; none on chore, molecule or any other type.
    pub fn defaults() -> LintRules {
        let mut per_type: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for type_ in LINTED_TYPES {
            per_type.insert((*type_).to_string(), vec![DEFAULT_LINT_SECTION.to_string()]);
        }
        LintRules { per_type }
    }

    /// The built-ins plus the `lint_sections_<type>` keys of `config.yaml`,
    /// additive only (ADR 0019): they never relax a built-in rule. A bad key
    /// is exit 6 naming the key; only `lint` calls this, so a typo there
    /// never breaks any other command.
    pub fn from_config(config: &Config) -> Result<LintRules> {
        let mut rules = LintRules::defaults();
        for (type_, sections) in lint_sections(config)? {
            let entry = rules.per_type.entry(type_).or_default();
            for section in sections {
                if !entry.contains(&section) {
                    entry.push(section);
                }
            }
        }
        Ok(rules)
    }

    /// The sections `type_` must have, in rule order: the built-in
    /// `acceptance` first, then the configured extras in key order. Empty for
    /// a type with no rule.
    pub fn required(&self, type_: &str) -> &[String] {
        self.per_type.get(type_).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// The `lint` arguments: non-empty `ids` is id mode (lint exactly those);
/// otherwise set mode selects by `status` (`open` by default, `all` for every
/// status) and `type_`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LintFilter {
    pub ids: Vec<String>,
    pub status: Option<String>,
    pub type_: Option<String>,
}

/// One issue with findings. `missing` is always present (never null) and
/// `warnings` is its length.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LintResult {
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub missing: Vec<String>,
    pub warnings: usize,
}

/// The `lint` result: `total` is the sum of `warnings`, `issues` the count of
/// issues with findings, `checked` the count of linted issues, and `results`
/// holds only the issues with at least one finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LintReport {
    pub total: usize,
    pub issues: usize,
    pub checked: usize,
    pub results: Vec<LintResult>,
}

/// One candidate row before the section check.
struct Candidate {
    id: String,
    title: String,
    type_: String,
    priority: i64,
    created_at: String,
}

/// Lint the selected issues against `rules` and return the findings. Status
/// other than `all` must be one of [`STATUSES`] (exit 2); the type filter must
/// be one of [`TYPES`] (exit 2). In id mode an unknown id is exit 3 for the
/// whole call and a wisp id is exit 6; `status` and `type_` are still
/// validated but do not filter the given ids. Set mode lints open issues by
/// default (`all` for every status), in `list` order (priority, then
/// `created_at`, then id); id mode keeps the order the ids were given.
pub fn lint_issues(
    conn: &mut Connection,
    rules: &LintRules,
    filter: &LintFilter,
) -> Result<LintReport> {
    if let Some(status) = &filter.status {
        if status != "all" && !STATUSES.contains(&status.as_str()) {
            return Err(Error::Usage(format!(
                "unknown status {status:?}; expected one of {}, or all",
                STATUSES.join(", ")
            )));
        }
    }
    if let Some(type_) = &filter.type_ {
        check_type(type_)?;
    }

    let candidates = if filter.ids.is_empty() {
        set_candidates(conn, filter)?
    } else {
        id_candidates(conn, &filter.ids)?
    };
    let checked = candidates.len();

    // Only the issues whose type has a rule need their sections read.
    let needing: Vec<String> = candidates
        .iter()
        .filter(|candidate| !rules.required(&candidate.type_).is_empty())
        .map(|candidate| candidate.id.clone())
        .collect();
    let sections = read_sections(conn, &needing)?;

    let mut results: Vec<LintResult> = Vec::new();
    for candidate in &candidates {
        let required = rules.required(&candidate.type_);
        if required.is_empty() {
            continue;
        }
        let empty = sections.get(&candidate.id).cloned().unwrap_or_default();
        let missing: Vec<String> = required
            .iter()
            .filter(|section| section_is_missing(&empty, section))
            .cloned()
            .collect();
        if missing.is_empty() {
            continue;
        }
        results.push(LintResult {
            id: candidate.id.clone(),
            title: candidate.title.clone(),
            type_: candidate.type_.clone(),
            warnings: missing.len(),
            missing,
        });
    }
    let total: usize = results.iter().map(|result| result.warnings).sum();
    Ok(LintReport {
        total,
        issues: results.len(),
        checked,
        results,
    })
}

/// Set mode: the issues the status and type filters select, in `list` order
/// (priority, then `created_at`, then id).
fn set_candidates(conn: &mut Connection, filter: &LintFilter) -> Result<Vec<Candidate>> {
    let mut conditions: Vec<&str> = Vec::new();
    let mut bound: BTreeMap<String, Value> = BTreeMap::new();
    let status = filter.status.as_deref().unwrap_or("open");
    if status != "all" {
        conditions.push("i.status = $status");
        bound.insert("status".to_string(), text(status));
    }
    if let Some(type_) = &filter.type_ {
        conditions.push("i.type = $type");
        bound.insert("type".to_string(), text(type_));
    }
    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conditions.join(" AND "))
    };
    let cypher = format!("MATCH (i:Issue){where_clause} {CANDIDATE_RETURN}");
    let rows = run(conn, &cypher, bound)?;
    let mut candidates: Vec<(i64, String, Candidate)> = rows
        .rows
        .iter()
        .map(|row| candidate_from_row(row))
        .map(|candidate| (candidate.priority, candidate.created_at.clone(), candidate))
        .collect();
    candidates.sort_by(|a, b| (a.0, &a.1, &a.2.id).cmp(&(b.0, &b.1, &b.2.id)));
    Ok(candidates.into_iter().map(|(_, _, c)| c).collect())
}

/// Id mode: resolve every id (unknown is exit 3, a wisp is exit 6) and keep
/// the order the ids were given.
fn id_candidates(conn: &mut Connection, inputs: &[String]) -> Result<Vec<Candidate>> {
    let mut ids: Vec<String> = Vec::with_capacity(inputs.len());
    for input in inputs {
        // A wisp id is refused (exit 6) and the message names it, so a caller
        // with several ids learns which one is not an issue.
        let refusal = format!("lint is for issues: {input} is a wisp");
        ids.push(resolve_issue_id_refusing_wisp(
            conn,
            input,
            IdMode::Read,
            &refusal,
        )?);
    }
    let rows = run(
        conn,
        &format!("MATCH (i:Issue) WHERE i.name IN $ids {CANDIDATE_RETURN}"),
        BTreeMap::from([(
            "ids".to_string(),
            Value::List(std::sync::Arc::new(ids.iter().map(|id| text(id)).collect())),
        )]),
    )?;
    let mut by_id: BTreeMap<String, Candidate> = rows
        .rows
        .iter()
        .map(|row| candidate_from_row(row))
        .map(|candidate| (candidate.id.clone(), candidate))
        .collect();
    let mut candidates = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(candidate) = by_id.remove(&id) {
            candidates.push(candidate);
        }
    }
    Ok(candidates)
}

/// The candidate columns, in the order [`candidate_from_row`] reads them.
const CANDIDATE_RETURN: &str = "RETURN i.name, i.title, i.type, i.status, i.priority, i.created_at";

fn candidate_from_row(row: &[Value]) -> Candidate {
    Candidate {
        id: row.first().and_then(opt_str).unwrap_or_default(),
        title: row.get(1).and_then(opt_str).unwrap_or_default(),
        type_: row.get(2).and_then(opt_str).unwrap_or_default(),
        priority: row.get(4).and_then(opt_i64).unwrap_or(DEFAULT_PRIORITY),
        created_at: row.get(5).and_then(opt_str).unwrap_or_default(),
    }
}

/// The four section bodies of each id, keyed by section name; a section the
/// note does not store is absent, which `section_is_missing` treats as empty.
fn read_sections(
    conn: &mut Connection,
    ids: &[String],
) -> Result<BTreeMap<String, BTreeMap<String, String>>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = run(
        conn,
        "MATCH (i:Issue) WHERE i.name IN $ids RETURN i.name, i.description, \
         i.design, i.acceptance, i.notes",
        BTreeMap::from([(
            "ids".to_string(),
            Value::List(std::sync::Arc::new(ids.iter().map(|id| text(id)).collect())),
        )]),
    )?;
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for row in &rows.rows {
        let Some(id) = row.first().and_then(opt_str) else {
            continue;
        };
        let mut sections = BTreeMap::new();
        for (index, name) in LINT_SECTIONS.iter().enumerate() {
            let body = row.get(index + 1).and_then(opt_str).unwrap_or_default();
            sections.insert((*name).to_string(), body);
        }
        out.insert(id, sections);
    }
    Ok(out)
}

/// A required section is missing when its body is empty after trimming.
fn section_is_missing(sections: &BTreeMap<String, String>, section: &str) -> bool {
    sections
        .get(section)
        .map(|body| body.trim().is_empty())
        .unwrap_or(true)
}
