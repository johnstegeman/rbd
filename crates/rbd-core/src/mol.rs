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
    find_formula, read_formula_file, resolve, validate_formula_name, Formula, ResolvedFormula,
    ResolvedStep,
};
use crate::gates::{add_gate_fields, all_gates, update_gate_metadata, Gate, GateFields};
use crate::ids::{child_id, generate_id, parse_id, random_nonce};
use crate::issues::{
    create_edge, create_note, list_of_strings, normalise_labels, opt_str, params, read_digest,
    read_digests, resolve_issue_id, run, text, validate_title, Digest, IdMode, ListFilter,
    NewIssue, NewNote, DEFAULT_PRIORITY, MOLECULE_TYPE,
};
use crate::metadata::{apply, diff_props};
use crate::readiness::{non_closed_reasons_map, ready_issues, Reason};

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

/// One molecule as the `--unique-label` guard and `mol current`'s "more than
/// one unfinished" error describe it: the root id and title, its status and
/// its `{done, total}` step progress.
#[derive(Debug, Serialize)]
struct MoleculeSummary {
    root: String,
    title: String,
    status: String,
    progress: Progress,
}

impl MoleculeSummary {
    /// The one line both messages name the molecule by:
    /// `<root> (<status>, <done>/<total> done)`.
    fn describe(&self) -> String {
        format!(
            "{} ({}, {}/{} done)",
            self.root, self.status, self.progress.done, self.progress.total
        )
    }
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
/// minted id, the normalised labels and the minted ids of the steps it needs
/// (resolved during planning, so the write phase only looks them up).
struct PlannedStep<'a> {
    step: &'a ResolvedStep,
    id: String,
    labels: Vec<String>,
    needs: Vec<String>,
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
    // The name is part of the request even with `--file`: it is checked before
    // anything is read or searched, so a name that leaves the formula search
    // path is exit 2 on both a dry run and a real pour.
    validate_formula_name(&req.name)?;
    let formula = read_formula(store, req)?;
    let resolved = resolve(&formula, &req.vars)?;
    // Every other write path refuses a blank title (`validate_title`, exit 6);
    // a formula title that resolves to an empty string (an unset variable) must
    // not slip through, and nothing is written under the caller's transaction.
    validate_title(&resolved.name)?;
    for step in &resolved.steps {
        validate_title(&step.title).map_err(|err| {
            Error::Validation(format!(
                "formula {}: step {:?}: {}",
                resolved.name,
                step.key,
                err.message()
            ))
        })?;
    }
    // `--unique-label L` also labels the new molecule with `L` (ruling 2), so
    // it joins the normalised label list applied to the root and every step.
    let mut pour_labels = req.labels.clone();
    if let Some(unique) = &req.unique_label {
        pour_labels.push(unique.clone());
    }
    check_labels(&pour_labels)?;
    let molecule_labels = normalise_labels(pour_labels.iter())?;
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
        let id = child_id(&root, &taken)?;
        taken.push(id.clone());
        let mut labels: Vec<String> = vec![format!("{STEP_LABEL_PREFIX}{}", step.key)];
        labels.extend(step.labels.iter().cloned());
        labels.extend(molecule_labels.iter().cloned());
        planned.push(PlannedStep {
            step,
            id,
            labels: normalise_labels(labels.iter())?,
            needs: Vec::new(),
        });
    }

    // Every `needs` key becomes its planned step id here, in the planning
    // phase: `parse_formula` already refuses an unknown need, so the write
    // phase below has no validation error path left and "a validation failure
    // writes nothing" holds by construction.
    {
        let id_by_key: BTreeMap<&str, &str> = planned
            .iter()
            .map(|planned| (planned.step.key.as_str(), planned.id.as_str()))
            .collect();
        let mut needs: Vec<Vec<String>> = Vec::with_capacity(planned.len());
        for planned in &planned {
            let mut ids: Vec<String> = Vec::with_capacity(planned.step.needs.len());
            for need in &planned.step.needs {
                let needed = id_by_key.get(need.as_str()).ok_or_else(|| {
                    Error::Validation(format!(
                        "formula {}: step {:?} needs unknown step {need:?}",
                        resolved.name, planned.step.key
                    ))
                })?;
                ids.push(needed.to_string());
            }
            needs.push(ids);
        }
        for (planned, ids) in planned.iter_mut().zip(needs) {
            planned.needs = ids;
        }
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
        &molecule_labels,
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
        create_edge(conn, "PARENT_OF", &root, &planned.id, actor, now)?;
    }

    // `needs` edges once every step exists, since a step may need a later one.
    for planned in &planned {
        for needed in &planned.needs {
            create_edge(conn, "BLOCKS", needed, &planned.id, actor, now)?;
        }
    }

    let mut gate_ids: BTreeMap<&str, String> = BTreeMap::new();
    for planned in &planned {
        let Some(gate_spec) = &planned.step.gate else {
            continue;
        };
        let gate = add_gate_fields(
            conn,
            &planned.id,
            None,
            &GateFields {
                type_: gate_spec.type_.clone(),
                timeout: gate_spec.timeout.clone(),
                await_id: gate_spec.await_id.clone(),
            },
            actor,
            now,
        )?;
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
    let digests = read_digests(conn, &step_ids)?;
    let blockers = step_blockers(conn, &step_ids)?;
    let gates = all_gates(conn)?;
    let mut steps: Vec<ShowStep> = Vec::with_capacity(step_ids.len());
    for id in &step_ids {
        // `step_ids` is exactly the batch `read_digests` just inserted.
        let row = digests
            .get(id)
            .expect("every ordered step id was read")
            .clone();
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

/// The JSON `data` of `ready --mol`: the molecule, its step count over every
/// step (closed included), how many of its steps are ready before `--limit`
/// truncates the rows, and those ready rows as digest rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadyMolecule {
    pub molecule_id: String,
    pub molecule_title: String,
    pub total_steps: usize,
    pub ready_steps: usize,
    pub steps: Vec<Digest>,
}

/// `ready --mol`: the ordinary ready rules ([`ready_issues`]) restricted to
/// the steps of the named molecule. `target` is the root or any step of it (a
/// step resolves to its root, as `mol show` does); a missing id is
/// `Error::NotFound` (exit 3), an id that is not a molecule or a step of one
/// is `Error::Validation` (exit 6).
///
/// Only the molecule's own steps can be listed: the root is never a row, a
/// closed step is dropped by the open-only ready listing, a step behind an
/// unmet `needs` or a pending gate is a blocked row, and `filter` still
/// applies. `filter.limit` truncates `steps` only; `ready_steps` is counted
/// before it. `filter.include_wisps` is a no-op here: a wisp carries no
/// `PARENT_OF` parent, so it is never a step of the molecule.
pub fn mol_ready(
    conn: &mut Connection,
    target: &str,
    filter: &ListFilter,
) -> Result<ReadyMolecule> {
    if filter.exclude_molecule_steps {
        // ADR 0022: --mol selects steps and the flag excludes them, so the
        // combination is a usage error (exit 2, tool error `usage` over MCP).
        return Err(Error::Usage(
            "--exclude-molecule-steps cannot be combined with --mol".to_string(),
        ));
    }
    let root = resolve_molecule_root(conn, target)?;
    let title = read_digest(conn, &root)?.title;
    // The same step list `mol show` reports, so `total_steps` and the rows
    // below can never disagree.
    let step_ids = ordered_step_ids(conn, &root)?;
    let total_steps = step_ids.len();
    let ready = ready_issues(
        conn,
        &ListFilter {
            limit: None,
            ..filter.clone()
        },
    )?;
    let step_set: BTreeSet<&str> = step_ids.iter().map(String::as_str).collect();
    let mut steps: Vec<Digest> = ready
        .into_iter()
        .filter(|digest| step_set.contains(digest.id.as_str()))
        .collect();
    let ready_steps = steps.len();
    if let Some(limit) = filter.limit {
        steps.truncate(limit);
    }
    Ok(ReadyMolecule {
        molecule_id: root,
        molecule_title: title,
        total_steps,
        ready_steps,
        steps,
    })
}

/// One issue in a `mol current` frame: the ADR 0015 digest row plus
/// `created_at` (the widget sorts on it), with no `issue_type` alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IssueRow {
    #[serde(flatten)]
    pub digest: Digest,
    pub created_at: String,
}

/// One step of a `mol current` frame: its issue row, its status (`done`,
/// `current`, `ready`, `blocked` or `pending`), whether it is the `in_progress`
/// step, and its newest gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepEntry {
    pub issue: IssueRow,
    pub status: String,
    pub is_current: bool,
    pub gate: Option<GateRef>,
}

/// One `mol current` frame in bd's `MoleculeProgress` shape: the molecule, its
/// current and next step (both null when finished), every step in dotted order
/// (closed ones included) and the progress counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CurrentFrame {
    pub molecule_id: String,
    pub molecule_title: String,
    pub current_step: Option<IssueRow>,
    pub next_step: Option<IssueRow>,
    pub steps: Vec<StepEntry>,
    pub completed: usize,
    pub total: usize,
}

/// `mol current`: the one-element frame of a molecule. `target` is the root or
/// any step of it; with `None` the store's single unfinished molecule (a root
/// not closed, clarification 1) is used — none is `Error::NotFound` (exit 3),
/// two or more is `Error::Validation` (exit 6) with
/// `details: {"candidates": [{root, title, status, progress}]}`.
pub fn mol_current(conn: &mut Connection, target: Option<&str>) -> Result<Vec<CurrentFrame>> {
    let root = match target {
        Some(id) => resolve_molecule_root(conn, id)?,
        None => unfinished_root(conn)?,
    };
    Ok(vec![current_frame(conn, &root)?])
}

impl IssueRow {
    /// The formula step key the row carries in its `step:<key>` label, `None`
    /// when the row has none (a hand-made step). The CLI's text form prints
    /// the key and falls back to the id.
    pub fn step_key(&self) -> Option<&str> {
        step_label_key(Some(&self.digest))
    }
}

/// The frame of one molecule: its steps in dotted order with their statuses
/// and gates, and the `current_step` / `next_step` the widget shows.
fn current_frame(conn: &mut Connection, root: &str) -> Result<CurrentFrame> {
    let root_row = read_digest(conn, root)?;
    let step_ids = ordered_step_ids(conn, root)?;
    let reasons = non_closed_reasons_map(conn)?;
    let gates = all_gates(conn)?;
    let created = created_at_map(conn, &step_ids)?;
    let digests = read_digests(conn, &step_ids)?;
    let mut rows: Vec<IssueRow> = Vec::with_capacity(step_ids.len());
    for id in &step_ids {
        rows.push(IssueRow {
            // `step_ids` is exactly the batch `read_digests` just inserted.
            digest: digests
                .get(id)
                .expect("every ordered step id was read")
                .clone(),
            // The widget sorts on `created_at`, so a step that reached the
            // frame without one is a bug, not a default.
            created_at: created
                .get(id)
                .cloned()
                .expect("every ordered step id was read with its created_at"),
        });
    }
    let mut steps: Vec<StepEntry> = Vec::with_capacity(rows.len());
    for (id, row) in step_ids.iter().zip(rows.iter()) {
        steps.push(StepEntry {
            issue: row.clone(),
            status: step_status(row, &reasons).to_string(),
            is_current: row.digest.status == "in_progress",
            gate: newest_gate(gates.iter().filter(|gate| gate.issue == *id)),
        });
    }
    // A closed root is finished whatever its steps say.
    let (current, next) = if root_row.status == "closed" {
        (None, None)
    } else {
        let current = current_index(&steps, &reasons);
        let next = current.and_then(|index| next_index(&steps, index, &reasons));
        (current, next)
    };
    let completed = steps.iter().filter(|step| step.status == "done").count();
    let total = rows.len();
    Ok(CurrentFrame {
        molecule_id: root.to_string(),
        molecule_title: root_row.title,
        current_step: current.map(|index| rows[index].clone()),
        next_step: next.map(|index| rows[index].clone()),
        steps,
        completed,
        total,
    })
}

/// The store's one unfinished molecule (a root of type `molecule` whose status
/// is not `closed`), or the exit 3 / exit 6 error `mol current` without a root
/// gives.
fn unfinished_root(conn: &mut Connection) -> Result<String> {
    let rows = run(
        conn,
        &format!(
            "MATCH (r:Issue) WHERE r.type = '{MOLECULE_TYPE}' AND r.status <> 'closed' \
             RETURN r.name, r.title, r.status ORDER BY r.name"
        ),
        BTreeMap::new(),
    )?;
    let mut candidates: Vec<MoleculeSummary> = Vec::new();
    for row in &rows.rows {
        let Some(root) = row.first().and_then(opt_str) else {
            continue;
        };
        candidates.push(MoleculeSummary {
            progress: step_progress(conn, &root)?,
            root,
            title: row.get(1).and_then(opt_str).unwrap_or_default(),
            status: row.get(2).and_then(opt_str).unwrap_or_default(),
        });
    }
    match candidates.len() {
        0 => Err(Error::NotFound(
            "no unfinished molecule in this store; pass a root id to inspect a finished one"
                .to_string(),
        )),
        1 => Ok(candidates.remove(0).root),
        _ => {
            let named: Vec<String> = candidates.iter().map(MoleculeSummary::describe).collect();
            Err(Error::Validation(format!(
                "{} unfinished molecules: {}; name one",
                candidates.len(),
                named.join(", ")
            ))
            .with_details(serde_json::json!({ "candidates": candidates })))
        }
    }
}

/// A step's frame status: `done` when closed, `current` when `in_progress`,
/// `blocked` when the non-closed readiness query gives it a reason (a blocker or
/// a pending gate, on an open or deferred step), `ready` when it is open with
/// none, and `pending` otherwise (a deferred step with no reason).
fn step_status(row: &IssueRow, reasons: &BTreeMap<String, Vec<Reason>>) -> &'static str {
    let status = row.digest.status.as_str();
    if status == "closed" {
        return "done";
    }
    if status == "in_progress" {
        return "current";
    }
    if reasons.contains_key(&row.digest.id) {
        return "blocked";
    }
    if status == "open" {
        return "ready";
    }
    "pending"
}

/// The frame's `current_step`: the `in_progress` step with the lowest dotted
/// number, else the lowest-numbered step that is `ready` or whose only reasons
/// are gates (a step behind a pending gate still counts as current).
fn current_index(steps: &[StepEntry], reasons: &BTreeMap<String, Vec<Reason>>) -> Option<usize> {
    steps
        .iter()
        .position(|step| step.status == "current")
        .or_else(|| {
            steps.iter().position(|step| {
                step.status == "ready" || gate_only(reasons, &step.issue.digest.id)
            })
        })
}

/// True when the issue has at least one reason and every one is a gate.
fn gate_only(reasons: &BTreeMap<String, Vec<Reason>>, id: &str) -> bool {
    reasons
        .get(id)
        .map(|list| !list.is_empty() && list.iter().all(|reason| reason.kind == "gate"))
        .unwrap_or(false)
}

/// The frame's `next_step`: the lowest-numbered non-closed step that would
/// become ready once the step at `current` closes, so every reason it has is a
/// gate or a `BLOCKS` edge from that step (a gate is not a step).
fn next_index(
    steps: &[StepEntry],
    current: usize,
    reasons: &BTreeMap<String, Vec<Reason>>,
) -> Option<usize> {
    let current_id = &steps[current].issue.digest.id;
    steps
        .iter()
        .enumerate()
        .find(|(index, step)| {
            *index != current
                && step.status != "done"
                && reasons
                    .get(&step.issue.digest.id)
                    .map(|list| {
                        list.iter()
                            .any(|reason| reason.kind == "blocker" && reason.id == *current_id)
                            && list.iter().all(|reason| {
                                reason.kind == "gate"
                                    || (reason.kind == "blocker" && reason.id == *current_id)
                            })
                    })
                    .unwrap_or(false)
        })
        .map(|(index, _)| index)
}

/// The `created_at` of every named issue, in one query for the whole molecule.
fn created_at_map(conn: &mut Connection, ids: &[String]) -> Result<BTreeMap<String, String>> {
    let rows = run(
        conn,
        "MATCH (i:Issue) WHERE i.name IN $ids RETURN i.name, i.created_at",
        params(&[(
            "ids",
            Value::List(Arc::new(ids.iter().map(|id| text(id)).collect())),
        )]),
    )?;
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for row in &rows.rows {
        if let (Some(id), Some(created)) =
            (row.first().and_then(opt_str), row.get(1).and_then(opt_str))
        {
            map.insert(id, created);
        }
    }
    Ok(map)
}

/// A molecule's `{done, total}`: its closed `PARENT_OF` children over all of
/// them.
fn step_progress(conn: &mut Connection, root: &str) -> Result<Progress> {
    let children = run(
        conn,
        "MATCH (r:Issue {name: $id})-[:PARENT_OF]->(c:Issue) RETURN c.status",
        params(&[("id", text(root))]),
    )?;
    let total = children.rows.len();
    let done = children
        .rows
        .iter()
        .filter(|row| row.first().and_then(opt_str).as_deref() == Some("closed"))
        .count();
    Ok(Progress { done, total })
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
    sort_dotted(&mut ids);
    Ok(ids)
}

/// Each step's blockers among the molecule's own steps, restricted to
/// `(b:Issue)-[:BLOCKS]->(s:Issue)`, ordered by the blocker's dotted number.
fn step_blockers(
    conn: &mut Connection,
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
        sort_dotted(list);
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
/// when the id has no plain numeric child suffix. The child suffix comes from
/// [`parse_id`], the one id splitter.
fn child_number(id: &str) -> u64 {
    parse_id(id)
        .ok()
        .and_then(|shape| shape.child)
        .and_then(|rest| rest.strip_prefix('.')?.parse().ok())
        .unwrap_or(u64::MAX)
}

/// Sort ids in dotted order (`<root>.2` before `<root>.10`; the suffix is
/// parsed, never string-sorted), with the id as tiebreaker.
fn sort_dotted(ids: &mut [String]) {
    ids.sort_by(|a, b| child_number(a).cmp(&child_number(b)).then_with(|| a.cmp(b)));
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

/// The `--unique-label` guard (ADR 0018, clarifications 1 and 2): refuse with
/// exit 4 `molecule_exists` when an unfinished molecule (a root of type
/// `molecule` whose status is not `closed`) carries `label` on its root.
/// Every match is listed, sorted by root id, with its `{done, total}` progress
/// counting closed children over all children. It reads the caller's
/// transaction, so a real pour checks it under the same lock as its writes.
fn check_unique_label(conn: &mut Connection, label: &str) -> Result<()> {
    let rows = run(
        conn,
        &format!(
            "MATCH (r:Issue) WHERE r.type = '{MOLECULE_TYPE}' AND r.status <> 'closed' \
             RETURN r.name, r.title, r.status, r.labels ORDER BY r.name"
        ),
        BTreeMap::new(),
    )?;
    let mut existing: Vec<MoleculeSummary> = Vec::new();
    for row in &rows.rows {
        let labels = row.get(3).map(list_of_strings).unwrap_or_default();
        if !labels.iter().any(|value| value == label) {
            continue;
        }
        let Some(root) = row.first().and_then(opt_str) else {
            continue;
        };
        existing.push(MoleculeSummary {
            progress: step_progress(conn, &root)?,
            root,
            title: row.get(1).and_then(opt_str).unwrap_or_default(),
            status: row.get(2).and_then(opt_str).unwrap_or_default(),
        });
    }
    if existing.is_empty() {
        return Ok(());
    }
    let named: Vec<String> = existing.iter().map(MoleculeSummary::describe).collect();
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
