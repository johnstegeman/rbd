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
use crate::gates::{add_gate, all_gates, update_gate_metadata, Gate};
use crate::ids::{child_id, generate_id, random_nonce};
use crate::issues::{
    create_note, list_of_strings, normalise_labels, opt_str, params, read_digest, resolve_issue_id,
    run, text, Digest, IdMode, NewIssue, NewNote, DEFAULT_PRIORITY, MOLECULE_TYPE,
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
/// molecule, the optional `--unique-label` guard and whether to stop before
/// writing.
#[derive(Debug, Clone, Default)]
pub struct PourRequest {
    pub name: String,
    /// `Some` reads that one file instead of searching the formula path.
    pub file: Option<PathBuf>,
    pub vars: Vec<(String, String)>,
    pub labels: Vec<String>,
    /// `Some L` refuses when an unfinished molecule already carries `L`
    /// (exit 4 `molecule_exists`), and also labels the new molecule with `L`
    /// (ADR 0018).
    pub unique_label: Option<String>,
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

/// The newest gate on a molecule step: its id and state (`pending` or
/// `passed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateRef {
    pub id: String,
    pub state: String,
}

/// Closed steps over all steps, the pair `mol show` and `molecule_exists`
/// carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

/// One step of `mol show`: its digest row, the formula step keys it needs
/// (ordered by the blockers' dotted numbers) and its newest gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShowStep {
    #[serde(flatten)]
    pub row: Digest,
    pub needs: Vec<String>,
    pub gate: Option<GateRef>,
}

/// The JSON `data` of `mol show`: the root's digest row, the steps in dotted
/// order (closed steps included) and their progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MoleculeShow {
    pub root: Digest,
    pub steps: Vec<ShowStep>,
    pub progress: Progress,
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
    // `--unique-label L` also labels the new molecule with `L` (ruling 2), so
    // it joins the normalised label list applied to the root and every step.
    let mut pour_labels = req.labels.clone();
    if let Some(unique) = &req.unique_label {
        pour_labels.push(unique.clone());
    }
    check_labels(&pour_labels)?;
    let root_labels = normalise_labels(pour_labels.iter())?;
    if let Some(unique) = &req.unique_label {
        check_unique_label(conn, unique)?;
    }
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
        labels.extend(root_labels.iter().cloned());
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

/// Resolve `target` (a molecule root or any step of one) to its root id.
///
/// A missing id is `Error::NotFound` (exit 3); an id that is not a molecule
/// or a step of one is `Error::Validation` (exit 6) naming it. Shared by
/// `mol show`, `mol current` and `ready --mol`.
pub fn resolve_molecule_root(conn: &mut Connection, target: &str) -> Result<String> {
    let id = resolve_issue_id(conn, target, IdMode::Read)?;
    let rows = run(
        conn,
        "MATCH (i:Issue {name: $id}) RETURN i.type",
        params(&[("id", text(&id))]),
    )?;
    let type_ = rows
        .rows
        .first()
        .and_then(|row| row.first())
        .and_then(opt_str)
        .unwrap_or_default();
    if type_ == MOLECULE_TYPE {
        return Ok(id);
    }
    // A step's parent is the molecule root (the lowest parent id, as the
    // digest reports it when a merge leaves two `PARENT_OF` edges).
    let rows = run(
        conn,
        "MATCH (p:Issue)-[:PARENT_OF]->(i:Issue {name: $id}) \
         RETURN p.name, p.type ORDER BY p.name",
        params(&[("id", text(&id))]),
    )?;
    if let Some(row) = rows.rows.first() {
        if row.get(1).and_then(opt_str).as_deref() == Some(MOLECULE_TYPE) {
            if let Some(parent) = row.first().and_then(opt_str) {
                return Ok(parent);
            }
        }
    }
    Err(Error::Validation(format!(
        "issue {id} is not a molecule or a step of one"
    )))
}

/// `mol show`: resolve the target to its molecule root, then read the root and
/// its `PARENT_OF` children in dotted order (closed steps included), each with
/// the formula keys of the steps that block it and its newest gate.
pub fn mol_show(conn: &mut Connection, target: &str) -> Result<MoleculeShow> {
    let root_id = resolve_molecule_root(conn, target)?;
    let root = read_digest(conn, &root_id)?;
    let step_ids = ordered_step_ids(conn, &root_id)?;
    let mut digests: BTreeMap<String, Digest> = BTreeMap::new();
    for id in &step_ids {
        digests.insert(id.clone(), read_digest(conn, id)?);
    }
    let blockers = step_blockers(conn, &root_id, &step_ids)?;
    let gates = all_gates(conn)?;
    let mut steps: Vec<ShowStep> = Vec::with_capacity(step_ids.len());
    for id in &step_ids {
        let row = digests
            .get(id)
            .cloned()
            .ok_or_else(|| Error::Unexpected(format!("step {id} was not read")))?;
        let needs: Vec<String> = blockers
            .get(id)
            .map(|ids| {
                ids.iter()
                    .filter_map(|blocker| step_label_key(digests.get(blocker)).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let gate = newest_gate(
            gates
                .iter()
                .filter(|gate| gate.issue.as_str() == id.as_str()),
        );
        steps.push(ShowStep { row, needs, gate });
    }
    let done = steps
        .iter()
        .filter(|step| step.row.status == "closed")
        .count();
    let total = steps.len();
    Ok(MoleculeShow {
        root,
        steps,
        progress: Progress { done, total },
    })
}

/// The molecule's steps: its direct `PARENT_OF` children in dotted order
/// (`<root>.2` before `<root>.10`; the suffix is parsed, never string-sorted).
fn ordered_step_ids(conn: &mut Connection, root: &str) -> Result<Vec<String>> {
    let rows = run(
        conn,
        "MATCH (r:Issue {name: $root})-[:PARENT_OF]->(s:Issue) RETURN DISTINCT s.name",
        params(&[("root", text(root))]),
    )?;
    let mut ids: Vec<String> = rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(opt_str))
        .collect();
    ids.sort_by(|a, b| {
        dotted_order(root, a)
            .cmp(&dotted_order(root, b))
            .then_with(|| a.cmp(b))
    });
    Ok(ids)
}

/// Each step's blockers among the molecule's own steps, restricted to
/// `(b:Issue)-[:BLOCKS]->(s:Issue)`, ordered by the blocker's dotted number.
fn step_blockers(
    conn: &mut Connection,
    root: &str,
    step_ids: &[String],
) -> Result<BTreeMap<String, Vec<String>>> {
    let rows = run(
        conn,
        "MATCH (b:Issue)-[:BLOCKS]->(s:Issue) WHERE b.name IN $ids AND s.name IN $ids \
         RETURN s.name, b.name",
        params(&[(
            "ids",
            Value::List(Arc::new(step_ids.iter().map(|id| text(id)).collect())),
        )]),
    )?;
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in &rows.rows {
        if let (Some(blocked), Some(blocker)) =
            (row.first().and_then(opt_str), row.get(1).and_then(opt_str))
        {
            map.entry(blocked).or_default().push(blocker);
        }
    }
    for list in map.values_mut() {
        list.sort_by(|a, b| {
            dotted_order(root, a)
                .cmp(&dotted_order(root, b))
                .then_with(|| a.cmp(b))
        });
        list.dedup();
    }
    Ok(map)
}

/// The formula step key a step's `step:<key>` label carries.
fn step_label_key(digest: Option<&Digest>) -> Option<&str> {
    digest?
        .labels
        .iter()
        .find_map(|label| label.strip_prefix(STEP_LABEL_PREFIX))
}

/// A step's number in the molecule: the `<n>` of `<root>.<n>`, or `u64::MAX`
/// when the id is not a dotted child of `root`.
fn dotted_order(root: &str, id: &str) -> u64 {
    id.strip_prefix(root)
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(|number| number.parse().ok())
        .unwrap_or(u64::MAX)
}

/// The step's newest gate: pending preferred over passed, then `created_at`
/// descending, then id ascending; `None` when the step has none.
fn newest_gate<'a>(gates: impl Iterator<Item = &'a Gate>) -> Option<GateRef> {
    gates
        .min_by(|a, b| {
            let rank = |gate: &Gate| if gate.state == "passed" { 1u8 } else { 0u8 };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| b.created_at.cmp(&a.created_at))
                .then_with(|| a.id.cmp(&b.id))
        })
        .map(|gate| GateRef {
            id: gate.id.clone(),
            state: gate.state.clone(),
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

/// One existing molecule the `--unique-label` guard refused: its root id and
/// title, its status and its `{done, total}` step progress.
#[derive(Debug, Serialize)]
struct ExistingMolecule {
    root: String,
    title: String,
    status: String,
    progress: Progress,
}

/// The `--unique-label` guard (ADR 0018, clarifications 1 and 2): refuse with
/// exit 4 `molecule_exists` when an unfinished molecule (a root of type
/// `molecule` whose status is not `closed`) carries `label` on its root.
/// Every match is listed, sorted by root id, with its `{done, total}` progress
/// counting closed children over all children. It reads the caller's
/// transaction, so a real pour checks it under the same lock as its writes.
fn check_unique_label(conn: &mut Connection, label: &str) -> Result<()> {
    let rows = run(
        conn,
        "MATCH (r:Issue) WHERE r.type = 'molecule' AND r.status <> 'closed' \
         RETURN r.name, r.title, r.status, r.labels ORDER BY r.name",
        BTreeMap::new(),
    )?;
    let mut existing: Vec<ExistingMolecule> = Vec::new();
    for row in &rows.rows {
        let labels = row.get(3).map(list_of_strings).unwrap_or_default();
        if !labels.iter().any(|value| value == label) {
            continue;
        }
        let Some(root) = row.first().and_then(opt_str) else {
            continue;
        };
        let children = run(
            conn,
            "MATCH (r:Issue {name: $id})-[:PARENT_OF]->(c:Issue) RETURN c.status",
            params(&[("id", text(&root))]),
        )?;
        let total = children.rows.len();
        let done = children
            .rows
            .iter()
            .filter(|row| row.first().and_then(opt_str).as_deref() == Some("closed"))
            .count();
        existing.push(ExistingMolecule {
            root,
            title: row.get(1).and_then(opt_str).unwrap_or_default(),
            status: row.get(2).and_then(opt_str).unwrap_or_default(),
            progress: Progress { done, total },
        });
    }
    if existing.is_empty() {
        return Ok(());
    }
    let named: Vec<String> = existing
        .iter()
        .map(|entry| {
            format!(
                "{} ({}, {}/{} done)",
                entry.root, entry.status, entry.progress.done, entry.progress.total
            )
        })
        .collect();
    Err(
        Error::MoleculeExists(format!("molecule exists: {}", named.join(", ")))
            .with_details(serde_json::json!({ "existing": existing })),
    )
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
