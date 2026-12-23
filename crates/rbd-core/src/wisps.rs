//! Wisps (`docs/design/remaining-commands.md` section 4): local-only scratch
//! issues stored as `Wisp/<id>.md` notes in the vault's gitignored `Wisp/`
//! folder. A wisp carries the Issue properties with the Wisp id shape
//! `<prefix>-w-<hash>` and is standalone: no dependency edges, comments or
//! gates. Wisps are never in `ready`, `blocked`, `list` or issue counts.
//!
//! Every function here runs inside a connection handed over by
//! [`crate::store::with_store_write`] or [`crate::store::with_store_read`];
//! none of them opens a store. Relate's checkpoint writes and removes the
//! `Wisp/<id>.md` note with the node, so no filesystem call is needed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use relate::{Connection, Value};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::ids::{
    generate_id, generate_wisp_id, random_nonce, structural_shape_reason, MIN_HASH_LEN,
};
use crate::issues::{
    check_priority, check_type, list_of_strings, normalise_labels, opt_i64, opt_str, params, run,
    text, validate_title, Digest, NewIssue, DEFAULT_PRIORITY, DEFAULT_TYPE,
};

/// A wisp in full, as `wisp show` returns it: every Issue property except the
/// digest-only `parent` and `blocked_by` fields, and no `edges` object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Wisp {
    pub id: String,
    pub title: String,
    pub status: String,
    pub priority: i64,
    #[serde(rename = "type")]
    pub type_: String,
    pub assignee: Option<String>,
    pub labels: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    pub created_by: String,
    pub closed_at: Option<String>,
    pub close_reason: Option<String>,
    pub description: Option<String>,
    pub design: Option<String>,
    pub acceptance: Option<String>,
    pub notes: Option<String>,
    pub external_ref: Option<String>,
}

/// What `wisp promote` produced: the old wisp id and the new issue id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PromoteOutcome {
    pub wisp: String,
    pub issue: String,
}

/// What `wisp gc` did: whether it was a dry run, the age echoed, and the
/// candidate and deleted ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GcOutcome {
    pub dry_run: bool,
    pub age: String,
    pub candidates: Vec<String>,
    pub deleted: Vec<String>,
}

/// The properties every wisp read returns, in the order [`Wisp`] carries them
/// after `id`.
const COLUMNS: &str = "w.title, w.status, w.priority, w.type, w.assignee, w.labels, \
                       w.created_at, w.updated_at, w.created_by, w.closed_at, w.close_reason, \
                       w.description, w.design, w.acceptance, w.notes, w.external_ref";

/// Create a wisp inside the caller's write transaction and return its digest.
///
/// The validation and flags match [`crate::issues::create_issue`] minus
/// `parent` and `external_ref` (a wisp is standalone; those fields are
/// ignored). The status is `open` and the id comes from
/// [`generate_wisp_id`], counted over the existing `Wisp` nodes.
pub fn create_wisp(
    conn: &mut Connection,
    new: &NewIssue,
    prefix: &str,
    actor: &str,
    now: &str,
) -> Result<Digest> {
    validate_title(&new.title)?;
    let type_ = new
        .type_
        .clone()
        .unwrap_or_else(|| DEFAULT_TYPE.to_string());
    check_type(&type_)?;
    let priority = new.priority.unwrap_or(DEFAULT_PRIORITY);
    check_priority(priority)?;
    let labels = normalise_labels(new.labels.iter())?;

    let existing = wisp_names(conn)?;
    let nonce = random_nonce();
    let id = generate_wisp_id(
        prefix,
        &new.title,
        now,
        &nonce,
        existing.len() as u64,
        &|candidate| Ok(existing.contains(candidate)),
    )?;

    let mut props: Vec<&str> = vec![
        "name: $name",
        "title: $title",
        "status: 'open'",
        "priority: $priority",
        "type: $type",
        "created_at: $created_at",
        "updated_at: $updated_at",
        "created_by: $created_by",
    ];
    let mut bound: BTreeMap<String, Value> = BTreeMap::new();
    bound.insert("name".to_string(), text(&id));
    bound.insert("title".to_string(), text(&new.title));
    bound.insert("priority".to_string(), Value::Int(priority));
    bound.insert("type".to_string(), text(&type_));
    bound.insert("created_at".to_string(), text(now));
    bound.insert("updated_at".to_string(), text(now));
    bound.insert("created_by".to_string(), text(actor));
    for (key, value) in [
        ("description", new.description.as_ref()),
        ("design", new.design.as_ref()),
        ("acceptance", new.acceptance.as_ref()),
        ("notes", new.notes.as_ref()),
    ] {
        if let Some(value) = value {
            props.push(match key {
                "description" => "description: $description",
                "design" => "design: $design",
                "acceptance" => "acceptance: $acceptance",
                _ => "notes: $notes",
            });
            bound.insert(key.to_string(), text(value));
        }
    }
    if !labels.is_empty() {
        props.push("labels: $labels");
        bound.insert(
            "labels".to_string(),
            Value::List(Arc::new(crate::issues::texts(&labels))),
        );
    }

    let cypher = format!("CREATE (w:Wisp {{{}}})", props.join(", "));
    run(conn, &cypher, bound)?;

    Ok(Digest {
        id,
        title: new.title.clone(),
        status: "open".to_string(),
        priority,
        type_,
        assignee: None,
        parent: None,
        blocked_by: Vec::new(),
    })
}

/// List wisp digests in the same order as `list_issues` (priority, then
/// `created_at`, then id). Closed wisps are excluded unless `all` is set.
pub fn list_wisps(conn: &mut Connection, all: bool) -> Result<Vec<Digest>> {
    let rows = run(
        conn,
        "MATCH (w:Wisp) RETURN w.name, w.title, w.status, w.priority, w.type, w.assignee, \
         w.created_at",
        BTreeMap::new(),
    )?;
    let mut picked: Vec<(i64, String, Digest)> = Vec::new();
    for row in &rows.rows {
        let status = row.get(2).and_then(opt_str).unwrap_or_default();
        if !all && status == "closed" {
            continue;
        }
        let priority = row.get(3).and_then(opt_i64).unwrap_or(DEFAULT_PRIORITY);
        let created_at = row.get(6).and_then(opt_str).unwrap_or_default();
        let digest = Digest {
            id: row.first().and_then(opt_str).unwrap_or_default(),
            title: row.get(1).and_then(opt_str).unwrap_or_default(),
            status,
            priority,
            type_: row
                .get(4)
                .and_then(opt_str)
                .unwrap_or_else(|| DEFAULT_TYPE.to_string()),
            assignee: row.get(5).and_then(opt_str),
            parent: None,
            blocked_by: Vec::new(),
        };
        picked.push((priority, created_at, digest));
    }
    picked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.id.cmp(&b.2.id))
    });
    Ok(picked.into_iter().map(|(_, _, digest)| digest).collect())
}

/// Read one wisp in full; a missing wisp is exit 3.
pub fn show_wisp(conn: &mut Connection, input: &str) -> Result<Wisp> {
    let id = resolve_wisp_id(conn, input)?;
    let rows = run(
        conn,
        &format!("MATCH (w:Wisp {{name: $id}}) RETURN {COLUMNS}"),
        params(&[("id", text(&id))]),
    )?;
    let row = rows
        .rows
        .first()
        .ok_or_else(|| Error::NotFound(format!("wisp {id} not found")))?;
    Ok(wisp_from_row(&id, row))
}

/// Close a wisp: set `closed`, `closed_at` and `updated_at`, and
/// `close_reason` when given. Closing a closed wisp changes nothing (its
/// digest comes back with `updated_at` and `close_reason` untouched).
pub fn close_wisp(
    conn: &mut Connection,
    input: &str,
    reason: Option<&str>,
    now: &str,
) -> Result<Digest> {
    let id = resolve_wisp_id(conn, input)?;
    let status = read_wisp_status(conn, &id)?;
    if status == "closed" {
        return read_wisp_digest(conn, &id);
    }
    let mut bound = params(&[
        ("id", text(&id)),
        ("closed_at", text(now)),
        ("updated_at", text(now)),
    ]);
    let mut set = vec![
        "w.status = 'closed'",
        "w.closed_at = $closed_at",
        "w.updated_at = $updated_at",
    ];
    if let Some(reason) = reason {
        set.push("w.close_reason = $close_reason");
        bound.insert("close_reason".to_string(), text(reason));
    }
    run(
        conn,
        &format!("MATCH (w:Wisp {{name: $id}}) SET {}", set.join(", ")),
        bound,
    )?;
    read_wisp_digest(conn, &id)
}

/// Promote a wisp to a durable issue in the caller's one transaction: mint a
/// new Issue id with [`generate_id`] counted over the existing `Issue` nodes,
/// copy every property and body section keeping `created_at` and `created_by`,
/// set `updated_at` to `now`, and delete the `Wisp` node (its note goes with
/// the checkpoint). A closed wisp promotes as a closed issue.
pub fn promote_wisp(
    conn: &mut Connection,
    _data: &Path,
    input: &str,
    prefix: &str,
    now: &str,
) -> Result<PromoteOutcome> {
    let id = resolve_wisp_id(conn, input)?;
    let rows = run(
        conn,
        "MATCH (w:Wisp {name: $id}) RETURN properties(w)",
        params(&[("id", text(&id))]),
    )?;
    let map = match rows.rows.first().and_then(|row| row.first()) {
        Some(Value::Map(map)) => map.clone(),
        _ => return Err(Error::NotFound(format!("wisp {id} not found"))),
    };
    let mut props: BTreeMap<String, Value> = map
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let title = props.get("title").and_then(opt_str).unwrap_or_default();

    let existing = issue_names(conn)?;
    let nonce = random_nonce();
    let new_id = generate_id(
        prefix,
        &title,
        now,
        &nonce,
        existing.len() as u64,
        &|candidate| Ok(existing.contains(candidate)),
    )?;

    props.remove("name");
    props.insert("name".to_string(), text(&new_id));
    props.insert("updated_at".to_string(), text(now));

    let mut assignments = Vec::with_capacity(props.len());
    let mut bound: BTreeMap<String, Value> = BTreeMap::new();
    for (index, (key, value)) in props.iter().enumerate() {
        assignments.push(format!("`{}`: $p{index}", key.replace('`', "``")));
        bound.insert(format!("p{index}"), value.clone());
    }
    run(
        conn,
        &format!("CREATE (i:Issue {{{}}})", assignments.join(", ")),
        bound,
    )?;
    run(
        conn,
        "MATCH (w:Wisp {name: $id}) DETACH DELETE w",
        params(&[("id", text(&id))]),
    )?;

    Ok(PromoteOutcome {
        wisp: id,
        issue: new_id,
    })
}

/// Delete a wisp and its note; a missing wisp is exit 3.
pub fn delete_wisp(conn: &mut Connection, _data: &Path, input: &str) -> Result<()> {
    let id = resolve_wisp_id(conn, input)?;
    run(
        conn,
        "MATCH (w:Wisp {name: $id}) DETACH DELETE w",
        params(&[("id", text(&id))]),
    )?;
    Ok(())
}

/// Garbage-collect old wisps. Candidates are closed wisps whose `closed_at`
/// is older than `age`, plus (with `abandoned`) open wisps whose `updated_at`
/// is older than `age`. `in_progress` and `deferred` wisps are never
/// candidates. Nothing is deleted unless `force` is set.
pub fn wisp_gc(
    conn: &mut Connection,
    _data: &Path,
    age: Duration,
    abandoned: bool,
    force: bool,
    now: &str,
) -> Result<GcOutcome> {
    let now_ms = parse_rfc3339_millis(now)
        .ok_or_else(|| Error::Unexpected(format!("invalid timestamp {now:?}")))?;
    let age_ms = age.as_millis();
    let rows = run(
        conn,
        "MATCH (w:Wisp) RETURN w.name, w.status, w.closed_at, w.updated_at",
        BTreeMap::new(),
    )?;
    let mut candidates: Vec<String> = Vec::new();
    for row in &rows.rows {
        let Some(id) = row.first().and_then(opt_str) else {
            continue;
        };
        let status = row.get(1).and_then(opt_str).unwrap_or_default();
        let stamp = match status.as_str() {
            "closed" => row.get(2).and_then(opt_str),
            "open" if abandoned => row.get(3).and_then(opt_str),
            _ => None,
        };
        let Some(stamp) = stamp else {
            continue;
        };
        let Some(then_ms) = parse_rfc3339_millis(&stamp) else {
            continue;
        };
        if now_ms > then_ms && now_ms - then_ms > age_ms {
            candidates.push(id);
        }
    }
    candidates.sort();

    let mut deleted = Vec::new();
    if force {
        for id in &candidates {
            run(
                conn,
                "MATCH (w:Wisp {name: $id}) DETACH DELETE w",
                params(&[("id", text(id))]),
            )?;
            deleted.push(id.clone());
        }
    }
    Ok(GcOutcome {
        dry_run: !force,
        age: format_age(age),
        candidates,
        deleted,
    })
}

/// Resolve a wisp-id argument through the one helper every wisp command uses.
///
/// A well-formed full id (`<prefix>-w-<hash>`) matches exactly or not at all
/// (exit 3). Otherwise the argument must carry the `w-` marker and at least
/// [`MIN_HASH_LEN`] characters after it: a suffix of the id such as
/// `w-abcd` or `-w-abcd` abbreviates the hash like an issue read, with an
/// unambiguous match resolving (several matches are exit 6 naming the
/// candidates; no match is exit 3). A bare hash is not a valid wisp reference
/// (exit 6).
pub(crate) fn resolve_wisp_id(conn: &mut Connection, input: &str) -> Result<String> {
    let ids = wisp_names(conn)?;
    resolve_wisp_id_in(&ids, input)
}

fn resolve_wisp_id_in(ids: &BTreeSet<String>, input: &str) -> Result<String> {
    let needle = input.to_ascii_lowercase();
    if structural_shape_reason("Wisp", &needle).is_none() {
        if ids.contains(&needle) {
            return Ok(needle);
        }
        return Err(Error::NotFound(format!("wisp {input} not found")));
    }
    let Some((prefix_part, hash_needle)) = wisp_suffix_parts(&needle) else {
        return Err(Error::Validation(format!(
            "invalid wisp id {input:?}: a wisp id is <prefix>-w-<hash>; a bare hash is not valid (give the full id or a suffix with the `-w-` marker)"
        )));
    };
    if hash_needle.chars().count() < MIN_HASH_LEN {
        return Err(Error::Validation(format!(
            "invalid wisp id {input:?}: a wisp suffix needs at least {MIN_HASH_LEN} characters after `-w-`"
        )));
    }
    let matches: Vec<&String> = ids
        .iter()
        .filter(|id| wisp_matches(id, prefix_part, hash_needle))
        .collect();
    match matches.len() {
        0 => Err(Error::NotFound(format!("wisp {input} not found"))),
        1 => Ok(matches[0].clone()),
        _ => Err(Error::Validation(format!(
            "wisp id {input:?} is ambiguous; it matches {}",
            matches
                .iter()
                .map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// The prefix part and hash abbreviation of a wisp-id suffix: `-w-<hash>`
/// and `w-<hash>` carry an empty prefix part; `<prefix>-w-<hash>` carries the
/// given prefix part (a full-id-shaped argument never reaches this, because it
/// is matched exactly first).
fn wisp_suffix_parts(needle: &str) -> Option<(&str, &str)> {
    if let Some(rest) = needle.strip_prefix("w-") {
        return Some(("", rest));
    }
    needle.rsplit_once("-w-")
}

/// True when `id` (`<prefix>-w-<hash>`) matches the parsed suffix: the prefix
/// part is empty or a suffix of the id's prefix, and the hash starts with the
/// abbreviation.
fn wisp_matches(id: &str, prefix_part: &str, hash_needle: &str) -> bool {
    let Some((id_prefix, hash)) = id.rsplit_once("-w-") else {
        return false;
    };
    if !prefix_part.is_empty() && !id_prefix.ends_with(prefix_part) {
        return false;
    }
    hash.starts_with(hash_needle)
}

fn wisp_names(conn: &mut Connection) -> Result<BTreeSet<String>> {
    let rows = run(conn, "MATCH (w:Wisp) RETURN w.name", BTreeMap::new())?;
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(opt_str))
        .collect())
}

fn issue_names(conn: &mut Connection) -> Result<BTreeSet<String>> {
    let rows = run(conn, "MATCH (i:Issue) RETURN i.name", BTreeMap::new())?;
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(opt_str))
        .collect())
}

fn read_wisp_status(conn: &mut Connection, id: &str) -> Result<String> {
    let rows = run(
        conn,
        "MATCH (w:Wisp {name: $id}) RETURN w.status",
        params(&[("id", text(id))]),
    )?;
    let row = rows
        .rows
        .first()
        .ok_or_else(|| Error::NotFound(format!("wisp {id} not found")))?;
    Ok(row.first().and_then(opt_str).unwrap_or_default())
}

fn read_wisp_digest(conn: &mut Connection, id: &str) -> Result<Digest> {
    let rows = run(
        conn,
        "MATCH (w:Wisp {name: $id}) RETURN w.title, w.status, w.priority, w.type, w.assignee",
        params(&[("id", text(id))]),
    )?;
    let row = rows
        .rows
        .first()
        .ok_or_else(|| Error::NotFound(format!("wisp {id} not found")))?;
    Ok(Digest {
        id: id.to_string(),
        title: row.first().and_then(opt_str).unwrap_or_default(),
        status: row.get(1).and_then(opt_str).unwrap_or_default(),
        priority: row.get(2).and_then(opt_i64).unwrap_or(DEFAULT_PRIORITY),
        type_: row
            .get(3)
            .and_then(opt_str)
            .unwrap_or_else(|| DEFAULT_TYPE.to_string()),
        assignee: row.get(4).and_then(opt_str),
        parent: None,
        blocked_by: Vec::new(),
    })
}

fn wisp_from_row(id: &str, row: &[Value]) -> Wisp {
    let cell = |index: usize| -> &Value { row.get(index).unwrap_or(&Value::Null) };
    Wisp {
        id: id.to_string(),
        title: opt_str(cell(0)).unwrap_or_default(),
        status: opt_str(cell(1)).unwrap_or_default(),
        priority: opt_i64(cell(2)).unwrap_or(DEFAULT_PRIORITY),
        type_: opt_str(cell(3)).unwrap_or_else(|| DEFAULT_TYPE.to_string()),
        assignee: opt_str(cell(4)),
        labels: list_of_strings(cell(5)),
        created_at: opt_str(cell(6)).unwrap_or_default(),
        updated_at: opt_str(cell(7)).unwrap_or_default(),
        created_by: opt_str(cell(8)).unwrap_or_default(),
        closed_at: opt_str(cell(9)),
        close_reason: opt_str(cell(10)),
        description: opt_str(cell(11)),
        design: opt_str(cell(12)),
        acceptance: opt_str(cell(13)),
        notes: opt_str(cell(14)),
        external_ref: opt_str(cell(15)),
    }
}

/// Format an age duration as `<n>d`, `<n>h`, `<n>m` or `<n>s`, using the
/// largest unit that divides it exactly.
fn format_age(age: Duration) -> String {
    let millis = age.as_millis();
    for (unit, per) in [("d", 86_400_000u128), ("h", 3_600_000), ("m", 60_000)] {
        if millis.is_multiple_of(per) {
            return format!("{}{unit}", millis / per);
        }
    }
    format!("{}s", millis / 1000)
}

/// Parse a fixed-width RFC 3339 UTC millisecond timestamp (`YYYY-MM-DDTHH:MM:SS.mmmZ`)
/// into milliseconds since the Unix epoch.
fn parse_rfc3339_millis(text: &str) -> Option<u128> {
    let bytes = text.as_bytes();
    if bytes.len() != 24
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'.'
        || bytes[23] != b'Z'
    {
        return None;
    }
    let number = |start: usize, end: usize| -> Option<u32> { text.get(start..end)?.parse().ok() };
    let year = i64::from(number(0, 4)?);
    let month = number(5, 7)?;
    let day = number(8, 10)?;
    let hour = number(11, 13)?;
    let minute = number(14, 16)?;
    let second = number(17, 19)?;
    let milli = number(20, 23)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
        || milli > 999
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    Some(
        days as u128 * 86_400_000
            + u128::from(hour) * 3_600_000
            + u128::from(minute) * 60_000
            + u128::from(second) * 1_000
            + u128::from(milli),
    )
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`, the inverse of [`crate::time`]'s `civil_from_days`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = (year - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn a_full_wisp_id_matches_exactly_and_never_abbreviates() {
        let store = ids(&["rbd-w-abcd1", "rbd-w-abcd2"]);
        assert_eq!(
            resolve_wisp_id_in(&store, "rbd-w-abcd1").unwrap(),
            "rbd-w-abcd1"
        );
        let err = resolve_wisp_id_in(&store, "rbd-w-abcd").unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err:?}");
        let err = resolve_wisp_id_in(&store, "rbd-w-zzzz").unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err:?}");
    }

    #[test]
    fn a_wisp_suffix_needs_the_marker_and_at_least_four_hash_characters() {
        let store = ids(&["rbd-w-abcd1", "rbd-w-abcd2", "rbd-w-zzzz"]);
        // The marker plus an unambiguous hash abbreviation resolves.
        assert_eq!(
            resolve_wisp_id_in(&store, "w-abcd1").unwrap(),
            "rbd-w-abcd1"
        );
        assert_eq!(
            resolve_wisp_id_in(&store, "-w-abcd1").unwrap(),
            "rbd-w-abcd1"
        );
        assert_eq!(resolve_wisp_id_in(&store, "w-zzzz").unwrap(), "rbd-w-zzzz");
        assert_eq!(resolve_wisp_id_in(&store, "W-ZZZZ").unwrap(), "rbd-w-zzzz");
        // Several matches is exit 6 naming the candidates.
        let err = resolve_wisp_id_in(&store, "w-abcd").unwrap_err();
        assert_eq!(err.exit_code(), 6, "{err:?}");
        assert!(err.message().contains("rbd-w-abcd1"), "{}", err.message());
        assert!(err.message().contains("rbd-w-abcd2"), "{}", err.message());
        // A bare hash is not a wisp reference; a short suffix is refused.
        for bare in ["abcd1", "abcd"] {
            let err = resolve_wisp_id_in(&store, bare).unwrap_err();
            assert_eq!(err.exit_code(), 6, "{bare}: {err:?}");
        }
        let err = resolve_wisp_id_in(&store, "w-abc").unwrap_err();
        assert_eq!(err.exit_code(), 6, "{err:?}");
        // No match is exit 3.
        let err = resolve_wisp_id_in(&store, "w-qqqq").unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err:?}");
    }

    #[test]
    fn timestamps_round_trip_at_millisecond_precision() {
        assert_eq!(parse_rfc3339_millis("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            parse_rfc3339_millis("2025-11-06T12:32:01.001Z"),
            Some(1_762_432_321_001)
        );
        assert_eq!(
            parse_rfc3339_millis("2024-02-29T00:00:00.000Z"),
            Some(1_709_164_800_000)
        );
        assert_eq!(parse_rfc3339_millis("not a timestamp"), None);
        assert_eq!(parse_rfc3339_millis("2024-13-01T00:00:00.000Z"), None);
    }

    #[test]
    fn an_age_formats_in_the_largest_exact_unit() {
        assert_eq!(format_age(Duration::from_secs(86_400)), "1d");
        assert_eq!(format_age(Duration::from_secs(3600)), "1h");
        assert_eq!(format_age(Duration::from_secs(1800)), "30m");
        assert_eq!(format_age(Duration::from_secs(2 * 86_400)), "2d");
    }
}
