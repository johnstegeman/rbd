//! Gates (`docs/design/remaining-commands.md` section 3): a `Gate` note
//! `Gate/gate-<8>.md` carrying `name`, `type`, `state`, `reason`, `timeout`,
//! `await_id`, `checked_at`, `created_at`, `updated_at` and `created_by`, with
//! a `GATES` edge (no edge properties) to the issue it holds. Readiness
//! already treats a gate whose state is not `passed` as a `gate` reason.
//!
//! `timeout` and `await_id` (`docs/superpowers/specs/2026-12-30-gate-types-design.md`)
//! are written only when set and validated by one shared function,
//! [`validate_fields`], which `gate add` and the formula validator both call.
//! Nothing evaluates a gate: no clock read, no `gh` call.
use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};
use std::sync::Arc;

use relate::{Connection, Value};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::ids::{mint_short_id, random_nonce};
use crate::issues::{
    opt_str, params, resolve_issue_id_refusing_wisp, run, text as str_value, IdMode, ListFilter,
};

/// The gate types one may create: a person (`human`), a duration (`timer`),
/// a GitHub Actions run (`gh:run`) and a GitHub pull request (`gh:pr`). This
/// is the one list: `formula.rs` reads it too. `GATE_TYPES[0]` is the default
/// `gate add` uses.
pub const GATE_TYPES: &[&str] = &["human", "timer", "gh:run", "gh:pr"];

/// The id kind of a Gate id: `gate-<8>` (section 1).
const GATE_KIND: &str = "gate";

/// How many ids `add_gate` tries before giving up: a collision retries with a
/// fresh nonce inside the transaction.
const ID_ATTEMPTS: u32 = 8;

/// The gate columns every read returns, in this order: the gate's id, the
/// gated issue, the type (`type_property` in the note), the state, the
/// reason, the timeout and await_id, the pass time, the creation fields and
/// `properties(g)`, whose `meta.` properties carry the metadata.
const COLUMNS: &str = "g.name, i.name, g.type, g.state, g.reason, g.timeout, g.await_id, \
                       g.checked_at, g.created_at, g.created_by, properties(g)";

/// One gate as `gate add`, `gate list` and `gate resolve` return it: the
/// gate's id, the issue it holds, its type, state, reason, timeout and
/// await_id, pass time, creation fields and metadata.
///
/// `timeout` and `await_id` are `null` when unset
/// (`docs/superpowers/specs/2026-12-30-gate-types-design.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gate {
    pub id: String,
    pub issue: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub state: String,
    pub reason: Option<String>,
    pub timeout: Option<String>,
    #[serde(rename = "await_id")]
    pub await_id: Option<String>,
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

/// The gate properties `timeout` and `await_id` a [`GateFields`] sets, in
/// that order, each present only when it is `Some` (never as a null).
///
/// The one place the two property rules live: [`add_gate_fields`] and the
/// bd conversion's gate writer both build their properties from it.
pub(crate) fn gate_field_values(fields: &GateFields) -> Vec<(&'static str, String)> {
    let mut values = Vec::new();
    if let Some(timeout) = &fields.timeout {
        values.push(("timeout", timeout.clone()));
    }
    if let Some(await_id) = &fields.await_id {
        values.push(("await_id", await_id.clone()));
    }
    values
}

/// Create a pending gate on an open issue inside the caller's write
/// transaction, with the fields [`validate_fields`] accepts.
///
/// The fields are checked first, so a bad type, a refused or missing
/// `timeout` / `await_id` or a bad duration is a usage error (exit 2) whatever
/// the issue is. The issue resolves with the write rules (the full id or an
/// exact bare hash); a Wisp id is exit 6 (`gates are for issues`) and a
/// missing issue exit 3. A closed issue is exit 6. `timeout` and `await_id`
/// are written on the `Gate` note only when set (never as null). The issue
/// itself is left untouched (its `updated_at` does not move, so adding a gate
/// never causes an issue merge). A colliding id retries with a fresh nonce up
/// to [`ID_ATTEMPTS`] times, then exit 6.
pub fn add_gate_fields(
    conn: &mut Connection,
    issue: &str,
    reason: Option<&str>,
    fields: &GateFields,
    actor: &str,
    now: &str,
) -> Result<Gate> {
    validate_fields(fields).map_err(|err| Error::Usage(err.to_string()))?;
    let type_ = fields.type_.as_str();
    let reason = reason.filter(|reason| !reason.trim().is_empty());
    let issue_id =
        resolve_issue_id_refusing_wisp(conn, issue, IdMode::Write, "gates are for issues")?;
    check_issue_open(conn, &issue_id)?;
    for attempt in 0..ID_ATTEMPTS {
        let id = mint_short_id(GATE_KIND, &issue_id, actor, now, &random_nonce(), attempt);
        if gate_exists(conn, &id)? {
            continue;
        }
        let mut props: Vec<String> = vec![
            "name: $name".to_string(),
            "type: $type".to_string(),
            "state: 'pending'".to_string(),
            "created_at: $created_at".to_string(),
            "updated_at: $updated_at".to_string(),
            "created_by: $created_by".to_string(),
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
            props.push("reason: $reason".to_string());
            bound.insert("reason".to_string(), str_value(reason));
        }
        for (key, value) in gate_field_values(fields) {
            props.push(format!("{key}: ${key}"));
            bound.insert(key.to_string(), str_value(&value));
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
            type_: fields.type_.clone(),
            state: "pending".to_string(),
            reason: reason.map(str::to_string),
            timeout: fields.timeout.clone(),
            await_id: fields.await_id.clone(),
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

/// Create a pending gate with no `timeout` and no `await_id`: [`add_gate_fields`]
/// with the two fields unset.
///
/// `type_` still goes through the shared validator, so it must be one of
/// [`GATE_TYPES`], and a `timer` (which requires a `timeout`) or a `gh:run` /
/// `gh:pr` (which requires an `await_id`) is a usage error (exit 2): send
/// those with [`add_gate_fields`].
pub fn add_gate(
    conn: &mut Connection,
    issue: &str,
    reason: Option<&str>,
    type_: &str,
    actor: &str,
    now: &str,
) -> Result<Gate> {
    add_gate_fields(
        conn,
        issue,
        reason,
        &GateFields {
            type_: type_.to_string(),
            ..GateFields::human()
        },
        actor,
        now,
    )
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
        timeout: row.get(5).and_then(opt_str),
        await_id: row.get(6).and_then(opt_str),
        checked_at: row.get(7).and_then(opt_str),
        created_at: row.get(8).and_then(opt_str),
        created_by: row.get(9).and_then(opt_str),
        metadata: row
            .get(10)
            .map(crate::metadata::from_properties)
            .unwrap_or_default(),
    })
}

/// The fields of a gate to create: its `type` (one of [`GATE_TYPES`]), an
/// optional `timeout` duration and an optional `await_id`.
///
/// [`validate_fields`] is the one place that decides whether a combination is
/// allowed: `gate add` maps its refusal to a usage error, the formula
/// validator to a validation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateFields {
    pub type_: String,
    pub timeout: Option<String>,
    pub await_id: Option<String>,
}

impl GateFields {
    /// A plain human gate: type `human`, neither `timeout` nor `await_id`.
    pub fn human() -> Self {
        Self {
            type_: GATE_TYPES[0].to_string(),
            timeout: None,
            await_id: None,
        }
    }
}

/// Why a [`GateFields`] combination is refused: the message [`Display`]
/// prints names the offending value or flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateFieldError(String);

impl Display for GateFieldError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GateFieldError {}

/// Check a gate's `type`, `timeout` and `await_id`: the one shared validator
/// (`docs/superpowers/specs/2026-12-30-gate-types-design.md`).
///
/// The per-type rules come first: `human` refuses both fields, `timer`
/// requires `timeout` and refuses `await_id`, `gh:run` and `gh:pr` require
/// `await_id` and refuse `timeout`. Then the duration grammar over `timeout`
/// and the `await_id` rules. `gate add` turns a refusal into `Error::Usage`
/// (exit 2) and the formula validator into `Error::Validation` (exit 6).
pub fn validate_fields(fields: &GateFields) -> std::result::Result<(), GateFieldError> {
    let type_ = fields.type_.as_str();
    if !GATE_TYPES.contains(&type_) {
        return Err(GateFieldError(format!(
            "gate type {type_:?} is not one of: {}",
            GATE_TYPES.join(", ")
        )));
    }
    match type_ {
        "human" => {
            if fields.timeout.is_some() {
                return Err(GateFieldError("a human gate takes no timeout".to_string()));
            }
            if fields.await_id.is_some() {
                return Err(GateFieldError("a human gate takes no await_id".to_string()));
            }
        }
        "timer" => {
            if fields.timeout.is_none() {
                return Err(GateFieldError(
                    "a timer gate needs a timeout (like 30m)".to_string(),
                ));
            }
            if fields.await_id.is_some() {
                return Err(GateFieldError("a timer gate takes no await_id".to_string()));
            }
        }
        "gh:run" | "gh:pr" => {
            if fields.timeout.is_some() {
                return Err(GateFieldError(format!("a {type_} gate takes no timeout")));
            }
            if fields.await_id.is_none() {
                return Err(GateFieldError(format!("a {type_} gate needs an await_id")));
            }
        }
        _ => unreachable!("GATE_TYPES checked above"),
    }
    if let Some(timeout) = &fields.timeout {
        parse_duration(timeout)?;
    }
    if let Some(await_id) = &fields.await_id {
        check_await_id(await_id)?;
    }
    Ok(())
}

/// The `timeout` duration grammar, checked and summed into seconds (the value
/// is stored as typed, never as this sum).
///
/// One or more `<digits><unit>` segments back to back, no separators or
/// whitespace; unit `s`, `m`, `h` or `d`, lowercase, each at most once in any
/// order; 1 to 9 ASCII digits per segment; the whole string consumed; the
/// total strictly greater than zero.
fn parse_duration(text: &str) -> std::result::Result<u64, GateFieldError> {
    let refuse = |why: &str| {
        GateFieldError(format!(
            "timeout {text:?} {why}; use segments like 90s, 30m, 2h, 1h30m or 1d"
        ))
    };
    if text.is_empty() {
        return Err(refuse("is empty"));
    }
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut total: u64 = 0;
    let mut seen_units: u8 = 0;
    while index < bytes.len() {
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let digits = &text[start..index];
        if digits.is_empty() {
            return Err(refuse("is not a duration"));
        }
        if digits.len() > 9 {
            return Err(refuse("has a segment longer than 9 digits"));
        }
        let Some(&unit) = bytes.get(index) else {
            return Err(refuse("has digits with no unit"));
        };
        let (bit, factor) = match unit {
            b's' => (1u8, 1u64),
            b'm' => (2, 60),
            b'h' => (4, 3600),
            b'd' => (8, 86400),
            _ => return Err(refuse("has an unknown unit; use s, m, h or d")),
        };
        if seen_units & bit != 0 {
            return Err(refuse("repeats a unit"));
        }
        seen_units |= bit;
        index += 1;
        let value: u64 = digits.parse().map_err(|_| refuse("is not a duration"))?;
        total = value
            .checked_mul(factor)
            .and_then(|seconds| total.checked_add(seconds))
            .ok_or_else(|| refuse("is too large"))?;
    }
    if total == 0 {
        return Err(refuse("must be longer than zero"));
    }
    Ok(total)
}

/// The `await_id` rules: non-empty after trimming (but stored as typed, spaces
/// and all), no control character (C0, DEL, C1: `char::is_control` refuses
/// both control blocks), 1 to 256 bytes of the typed text.
fn check_await_id(value: &str) -> std::result::Result<(), GateFieldError> {
    if value.trim().is_empty() {
        return Err(GateFieldError(
            "await_id must not be empty or all spaces".to_string(),
        ));
    }
    if let Some(control) = value.chars().find(|c| c.is_control()) {
        return Err(GateFieldError(format!(
            "await_id {value:?} contains the control character U+{:04X}",
            control as u32
        )));
    }
    if value.len() > 256 {
        return Err(GateFieldError(format!(
            "await_id is {} bytes; the limit is 256",
            value.len()
        )));
    }
    Ok(())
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
