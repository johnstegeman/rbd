//! Molecules (ADR 0018; spec "Data model" and "Pour"). `mol pour` turns a
//! formula into a molecule: a root Issue of type `molecule`, one child Issue
//! per formula step with the dotted ids `<root>.1`, `<root>.2`, …, a `BLOCKS`
//! edge per `needs` entry and a human gate on every gated step.
//!
//! The whole molecule is built in memory first, so a validation failure writes
//! nothing, and the writes then run in the caller's one transaction (the
//! caller holds the store lock and commits).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use relate::{Connection, Value};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::formula::{
    find_formula, read_formula_file, resolve, Formula, ResolvedFormula, ResolvedStep,
};
use crate::gates::{add_gate, update_gate_metadata};
use crate::ids::{child_id, generate_id, random_nonce};
use crate::issues::{
    create_note, normalise_labels, opt_str, params, run, text, NewIssue, NewNote, DEFAULT_PRIORITY,
    MOLECULE_TYPE,
};
use crate::metadata::{apply, diff_props};

/// The metadata key every note of a molecule carries: the formula's name.
const FORMULA_KEY: &str = "mol.formula";

/// The metadata key a molecule whose formula states a version carries.
const FORMULA_VERSION_KEY: &str = "mol.formula_version";

/// The metadata key a molecule step's gate carries: the formula step id.
const GATE_STEP_KEY: &str = "step";

/// The label prefix the pour itself mints (`step:<formula step id>`): a label
/// given by the caller or a formula that starts with it is refused.
const STEP_LABEL_PREFIX: &str = "step:";

/// How to pour: the formula to read, its variables, the labels for the whole
/// molecule and whether to stop before writing.
#[derive(Debug, Clone, Default)]
pub struct PourRequest {
    pub name: String,
    /// `Some` reads that one file instead of searching the formula path.
    pub file: Option<PathBuf>,
    pub vars: Vec<(String, String)>,
    pub labels: Vec<String>,
    pub dry_run: bool,
}

/// One poured step: its formula step id, the minted issue id (`None` on a dry
/// run), its substituted title and the id of its gate (`None` when it has
/// none or on a dry run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PouredStep {
    pub key: String,
    pub id: Option<String>,
    pub title: String,
    pub gate_id: Option<String>,
}

/// The JSON `data` of `mol pour`: the root id (`None` on a dry run), the
/// formula name and the steps in formula order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PourOutcome {
    pub root: Option<String>,
    pub formula: String,
    pub steps: Vec<PouredStep>,
}

/// A step of the molecule planned in memory: the resolved formula step, the
/// minted id and the normalised labels.
struct PlannedStep<'a> {
    step: &'a ResolvedStep,
    id: String,
    labels: Vec<String>,
}

/// Read (or find and read) the formula, resolve the variables and build the
/// molecule in the caller's transaction. `store` is the .rbd directory (for
/// the formula search).
///
/// A `dry_run` does everything except the write: the formula is read and
/// validated, the variables resolved, the labels normalised and the ids
/// minted (read-only), and the outcome carries the same shape with every id
/// `None`.
pub fn mol_pour(
    conn: &mut Connection,
    store: &Path,
    req: &PourRequest,
    prefix: &str,
    actor: &str,
    now: &str,
) -> Result<PourOutcome> {
    let formula = read_formula(store, req)?;
    let resolved = resolve(&formula, &req.vars)?;
    check_labels(&req.labels)?;
    let root_labels = normalise_labels(req.labels.iter())?;
    let metadata = molecule_metadata(&resolved)?;
    let existing = existing_issue_ids(conn)?;
    let root = generate_id(
        prefix,
        &resolved.name,
        now,
        &random_nonce(),
        existing.len() as u64,
        &|candidate| Ok(existing.contains(candidate)),
    )?;

    // Steps in formula order: `<root>.1`, `<root>.2`, …, each new id fed back
    // into the taken list so a collision would move the number on.
    let mut taken: Vec<String> = Vec::new();
    let mut planned: Vec<PlannedStep<'_>> = Vec::with_capacity(resolved.steps.len());
    for step in &resolved.steps {
        check_labels(&step.labels)?;
        let id = child_id(&root, &taken)?;
        taken.push(id.clone());
        let mut labels: Vec<String> = vec![format!("{STEP_LABEL_PREFIX}{}", step.key)];
        labels.extend(step.labels.iter().cloned());
        labels.extend(req.labels.iter().cloned());
        planned.push(PlannedStep {
            step,
            id,
            labels: normalise_labels(labels.iter())?,
        });
    }

    if req.dry_run {
        return Ok(PourOutcome {
            root: None,
            formula: resolved.name.clone(),
            steps: planned
                .iter()
                .map(|planned| PouredStep {
                    key: planned.step.key.clone(),
                    id: None,
                    title: planned.step.title.clone(),
                    gate_id: None,
                })
                .collect(),
        });
    }

    write_note(
        conn,
        &root,
        &resolved.name,
        resolved.description.as_deref(),
        MOLECULE_TYPE,
        DEFAULT_PRIORITY,
        &root_labels,
        &metadata,
        actor,
        now,
    )?;
    for planned in &planned {
        let step = planned.step;
        write_note(
            conn,
            &planned.id,
            &step.title,
            step.description.as_deref(),
            &step.type_,
            step.priority,
            &planned.labels,
            &metadata,
            actor,
            now,
        )?;
        write_edge(conn, "PARENT_OF", &root, &planned.id, actor, now)?;
    }

    // `needs` edges once every step exists, since a step may need a later one.
    let id_by_key: BTreeMap<&str, &str> = planned
        .iter()
        .map(|planned| (planned.step.key.as_str(), planned.id.as_str()))
        .collect();
    for planned in &planned {
        for need in &planned.step.needs {
            let needed = id_by_key.get(need.as_str()).ok_or_else(|| {
                Error::Validation(format!(
                    "formula {}: step {:?} needs unknown step {need:?}",
                    resolved.name, planned.step.key
                ))
            })?;
            write_edge(conn, "BLOCKS", needed, &planned.id, actor, now)?;
        }
    }

    let mut gate_ids: BTreeMap<&str, String> = BTreeMap::new();
    for planned in &planned {
        let Some(gate_spec) = &planned.step.gate else {
            continue;
        };
        let gate = add_gate(conn, &planned.id, None, &gate_spec.type_, actor, now)?;
        update_gate_metadata(
            conn,
            &gate.id,
            &[(GATE_STEP_KEY.to_string(), planned.step.key.clone())],
            &[],
            now,
        )?;
        gate_ids.insert(planned.step.key.as_str(), gate.id);
    }

    Ok(PourOutcome {
        root: Some(root),
        formula: resolved.name.clone(),
        steps: planned
            .iter()
            .map(|planned| PouredStep {
                key: planned.step.key.clone(),
                id: Some(planned.id.clone()),
                title: planned.step.title.clone(),
                gate_id: gate_ids.get(planned.step.key.as_str()).cloned(),
            })
            .collect(),
    })
}

/// The formula to pour: the named file when `--file` was given, otherwise the
/// first hit by name on the formula search path.
fn read_formula(store: &Path, req: &PourRequest) -> Result<Formula> {
    match &req.file {
        Some(path) => read_formula_file(path, &req.name),
        None => {
            let path = find_formula(store, &req.name)?;
            read_formula_file(&path, &req.name)
        }
    }
}

/// Refuse a caller or formula label that starts with `step:` (exit 6 naming
/// it): that prefix is the pour's own step protocol.
fn check_labels(labels: &[String]) -> Result<()> {
    for label in labels {
        if label.starts_with(STEP_LABEL_PREFIX) {
            return Err(Error::Validation(format!(
                "label {label:?} uses the reserved {STEP_LABEL_PREFIX} prefix"
            )));
        }
    }
    Ok(())
}

/// The metadata every note of the molecule carries: `mol.formula` and, when
/// the formula states one, `mol.formula_version`.
fn molecule_metadata(formula: &ResolvedFormula) -> Result<BTreeMap<String, String>> {
    let mut set = vec![(FORMULA_KEY.to_string(), formula.name.clone())];
    if let Some(version) = &formula.version {
        set.push((FORMULA_VERSION_KEY.to_string(), version.clone()));
    }
    apply(&BTreeMap::new(), &set, &[])
}

/// Every issue name in the store, for the id collision check (one query, as
/// `create_issue` does).
fn existing_issue_ids(conn: &mut Connection) -> Result<BTreeSet<String>> {
    let rows = run(conn, "MATCH (i:Issue) RETURN i.name", BTreeMap::new())?;
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(opt_str))
        .collect())
}

/// Write one note of the molecule: the issue itself through [`create_note`],
/// then its `mol.*` metadata in one `SET n += $props`.
#[allow(clippy::too_many_arguments)]
fn write_note(
    conn: &mut Connection,
    id: &str,
    title: &str,
    description: Option<&str>,
    type_: &str,
    priority: i64,
    labels: &[String],
    metadata: &BTreeMap<String, String>,
    actor: &str,
    now: &str,
) -> Result<()> {
    let new = NewIssue {
        title: title.to_string(),
        description: description.map(str::to_string),
        ..NewIssue::default()
    };
    create_note(
        conn,
        &NewNote {
            label: "Issue",
            id,
            new: &new,
            type_,
            priority,
            labels,
            actor,
            now,
            write_external_ref: true,
        },
    )?;
    let props = diff_props(&BTreeMap::new(), metadata);
    run(
        conn,
        "MATCH (n:Issue {name: $id}) SET n += $props",
        params(&[("id", text(id)), ("props", Value::Map(Arc::new(props)))]),
    )?;
    Ok(())
}

/// One edge of the molecule, with the `created_at`/`created_by` properties
/// every stored edge carries.
fn write_edge(
    conn: &mut Connection,
    label: &str,
    from: &str,
    to: &str,
    actor: &str,
    now: &str,
) -> Result<()> {
    run(
        conn,
        &format!(
            "MATCH (a:Issue {{name: $from}}), (b:Issue {{name: $to}}) \
             CREATE (a)-[:{label} {{created_at: $now, created_by: $actor}}]->(b)"
        ),
        params(&[
            ("from", text(from)),
            ("to", text(to)),
            ("now", text(now)),
            ("actor", text(actor)),
        ]),
    )?;
    Ok(())
}
