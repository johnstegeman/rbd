//! Wisps (`docs/design/remaining-commands.md` section 4): local-only scratch
//! issues stored as `Wisp/<id>.md` notes in the vault's gitignored `Wisp/`
//! folder. A wisp carries the Issue properties with the Wisp id shape
//! `<prefix>-w-<hash>` and is standalone: no dependency edges, comments or
//! gates. Wisps are never in `blocked` or issue counts, `list` and `ready`
//! show them only when asked for (`ListFilter::include_wisps`), and `ready`
//! keeps a closed wisp out.
//!
//! Every function here runs inside a connection handed over by
//! [`crate::store::with_store_write`] or [`crate::store::with_store_read`];
//! none of them opens a store. Relate's checkpoint writes and removes the
//! `Wisp/<id>.md` note with the node, so no filesystem call is needed.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use relate::{Connection, Value};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::ids::{
    generate_id, generate_wisp_id, parse_id, random_nonce, structural_shape_reason, wisp_suffix,
    IdKind, MIN_HASH_LEN,
};
use crate::issues::{
    check_priority, check_type, create_note, list_of_strings, normalise_labels, opt_i64, opt_str,
    params, run, sorted_labels, text, validate_title, Digest, NewIssue, NewNote, DEFAULT_PRIORITY,
    DEFAULT_TYPE,
};
use crate::time::parse_rfc3339_millis;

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
    if !new.set_metadata.is_empty() {
        return Err(Error::Usage("wisps have no metadata".to_string()));
    }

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

    create_note(
        conn,
        &NewNote {
            label: "Wisp",
            id: &id,
            new,
            type_: &type_,
            priority,
            labels: &labels,
            actor,
            now,
            write_external_ref: false,
        },
    )?;

    Ok(Digest {
        id,
        title: new.title.clone(),
        status: "open".to_string(),
        priority,
        type_,
        assignee: None,
        parent: None,
        blocked_by: Vec::new(),
        labels,
        updated_at: now.to_string(),
        wisp: false,
    })
}

/// Every wisp as a listing row, closed ones included, as
/// `(priority, created_at, digest)` in no particular order: the caller filters
/// and sorts the whole listing. A row carries sorted labels and `updated_at`,
/// and the `wisp: true` marker when `marked` is set (merged-listing rows); a
/// wisp has no parent or blockers either way.
pub(crate) fn wisp_listing_rows(
    conn: &mut Connection,
    marked: bool,
) -> Result<Vec<(i64, String, Digest)>> {
    let rows = run(
        conn,
        "MATCH (w:Wisp) RETURN w.name, w.title, w.status, w.priority, w.type, w.assignee, \
         w.created_at, w.labels, w.updated_at",
        BTreeMap::new(),
    )?;
    let mut picked: Vec<(i64, String, Digest)> = Vec::with_capacity(rows.rows.len());
    for row in &rows.rows {
        let priority = row.get(3).and_then(opt_i64).unwrap_or(DEFAULT_PRIORITY);
        let created_at = row.get(6).and_then(opt_str).unwrap_or_default();
        let digest = Digest {
            id: row.first().and_then(opt_str).unwrap_or_default(),
            title: row.get(1).and_then(opt_str).unwrap_or_default(),
            status: row.get(2).and_then(opt_str).unwrap_or_default(),
            priority,
            type_: row
                .get(4)
                .and_then(opt_str)
                .unwrap_or_else(|| DEFAULT_TYPE.to_string()),
            assignee: row.get(5).and_then(opt_str),
            parent: None,
            blocked_by: Vec::new(),
            labels: sorted_labels(row, 7),
            updated_at: row.get(8).and_then(opt_str).unwrap_or_default(),
            wisp: marked,
        };
        picked.push((priority, created_at, digest));
    }
    Ok(picked)
}

/// Sort listing rows into the one deterministic order every listing uses:
/// priority, then `created_at`, then id.
pub(crate) fn sort_rows(rows: &mut [(i64, String, Digest)]) {
    rows.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.id.cmp(&b.2.id))
    });
}

/// List wisp digests in the same order as `list_issues` (priority, then
/// `created_at`, then id). Closed wisps are excluded unless `all` is set. The
/// rows keep the `wisp list` shape: wisps by construction, so no `wisp` marker.
pub fn list_wisps(conn: &mut Connection, all: bool) -> Result<Vec<Digest>> {
    let mut picked = wisp_listing_rows(conn, false)?;
    if !all {
        picked.retain(|(_, _, digest)| digest.status != "closed");
    }
    sort_rows(&mut picked);
    Ok(picked.into_iter().map(|(_, _, digest)| digest).collect())
}

/// Read one wisp in full; a missing wisp is exit 3. `prefix` is the store's
/// configured id prefix.
pub fn show_wisp(conn: &mut Connection, input: &str, prefix: &str) -> Result<Wisp> {
    let id = resolve_wisp_id(conn, input, prefix)?;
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
    prefix: &str,
    reason: Option<&str>,
    now: &str,
) -> Result<Digest> {
    let id = resolve_wisp_id(conn, input, prefix)?;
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
    input: &str,
    prefix: &str,
    now: &str,
) -> Result<PromoteOutcome> {
    let id = resolve_wisp_id(conn, input, prefix)?;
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

/// Delete a wisp and its note; a missing wisp is exit 3. Relate's checkpoint
/// removes the `Wisp/<id>.md` note along with the node.
pub fn delete_wisp(conn: &mut Connection, input: &str, prefix: &str) -> Result<()> {
    let id = resolve_wisp_id(conn, input, prefix)?;
    run(
        conn,
        "MATCH (w:Wisp {name: $id}) DETACH DELETE w",
        params(&[("id", text(&id))]),
    )?;
    Ok(())
}

/// The default `wisp gc` age: `"24h"`.
pub const DEFAULT_WISP_GC_AGE: &str = "24h";

/// Parse a `wisp gc` age value: `<n>m`, `<n>h` or `<n>d`; anything else is a
/// usage error naming the value.
pub fn parse_wisp_age(text: &str) -> Result<Duration> {
    let invalid = || Error::Usage(format!("invalid age {text:?}; expected <n>m, <n>h or <n>d"));
    let bytes = text.as_bytes();
    if bytes.len() < 2 || !bytes[..bytes.len() - 1].iter().all(u8::is_ascii_digit) {
        return Err(invalid());
    }
    let per_second: u64 = match bytes[bytes.len() - 1] {
        b'm' => 60,
        b'h' => 3_600,
        b'd' => 86_400,
        _ => return Err(invalid()),
    };
    let count: u64 = text[..bytes.len() - 1].parse().map_err(|_| invalid())?;
    let seconds = count.checked_mul(per_second).ok_or_else(invalid)?;
    Ok(Duration::from_secs(seconds))
}

/// Garbage-collect old wisps. Candidates are closed wisps whose `closed_at`
/// is older than `age`, plus (with `abandoned`) open wisps whose `updated_at`
/// is older than `age`. `in_progress` and `deferred` wisps are never
/// candidates. Nothing is deleted unless `force` is set. `age_text` is the
/// caller's `--age` label, echoed back as [`GcOutcome.age`] exactly as given.
/// A wisp whose `closed_at` or `updated_at` is missing or not a fixed-width
/// millisecond RFC 3339 timestamp is skipped and never collected.
pub fn wisp_gc(
    conn: &mut Connection,
    age: Duration,
    age_text: &str,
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
        age: age_text.to_string(),
        candidates,
        deleted,
    })
}

/// Resolve a wisp-id argument through the one helper every wisp command uses.
///
/// A well-formed full id (`<prefix>-w-<hash>`) with the store's own prefix
/// matches exactly or not at all (exit 3). Otherwise the argument must carry
/// the `w-` marker and at least [`MIN_HASH_LEN`] characters after it: a suffix
/// of the id such as `w-abcd` or `-w-abcd` abbreviates the hash like an issue
/// read, and a dash-truncated prefix such as `bd-w-abcd1` abbreviates both the
/// prefix and the hash (the prefix part is a suffix of the id's prefix), with
/// an unambiguous match resolving (several matches are exit 6 naming the
/// candidates; no match is exit 3). A bare hash is not a valid wisp reference
/// (exit 6).
pub fn resolve_wisp_id(conn: &mut Connection, input: &str, prefix: &str) -> Result<String> {
    let ids = wisp_names(conn)?;
    resolve_wisp_id_in(&ids, input, prefix)
}

/// True when `input` can name a wisp at all: a full `<prefix>-w-<hash>` id, or
/// the `w-<hash>`, `-w-<hash>` and `<partial>-w-<hash>` abbreviation forms.
/// Anything else is an issue id to [`resolve_wisp_id`], which refuses it as
/// not a wisp id.
pub(crate) fn is_wisp_reference(input: &str) -> bool {
    wisp_suffix(&input.to_ascii_lowercase()).is_some()
}

fn resolve_wisp_id_in(ids: &BTreeSet<String>, input: &str, prefix: &str) -> Result<String> {
    let needle = input.to_ascii_lowercase();
    if structural_shape_reason("Wisp", &needle).is_none() {
        if ids.contains(&needle) {
            return Ok(needle);
        }
        // A full-id-shaped argument with the store's own prefix matches
        // exactly or not at all; a dash-truncated prefix is a suffix
        // abbreviation and falls through below.
        if let Ok(shape) = parse_id(&needle) {
            if shape.kind == IdKind::Wisp && shape.prefix == prefix {
                return Err(Error::NotFound(format!("wisp {input} not found")));
            }
        }
    }
    let Some((prefix_part, hash_needle)) = wisp_suffix(&needle) else {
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

/// True when `id` (`<prefix>-w-<hash>`) matches the parsed suffix: the prefix
/// part is empty or a suffix of the id's prefix, and the hash starts with the
/// abbreviation.
fn wisp_matches(id: &str, prefix_part: &str, hash_needle: &str) -> bool {
    let Ok(shape) = parse_id(id) else {
        return false;
    };
    if shape.kind != IdKind::Wisp {
        return false;
    }
    if !prefix_part.is_empty() && !shape.prefix.ends_with(prefix_part) {
        return false;
    }
    shape.hash.starts_with(hash_needle)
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
        "MATCH (w:Wisp {name: $id}) RETURN w.title, w.status, w.priority, w.type, w.assignee, \
         w.labels, w.updated_at",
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
        labels: sorted_labels(row, 5),
        updated_at: row.get(6).and_then(opt_str).unwrap_or_default(),
        wisp: false,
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
            resolve_wisp_id_in(&store, "rbd-w-abcd1", "rbd").unwrap(),
            "rbd-w-abcd1"
        );
        let err = resolve_wisp_id_in(&store, "rbd-w-abcd", "rbd").unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err:?}");
        let err = resolve_wisp_id_in(&store, "rbd-w-zzzz", "rbd").unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err:?}");
    }

    #[test]
    fn a_wisp_suffix_needs_the_marker_and_at_least_four_hash_characters() {
        let store = ids(&["rbd-w-abcd1", "rbd-w-abcd2", "rbd-w-zzzz"]);
        // The marker plus an unambiguous hash abbreviation resolves.
        assert_eq!(
            resolve_wisp_id_in(&store, "w-abcd1", "rbd").unwrap(),
            "rbd-w-abcd1"
        );
        assert_eq!(
            resolve_wisp_id_in(&store, "-w-abcd1", "rbd").unwrap(),
            "rbd-w-abcd1"
        );
        // A dash-truncated prefix abbreviates the prefix too.
        assert_eq!(
            resolve_wisp_id_in(&store, "bd-w-abcd1", "rbd").unwrap(),
            "rbd-w-abcd1"
        );
        assert_eq!(
            resolve_wisp_id_in(&store, "w-zzzz", "rbd").unwrap(),
            "rbd-w-zzzz"
        );
        assert_eq!(
            resolve_wisp_id_in(&store, "W-ZZZZ", "rbd").unwrap(),
            "rbd-w-zzzz"
        );
        // Several matches is exit 6 naming the candidates.
        let err = resolve_wisp_id_in(&store, "w-abcd", "rbd").unwrap_err();
        assert_eq!(err.exit_code(), 6, "{err:?}");
        assert!(err.message().contains("rbd-w-abcd1"), "{}", err.message());
        assert!(err.message().contains("rbd-w-abcd2"), "{}", err.message());
        // A bare hash is not a wisp reference; a short suffix is refused.
        for bare in ["abcd1", "abcd"] {
            let err = resolve_wisp_id_in(&store, bare, "rbd").unwrap_err();
            assert_eq!(err.exit_code(), 6, "{bare}: {err:?}");
        }
        let err = resolve_wisp_id_in(&store, "w-abc", "rbd").unwrap_err();
        assert_eq!(err.exit_code(), 6, "{err:?}");
        // No match is exit 3.
        let err = resolve_wisp_id_in(&store, "w-qqqq", "rbd").unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err:?}");
    }

    #[test]
    fn a_dashed_store_prefix_resolves_its_wisp_suffixes() {
        let store = ids(&["pi-rex-w-abd1", "pi-rex-w-abd2"]);
        assert_eq!(
            resolve_wisp_id_in(&store, "rex-w-abd1", "pi-rex").unwrap(),
            "pi-rex-w-abd1"
        );
        assert_eq!(
            resolve_wisp_id_in(&store, "pi-rex-w-abd2", "pi-rex").unwrap(),
            "pi-rex-w-abd2"
        );
        // A full wisp id of the store's own prefix that is not there is a
        // not-found refusal, as in the `rbd` cases.
        let err = resolve_wisp_id_in(&store, "pi-rex-w-zzzz", "pi-rex").unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err:?}");
        // A hash below the minting floor is refused the same way.
        let err = resolve_wisp_id_in(&store, "pi-rex-w-ab", "pi-rex").unwrap_err();
        assert_eq!(err.exit_code(), 6, "{err:?}");
    }
}
