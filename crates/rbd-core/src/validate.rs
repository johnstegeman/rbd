//! Store validation (design section 4), shared by `sync` and `doctor`.
//!
//! [`validate_store`] runs the six rules of `docs/design/sync.md` section 4 in
//! the caller's open write transaction, **before** the explicit checkpoint
//! (ADR 0011 decision 1): an explicit checkpoint writes a note for every stub
//! node, after which "no note file" no longer identifies one.
//!
//! Every fix is recorded as a [`ConflictRecord`] with `at` and `actor` set and
//! `sync` empty (the caller commits, checkpoints and fills `sync`). The rules
//! run in order 1 to 6, and within each rule the order is fixed (sorted ids,
//! sorted parents, fixed labels), so two clones validating the same merged
//! graph drop the same edges and reach the same graph: the tie-breaks are the
//! design's, not an accident of storage order.
//!
//! The record shapes this module writes, per kind:
//!
//! - `stub_removed`: `id` is the node's name; `detail` names the label and the
//!   note file that was missing.
//! - `wisp_edge_removed`: `id` is the durable issue the edge was stored on,
//!   `lost` is the edge as `<TYPE>->Wisp/<name>`, `detail` has `from`, `type`
//!   and `to`.
//! - `cycle_fixed`: `id` is the issue the dropped edge was stored on, `lost` is
//!   `<TYPE>->Issue/<name>`, `detail` carries the edge and the cycle it broke.
//! - `two_parents_fixed`: `id` is the child, `kept` the parent that stays and
//!   `lost` the dropped parent, one record per dropped edge; `detail` lists
//!   every parent the child had.
//! - `claim_normalised`: `field` is `status`, `kept` the status now stored and
//!   `lost` the one it replaced; `detail` carries the claim fields, untouched.
//! - `bad_id`: `id` is the note path `<Label>/<file name>`, the note and its
//!   node are left alone, and `detail` says why the name breaks its label's
//!   id shape (`{label, reason}`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use relate::Connection;

use crate::conflicts::ConflictRecord;
use crate::deps::{find_cycles, find_two_parents, parent_edges, precedence_edge};
use crate::driver::is_relationship_type;
use crate::error::{Error, Result};
use crate::ids::label_shape_reason;
use crate::issues::{opt_str, params, run, text};

/// The vault's note directories, in the order the rules walk them.
pub(crate) const NOTE_LABELS: [&str; 5] = ["Issue", "Wisp", "Gate", "Comment", "Memory"];

/// The labels a Wisp edge must not come from (rule 2): everything but Wisp.
pub(crate) const DURABLE_LABELS: [&str; 4] = ["Issue", "Gate", "Comment", "Memory"];

/// The labels whose `status` and claim fields rule 5 normalises: the two
/// labels that carry the Issue property model.
pub(crate) const CLAIM_LABELS: [&str; 2] = ["Issue", "Wisp"];

/// One claim-field inconsistency: the status it normalises to and the problem
/// phrase `doctor` reports for the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClaimInconsistency {
    pub target: &'static str,
    pub problem: &'static str,
}

/// The claim-field inconsistency of a node, or `None` when the claim fields
/// and status agree: a claim on an `open` node makes it `in_progress`, and an
/// `in_progress` node with no claim becomes `open`.
pub(crate) fn claim_inconsistency(status: &str, claimed: bool) -> Option<ClaimInconsistency> {
    match (status, claimed) {
        ("open", true) => Some(ClaimInconsistency {
            target: "in_progress",
            problem: "is open but carries a claim",
        }),
        ("in_progress", false) => Some(ClaimInconsistency {
            target: "open",
            problem: "is in_progress with no claim",
        }),
        _ => None,
    }
}
/// Rule 3's scheduling edge types as `(relationship label, dep type)`. The
/// dep type is the name [`precedence_edge`] takes.
const SCHEDULING: [(&str, &str); 3] = [
    ("BLOCKS", "blocks"),
    ("WAITS_FOR", "waits_for"),
    ("PARENT_OF", "parent_of"),
];

/// Files relate writes into a label directory that are generated views, not
/// notes: they have no node and are no id at all.
pub(crate) const GENERATED_VIEWS: [&str; 2] = ["index.md", "log.md"];

/// Run the design section 4 validation in the caller's open write transaction.
///
/// Fixes are applied in the graph and returned as records with `at`/`actor`
/// set and `sync` empty; the caller commits, checkpoints and fills `sync`.
/// `data` is the store's data directory (the vault): a node is a stub when
/// `<data>/<Label>/<name>.md` is not a file. `prefix` is the store's issue id
/// prefix, which every `Issue` and `Wisp` id starts with. `created` holds the
/// `(label, name)` nodes created in this transaction: relate writes note files
/// only at checkpoint, so rule 1 treats those nodes as present.
pub fn validate_store(
    conn: &mut Connection,
    data: &Path,
    prefix: &str,
    actor: &str,
    at: &str,
    created: &BTreeSet<(String, String)>,
) -> Result<Vec<ConflictRecord>> {
    let mut records = Records::new(actor, at);
    remove_stubs(conn, data, created, &mut records)?;
    remove_wisp_edges(conn, &mut records)?;
    fix_cycles(conn, &mut records)?;
    fix_two_parents(conn, &mut records)?;
    normalise_claims(conn, &mut records)?;
    report_bad_ids(data, prefix, &mut records)?;
    Ok(records.records)
}

/// The records one validation pass produces: the sink the rules append to, so
/// every record carries the same `at` and `actor`, and `sync` stays empty for
/// the caller to fill.
struct Records<'a> {
    actor: &'a str,
    at: &'a str,
    records: Vec<ConflictRecord>,
}

impl<'a> Records<'a> {
    fn new(actor: &'a str, at: &'a str) -> Records<'a> {
        Records {
            actor,
            at,
            records: Vec::new(),
        }
    }

    fn push(&mut self, record: NewRecord<'_>) {
        self.records.push(ConflictRecord {
            at: self.at.to_string(),
            sync: String::new(),
            actor: self.actor.to_string(),
            kind: record.kind.to_string(),
            id: record.id,
            field: record.field.map(str::to_string),
            kept: record.kept,
            lost: record.lost,
            detail: record.detail,
        });
    }
}

/// The fields of one record a rule is about to append, named at the call site
/// so a call cannot silently swap `kept` for `lost`.
struct NewRecord<'a> {
    kind: &'a str,
    id: String,
    field: Option<&'a str>,
    kept: serde_json::Value,
    lost: serde_json::Value,
    detail: serde_json::Value,
}

/// The note file a node of `label` and `name` would have in the vault.
fn note_path(data: &Path, label: &str, name: &str) -> PathBuf {
    data.join(label).join(format!("{name}.md"))
}

/// Rule 1: delete every node with no note file in its label directory, with
/// its edges. Such a node is the property-less stub a deleted note or a link
/// to a missing note leaves behind (ADR 0002 decision 4). A node created in
/// this transaction is not a stub: relate writes its note file only at the
/// checkpoint, so `created` names the `(label, name)` pairs to keep.
fn remove_stubs(
    conn: &mut Connection,
    data: &Path,
    created: &BTreeSet<(String, String)>,
    records: &mut Records,
) -> Result<()> {
    for label in NOTE_LABELS {
        for name in node_names(conn, label)? {
            if !created.is_empty() && created.contains(&(label.to_string(), name.clone())) {
                continue;
            }
            if note_path(data, label, &name).is_file() {
                continue;
            }
            run(
                conn,
                &format!("MATCH (n:{label} {{name: $name}}) DETACH DELETE n"),
                params(&[("name", text(&name))]),
            )?;
            records.push(NewRecord {
                kind: "stub_removed",
                id: name.clone(),
                field: None,
                kept: serde_json::json!(null),
                lost: serde_json::json!(null),
                detail: serde_json::json!({
                    "label": label,
                    "note": format!("{label}/{name}.md"),
                }),
            });
        }
    }
    Ok(())
}

/// Every node name of one label, sorted, so a rule walks the graph in the same
/// order on every clone. A node without a name has no note file to look for
/// and no id to record: it is left alone.
pub(crate) fn node_names(conn: &mut Connection, label: &str) -> Result<Vec<String>> {
    let rows = run(
        conn,
        &format!("MATCH (n:{label}) RETURN n.name"),
        BTreeMap::new(),
    )?;
    let mut names: Vec<String> = rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(opt_str))
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// The note files of one label directory (`<data>/<label>`), sorted by file
/// name: every `.md` entry that is a regular file and not a generated view
/// ([`GENERATED_VIEWS`]). A missing directory has no notes. `validate`'s
/// `bad_id` rule and `doctor`'s `notes` check both walk the vault through this
/// one helper, so the two see the same files and report the same read errors.
pub(crate) fn note_files(data: &Path, label: &str) -> Result<Vec<String>> {
    let directory = data.join(label);
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(Error::Unexpected(format!(
                "cannot read {}: {err}",
                directory.display()
            )))
        }
    };
    let mut files: Vec<String> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| {
            Error::Unexpected(format!("cannot read {}: {err}", directory.display()))
        })?;
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let generated_view = GENERATED_VIEWS
            .iter()
            .any(|view| file_name.eq_ignore_ascii_case(view));
        if generated_view || !directory.join(&file_name).is_file() {
            continue;
        }
        if file_name.ends_with(".md") {
            files.push(file_name);
        }
    }
    files.sort();
    Ok(files)
}

/// Rule 2: delete every edge from a durable node to a `Wisp` node. A wisp is
/// local-only (`Wisp/` never leaves the machine); a link to it arrives through
/// a merge and must not stay in a durable note.
fn remove_wisp_edges(conn: &mut Connection, records: &mut Records) -> Result<()> {
    for label in DURABLE_LABELS {
        let rows = run(
            conn,
            &format!("MATCH (a:{label})-[r]->(b:Wisp) RETURN a.name, type(r), b.name"),
            BTreeMap::new(),
        )?;
        let mut edges: Vec<(String, String, String)> = rows
            .rows
            .iter()
            .filter_map(|row| {
                Some((
                    row.first().and_then(opt_str)?,
                    row.get(1).and_then(opt_str)?,
                    row.get(2).and_then(opt_str)?,
                ))
            })
            .collect();
        edges.sort();
        edges.dedup();
        for (from, type_, to) in edges {
            // The type is a graph value, so it is never interpolated into
            // Cypher unless it is a plain relationship identifier.
            if !is_relationship_type(&type_) {
                return Err(Error::Validation(format!(
                    "cannot remove the {type_:?} edge from {label}/{from} to Wisp/{to}: not a relationship type"
                )));
            }
            delete_edge(conn, &type_, label, &from, "Wisp", &to)?;
            records.push(NewRecord {
                kind: "wisp_edge_removed",
                id: from.clone(),
                field: None,
                kept: serde_json::json!(null),
                lost: serde_json::json!(format!("{type_}->Wisp/{to}")),
                detail: serde_json::json!({ "from": from, "type": type_, "to": to }),
            });
        }
    }
    Ok(())
}

/// One stored scheduling edge of the durable graph (rule 3): its relationship
/// label, its dep type name, its stored direction and its `created_at`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredEdge {
    label: &'static str,
    type_: &'static str,
    from: String,
    to: String,
    /// The target node's label directory; scheduling edges are between Issues
    /// today, and the record keeps the label the edge actually points at.
    to_label: &'static str,
    /// The edge's `created_at`, or the empty string when it has none (the
    /// oldest, as in the merge rules).
    created_at: String,
}

impl StoredEdge {
    /// The edge key the tie-break compares: `from|type|to`, in the stored
    /// direction, with the relationship label as the type.
    fn key(&self) -> String {
        format!("{}|{}|{}", self.from, self.label, self.to)
    }

    /// The edge as the record's `lost` value: `<TYPE>-><Label>/<name>`.
    fn edge_ref(&self) -> String {
        format!("{}->{}/{}", self.label, self.to_label, self.to)
    }

    /// Rule 3's protection: a `PARENT_OF` edge from a dotted child's dotted
    /// parent (the id up to its last `.`) to that child is never dropped; the
    /// child id names it, so dropping it would leave the id without its
    /// parent.
    fn is_dotted_parent(&self) -> bool {
        self.type_ == "parent_of"
            && self
                .to
                .rsplit_once('.')
                .is_some_and(|(parent, _)| parent == self.from)
    }
}

/// Rule 3: cycles over BLOCKS, WAITS_FOR and PARENT_OF in precedence
/// orientation. In each cycle the edge with the latest `created_at` is dropped
/// (tie: the larger edge key `from|type|to`), never a dotted parent's
/// PARENT_OF edge onto its dotted child; the cycle search repeats until the
/// graph is acyclic, so a graph with overlapping cycles is fixed completely.
fn fix_cycles(conn: &mut Connection, records: &mut Records) -> Result<()> {
    let mut edges = read_scheduling_edges(conn)?;
    loop {
        let pairs: Vec<(String, String)> = edges
            .iter()
            .filter_map(|edge| precedence_edge(edge.type_, &edge.from, &edge.to))
            .collect();
        let Some(cycle) = find_cycles(&pairs).into_iter().next() else {
            break;
        };
        let in_cycle = cycle_pairs(&cycle);
        let mut candidates: Vec<&StoredEdge> = edges
            .iter()
            .filter(|edge| !edge.is_dotted_parent())
            .filter(|edge| {
                precedence_edge(edge.type_, &edge.from, &edge.to)
                    .is_some_and(|pair| in_cycle.contains(&pair))
            })
            .collect();
        candidates.sort_by(|a, b| {
            (a.created_at.as_str(), a.key()).cmp(&(b.created_at.as_str(), b.key()))
        });
        let Some(picked) = candidates.last().map(|edge| (*edge).clone()) else {
            // Every edge of the cycle is a dotted parent edge, which cannot
            // happen in a graph whose dotted ids form a tree; stop rather than
            // spin on a cycle nothing may drop.
            break;
        };
        delete_edge(
            conn,
            picked.label,
            "Issue",
            &picked.from,
            picked.to_label,
            &picked.to,
        )?;
        edges.retain(|edge| {
            !(edge.label == picked.label && edge.from == picked.from && edge.to == picked.to)
        });
        let created_at = if picked.created_at.is_empty() {
            serde_json::json!(null)
        } else {
            serde_json::json!(picked.created_at)
        };
        records.push(NewRecord {
            kind: "cycle_fixed",
            id: picked.from.clone(),
            field: None,
            kept: serde_json::json!(null),
            lost: serde_json::json!(picked.edge_ref()),
            detail: serde_json::json!({
                "cycle": cycle,
                "from": picked.from,
                "to": picked.to,
                "type": picked.label,
                "created_at": created_at,
            }),
        });
    }
    Ok(())
}

/// Every stored BLOCKS, WAITS_FOR and PARENT_OF edge between Issues, sorted by
/// relationship label and endpoints. Edges touching a Wisp are not part of the
/// scheduling graph (the same graph [`crate::deps::precedence_edges`] reads).
fn read_scheduling_edges(conn: &mut Connection) -> Result<Vec<StoredEdge>> {
    let mut edges = Vec::new();
    for (label, type_) in SCHEDULING {
        let rows = run(
            conn,
            &format!("MATCH (a:Issue)-[r:{label}]->(b:Issue) RETURN a.name, b.name, r.created_at"),
            BTreeMap::new(),
        )?;
        for row in &rows.rows {
            let (Some(from), Some(to)) =
                (row.first().and_then(opt_str), row.get(1).and_then(opt_str))
            else {
                continue;
            };
            edges.push(StoredEdge {
                label,
                type_,
                from,
                to,
                to_label: "Issue",
                created_at: row.get(2).and_then(opt_str).unwrap_or_default(),
            });
        }
    }
    edges.sort_by(|a, b| (a.label, &a.from, &a.to).cmp(&(b.label, &b.from, &b.to)));
    edges.dedup();
    Ok(edges)
}

/// The precedence edges of one reported cycle: each node to the next, and the
/// last back to the first (a one-node report is a self edge).
fn cycle_pairs(cycle: &[String]) -> Vec<(String, String)> {
    let len = cycle.len();
    (0..len)
        .map(|index| (cycle[index].clone(), cycle[(index + 1) % len].clone()))
        .collect()
}

/// Rule 4: an issue with more than one parent keeps one. The parent the
/// child's dotted id names is kept when it is one of them; otherwise the
/// parent whose PARENT_OF edge has the earliest `created_at` (tie: the smaller
/// parent id). The rest are dropped, one `two_parents_fixed` record each.
fn fix_two_parents(conn: &mut Connection, records: &mut Records) -> Result<()> {
    let created_at = parent_created_at(conn)?;
    for (child, parents) in find_two_parents(&parent_edges(conn)?) {
        let keep = match child.rsplit_once('.').map(|(parent, _)| parent) {
            Some(named) if parents.iter().any(|parent| parent == named) => named.to_string(),
            _ => {
                let mut ranked: Vec<&String> = parents.iter().collect();
                ranked.sort_by(|a, b| {
                    let at_a = created_at
                        .get(&(a.to_string(), child.clone()))
                        .cloned()
                        .unwrap_or_default();
                    let at_b = created_at
                        .get(&(b.to_string(), child.clone()))
                        .cloned()
                        .unwrap_or_default();
                    (at_a, a.as_str()).cmp(&(at_b, b.as_str()))
                });
                ranked[0].clone()
            }
        };
        for parent in &parents {
            if *parent == keep {
                continue;
            }
            delete_edge(conn, "PARENT_OF", "Issue", parent, "Issue", &child)?;
            records.push(NewRecord {
                kind: "two_parents_fixed",
                id: child.clone(),
                field: None,
                kept: serde_json::json!(keep),
                lost: serde_json::json!(parent),
                detail: serde_json::json!({ "parents": parents.clone() }),
            });
        }
    }
    Ok(())
}

/// Every stored `PARENT_OF` edge's `created_at`, keyed by `(parent, child)`.
fn parent_created_at(conn: &mut Connection) -> Result<BTreeMap<(String, String), String>> {
    let rows = run(
        conn,
        "MATCH (p:Issue)-[r:PARENT_OF]->(c:Issue) RETURN p.name, c.name, r.created_at",
        BTreeMap::new(),
    )?;
    let mut map = BTreeMap::new();
    for row in &rows.rows {
        let (Some(parent), Some(child)) =
            (row.first().and_then(opt_str), row.get(1).and_then(opt_str))
        else {
            continue;
        };
        map.insert(
            (parent, child),
            row.get(2).and_then(opt_str).unwrap_or_default(),
        );
    }
    Ok(map)
}

/// Rule 5: the claim normalisation of design 2.2. A claim on an issue whose
/// status is `open` makes it `in_progress`; an `in_progress` issue with no
/// claim becomes `open`. Every other combination is left: a `closed` or
/// `deferred` issue keeps its claim, as the commands allow.
fn normalise_claims(conn: &mut Connection, records: &mut Records) -> Result<()> {
    for label in CLAIM_LABELS {
        let rows = run(
            conn,
            &format!("MATCH (n:{label}) RETURN n.name, n.status, n.claimed_by, n.claimed_at"),
            BTreeMap::new(),
        )?;
        let mut nodes: Vec<(String, String, Option<String>, Option<String>)> = rows
            .rows
            .iter()
            .filter_map(|row| {
                Some((
                    row.first().and_then(opt_str)?,
                    row.get(1).and_then(opt_str)?,
                    row.get(2).and_then(opt_str),
                    row.get(3).and_then(opt_str),
                ))
            })
            .collect();
        nodes.sort_by(|a, b| a.0.cmp(&b.0));
        for (id, status, claimed_by, claimed_at) in nodes {
            let Some(fixed) = claim_inconsistency(&status, claimed_by.is_some()) else {
                continue;
            };
            run(
                conn,
                &format!("MATCH (n:{label} {{name: $id}}) SET n.status = $status"),
                params(&[("id", text(&id)), ("status", text(fixed.target))]),
            )?;
            records.push(NewRecord {
                kind: "claim_normalised",
                id,
                field: Some("status"),
                kept: serde_json::json!(fixed.target),
                lost: serde_json::json!(status),
                detail: serde_json::json!({ "claimed_by": claimed_by, "claimed_at": claimed_at }),
            });
        }
    }
    Ok(())
}

/// Rule 6: a note whose name breaks its label's id shape is reported and left
/// alone: its file is not touched and its node is not deleted. The shape is
/// per label ([`label_shape_reason`]), which checks the prefix of an `Issue`
/// or `Wisp` id and its hash floor, never the store's adaptive hash length:
/// ADR 0005 never lengthens a pre-existing id. The name is the file's stem,
/// read from the vault's note directories the way a person sees them on disk.
/// The generated views (`index.md`, `log.md`) are not notes. A file name that
/// is not valid UTF-8 is reported under its lossy name rather than skipped
/// silently.
fn report_bad_ids(data: &Path, prefix: &str, records: &mut Records) -> Result<()> {
    for label in NOTE_LABELS {
        for file_name in note_files(data, label)? {
            let name = &file_name[..file_name.len() - ".md".len()];
            let Some(reason) = label_shape_reason(label, name, prefix) else {
                continue;
            };
            records.push(NewRecord {
                kind: "bad_id",
                id: format!("{label}/{file_name}"),
                field: None,
                kept: serde_json::json!(null),
                lost: serde_json::json!(null),
                detail: serde_json::json!({ "label": label, "reason": reason }),
            });
        }
    }
    Ok(())
}

/// Delete one stored edge, given its relationship label (a constant of this
/// module) and its endpoints and labels.
fn delete_edge(
    conn: &mut Connection,
    edge_label: &str,
    from_label: &str,
    from: &str,
    to_label: &str,
    to: &str,
) -> Result<()> {
    run(
        conn,
        &format!(
            "MATCH (a:{from_label} {{name: $from}})-[r:{edge_label}]->(b:{to_label} {{name: $to}}) \
             DELETE r"
        ),
        params(&[("from", text(from)), ("to", text(to))]),
    )?;
    Ok(())
}
