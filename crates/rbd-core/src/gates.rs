//! Gates (`docs/design/remaining-commands.md` section 3): a `Gate` note
//! `Gate/gate-<8>.md` carrying `name`, `type`, `state`, `reason`,
//! `checked_at`, `created_at`, `updated_at` and `created_by`, with a
//! `GATES` edge (no edge properties) to the issue it holds. Readiness
//! already treats a gate whose state is not `passed` as a `gate` reason.

use std::collections::BTreeMap;
use std::sync::Arc;

use relate::{Connection, Value};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::ids::{mint_short_id, random_nonce};
use crate::issues::{
    opt_str, params, resolve_issue_id_refusing_wisp, run, text as str_value, IdMode, ListFilter,
};

/// The gate types v0.1 offers: only a person (`human`).
pub const GATE_TYPES: &[&str] = &["human"];

/// The id kind of a Gate id: `gate-<8>` (section 1).
const GATE_KIND: &str = "gate";

/// How many ids `add_gate` tries before giving up: a collision retries with a
/// fresh nonce inside the transaction.
const ID_ATTEMPTS: u32 = 8;

/// The gate columns every read returns, in this order: the gate's id, the
/// gated issue, the type (`type_property` in the note), the state, the
/// reason, the pass time, the creation fields and `properties(g)`, whose
/// `meta.` properties carry the metadata.
const COLUMNS: &str = "g.name, i.name, g.type, g.state, g.reason, g.checked_at, \
                       g.created_at, g.created_by, properties(g)";

/// One gate as `gate add`, `gate list` and `gate resolve` return it: the
/// gate's id, the issue it holds, its type, state, reason, pass time,
/// creation fields and metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gate {
    pub id: String,
    pub issue: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub state: String,
    pub reason: Option<String>,
    pub checked_at: Option<String>,
    pub created_at: Option<String>,
    pub created_by: Option<String>,
    pub metadata: BTreeMap<String, String>,
}

/// The result of `gate resolve`: the gate as it now stands, whether this call
/// changed it and whether the gated issue has no remaining readiness reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateResolution {
    #[serde(flatten)]
    pub gate: Gate,
    pub changed: bool,
    pub issue_ready: bool,
}

/// Create a pending human gate on an open issue inside the caller's write
/// transaction.
///
/// `type_` other than `human` is a usage error (exit 2). The issue resolves
/// with the write rules (the full id or an exact bare hash); a Wisp id is
/// exit 6 (`gates are for issues`) and a missing issue exit 3. A closed issue
/// is exit 6. The issue itself is left untouched (its `updated_at` does not
/// move, so adding a gate never causes an issue merge). A colliding id retries
/// with a fresh nonce up to [`ID_ATTEMPTS`] times, then exit 6.
pub fn add_gate(
    conn: &mut Connection,
    issue: &str,
    reason: Option<&str>,
    type_: &str,
    actor: &str,
    now: &str,
) -> Result<Gate> {
    check_type(type_)?;
    let reason = reason.filter(|reason| !reason.trim().is_empty());
    let issue_id =
        resolve_issue_id_refusing_wisp(conn, issue, IdMode::Write, "gates are for issues")?;
    check_issue_open(conn, &issue_id)?;
    for attempt in 0..ID_ATTEMPTS {
        let id = mint_short_id(GATE_KIND, &issue_id, actor, now, &random_nonce(), attempt);
        if gate_exists(conn, &id)? {
            continue;
        }
        let mut props = vec![
            "name: $name",
            "type: $type",
            "state: 'pending'",
            "created_at: $created_at",
            "updated_at: $updated_at",
            "created_by: $created_by",
        ];
        let mut bound = params(&[
            ("issue", str_value(&issue_id)),
            ("name", str_value(&id)),
            ("type", str_value(type_)),
            ("created_at", str_value(now)),
            ("updated_at", str_value(now)),
            ("created_by", str_value(actor)),
        ]);
        if let Some(reason) = reason {
            props.push("reason: $reason");
            bound.insert("reason".to_string(), str_value(reason));
        }
        let cypher = format!(
            "MATCH (i:Issue {{name: $issue}}) \
             CREATE (g:Gate {{{}}})-[:GATES]->(i)",
            props.join(", ")
        );
        run(conn, &cypher, bound)?;
        return Ok(Gate {
            id,
            issue: issue_id,
            type_: type_.to_string(),
            state: "pending".to_string(),
            reason: reason.map(str::to_string),
            checked_at: None,
            created_at: Some(now.to_string()),
            created_by: Some(actor.to_string()),
            metadata: BTreeMap::new(),
        });
    }
    Err(Error::Validation(format!(
        "could not mint a gate id for {issue_id}: {ID_ATTEMPTS} attempts collided"
    )))
}

/// The gates, ordered by `created_at` then id.
///
/// Without `all` only pending gates whose issue is not closed are returned;
/// with `all` every gate (passed ones, and pending gates on closed issues).
/// `issue`, when given, filters (resolved with the read rules: abbreviations
/// allowed); a Wisp id is exit 6 (`gates are for issues`) and a missing issue
/// exit 3.
pub fn list_gates(conn: &mut Connection, issue: Option<&str>, all: bool) -> Result<Vec<Gate>> {
    let issue_id = match issue {
        Some(input) => Some(resolve_issue_id_refusing_wisp(
            conn,
            input,
            IdMode::Read,
            "gates are for issues",
        )?),
        None => None,
    };
    let mut filter = String::new();
    let mut bound: BTreeMap<String, Value> = BTreeMap::new();
    if !all {
        filter.push_str("g.state = 'pending' AND i.status <> 'closed'");
    }
    if let Some(issue_id) = &issue_id {
        if !filter.is_empty() {
            filter.push_str(" AND ");
        }
        filter.push_str("i.name = $issue");
        bound.insert("issue".to_string(), str_value(issue_id));
    }
    let condition = if filter.is_empty() {
        String::new()
    } else {
        format!(" WHERE {filter}")
    };
    let query = format!("MATCH (g:Gate)-[:GATES]->(i:Issue){condition} RETURN {COLUMNS}");
    let rows = run(conn, &query, bound)?;
    let mut gates: Vec<Gate> = rows
        .rows
        .iter()
        .filter_map(|row| gate_from_row(row))
        .collect();
    gates.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(gates)
}

/// Every gate in the store with the issue it holds (an orphan gate, one with
/// no `GATES` edge, has an empty `issue`), ordered by `created_at` then id —
/// the same [`Gate`] shape and order `gate list` uses. `export` reads the
/// whole store through this one query, so its gate lines cannot drift from
/// `gate list`.
pub(crate) fn all_gates(conn: &mut Connection) -> Result<Vec<Gate>> {
    let rows = run(
        conn,
        &format!("MATCH (g:Gate) OPTIONAL MATCH (g)-[:GATES]->(i:Issue) RETURN {COLUMNS}"),
        BTreeMap::new(),
    )?;
    let mut gates: Vec<Gate> = rows
        .rows
        .iter()
        .filter_map(|row| gate_from_row(row))
        .collect();
    gates.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(gates)
}

/// Mark a gate passed inside the caller's write transaction.
///
/// The gate id is exact (no abbreviation): a missing gate is exit 3. A gate
/// that already passed is a no-op success with `changed: false` and nothing
/// written; otherwise `state` becomes `passed`, `checked_at` and `updated_at`
/// are set to `now`. `issue_ready` is true when the gated issue is open and
/// has no remaining readiness reason.
pub fn resolve_gate(conn: &mut Connection, gate_id: &str, now: &str) -> Result<GateResolution> {
    let existing = read_gate(conn, gate_id)?
        .ok_or_else(|| Error::NotFound(format!("gate {gate_id} not found")))?;
    if existing.issue.is_empty() {
        return Err(Error::Validation(format!("gate {gate_id} has no issue")));
    }
    if existing.state == "passed" {
        let issue_ready = issue_ready(conn, &existing.issue)?;
        return Ok(GateResolution {
            gate: existing,
            changed: false,
            issue_ready,
        });
    }
    run(
        conn,
        "MATCH (g:Gate {name: $id}) \
         SET g.state = 'passed', g.checked_at = $now, g.updated_at = $now",
        params(&[("id", str_value(gate_id)), ("now", str_value(now))]),
    )?;
    let gate = Gate {
        state: "passed".to_string(),
        checked_at: Some(now.to_string()),
        ..existing
    };
    let issue_ready = issue_ready(conn, &gate.issue)?;
    Ok(GateResolution {
        gate,
        changed: true,
        issue_ready,
    })
}

/// Change the metadata of one gate inside the caller's write transaction and
/// return the gate as it now stands.
///
/// The gate id is exact (no abbreviation) and a missing gate is exit 3. The
/// set and remove lists follow [`crate::metadata::apply`]: a bad key or value
/// and the 256-key limit are exit 6, setting and removing one key in one call
/// is exit 2. The request is validated before the gate is looked up, so a bad
/// key on a missing gate is exit 6. A call that leaves the gate's metadata
/// map unchanged writes nothing (`updated_at` does not move, the note bytes
/// are unchanged).
pub fn update_gate_metadata(
    conn: &mut Connection,
    gate_id: &str,
    set: &[(String, String)],
    remove: &[String],
    now: &str,
) -> Result<Gate> {
    crate::metadata::validate_request(set, remove)?;
    let existing = read_gate(conn, gate_id)?
        .ok_or_else(|| Error::NotFound(format!("gate {gate_id} not found")))?;
    let current = existing.metadata.clone();
    let desired = crate::metadata::apply(&current, set, remove)?;
    if desired == current {
        return Ok(existing);
    }
    let props = crate::metadata::diff_props(&current, &desired);
    run(
        conn,
        "MATCH (g:Gate {name: $id}) SET g += $props, g.updated_at = $now",
        params(&[
            ("id", str_value(gate_id)),
            ("props", Value::Map(Arc::new(props))),
            ("now", str_value(now)),
        ]),
    )?;
    Ok(Gate {
        metadata: desired,
        ..existing
    })
}

/// One gate by its exact id, or `None` when no `Gate` node carries the name.
/// An orphan gate (no `GATES` edge) reads with an empty `issue`; `resolve_gate`
/// refuses it with exit 6 (`gate <id> has no issue`).
fn read_gate(conn: &mut Connection, gate_id: &str) -> Result<Option<Gate>> {
    let rows = run(
        conn,
        &format!(
            "MATCH (g:Gate {{name: $id}}) OPTIONAL MATCH (g)-[:GATES]->(i:Issue) \
             RETURN {COLUMNS}"
        ),
        params(&[("id", str_value(gate_id))]),
    )?;
    Ok(rows.rows.first().and_then(|row| gate_from_row(row)))
}

/// True when the resolved issue `issue_id` is in the ready frontier: open and
/// with no remaining readiness reason ([`crate::readiness::ready_issues`]).
fn issue_ready(conn: &mut Connection, issue_id: &str) -> Result<bool> {
    Ok(
        crate::readiness::ready_issues(conn, &ListFilter::default())?
            .iter()
            .any(|digest| digest.id == issue_id),
    )
}

fn gate_from_row(row: &[Value]) -> Option<Gate> {
    let id = row.first().and_then(opt_str)?;
    Some(Gate {
        id,
        issue: row.get(1).and_then(opt_str).unwrap_or_default(),
        type_: row.get(2).and_then(opt_str).unwrap_or_default(),
        state: row.get(3).and_then(opt_str).unwrap_or_default(),
        reason: row.get(4).and_then(opt_str),
        checked_at: row.get(5).and_then(opt_str),
        created_at: row.get(6).and_then(opt_str),
        created_by: row.get(7).and_then(opt_str),
        metadata: row
            .get(8)
            .map(crate::metadata::from_properties)
            .unwrap_or_default(),
    })
}

/// `type_` must be one of [`GATE_TYPES`]; anything else (`gh:pr`, `timer`,
/// ...) is a usage error (exit 2).
fn check_type(type_: &str) -> Result<()> {
    if GATE_TYPES.contains(&type_) {
        Ok(())
    } else {
        Err(Error::Usage(format!(
            "gate type {type_:?} is not available in v0.1"
        )))
    }
}

/// The issue must not be closed: a closed issue is never held by a gate.
fn check_issue_open(conn: &mut Connection, issue_id: &str) -> Result<()> {
    let rows = run(
        conn,
        "MATCH (i:Issue {name: $id}) RETURN i.status",
        params(&[("id", str_value(issue_id))]),
    )?;
    let status = rows
        .rows
        .first()
        .and_then(|row| row.first())
        .and_then(opt_str)
        .unwrap_or_default();
    if status == "closed" {
        return Err(Error::Validation(format!(
            "issue {issue_id} is closed; gates need an open issue"
        )));
    }
    Ok(())
}

/// True when a `Gate` node already carries this name.
fn gate_exists(conn: &mut Connection, id: &str) -> Result<bool> {
    let rows = run(
        conn,
        "MATCH (g:Gate {name: $id}) RETURN g.name",
        params(&[("id", str_value(id))]),
    )?;
    Ok(!rows.rows.is_empty())
}
