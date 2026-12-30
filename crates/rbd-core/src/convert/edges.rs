use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::deps::{find_cycle, precedence_edge};

// --- dependencies (contract section 5) ---------------------------------------

/// What one bd dependency maps to (contract section 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DepMapping {
    /// One of the four identity types (`authored-by`, `assigned-to`,
    /// `approved-by`, `attests`): not an issue relation, counted under
    /// `dropped.edges.identity` and dropped.
    Identity,
    /// An rbd edge between two issues.
    Edge {
        /// The rbd edge label: `BLOCKS`, `WAITS_FOR`, `PARENT_OF`, `RELATED`
        /// or `DISCOVERED_FROM`.
        type_: &'static str,
        /// The issue the edge leaves: the blocker, the parent, or the
        /// dependency's own issue for the forward types.
        from: String,
        /// The issue the edge enters: the blocked issue, the child, or the
        /// issue depended on for the forward types.
        to: String,
        /// The bd dependency type the edge keeps in its metadata, for the
        /// types that are downgraded to `RELATED` and the unknown ones;
        /// `None` for the plain relations.
        bd_type: Option<String>,
        /// True for a bd dependency type the table does not know
        /// (`notes.unknown_dep_type`).
        unknown: bool,
    },
}

/// Map one bd dependency — `{issue_id depends on depends_on_id, type}` — onto
/// an rbd edge (contract section 5).
///
/// `blocks` and `parent-child` point from `depends_on_id` to `issue_id`;
/// `waits-for`, `related`/`relates-to` and `discovered-from` point from
/// `issue_id` to `depends_on_id`. The bd types with no rbd edge of their own
/// become `RELATED` with the bd type kept in `bd_type`, and so does an unknown
/// type, which also sets `unknown`.
pub fn map_dependency(dep_type: &str, issue_id: &str, depends_on_id: &str) -> DepMapping {
    let forward = |type_: &'static str, bd_type: Option<&str>, unknown: bool| DepMapping::Edge {
        type_,
        from: issue_id.to_string(),
        to: depends_on_id.to_string(),
        bd_type: bd_type.map(str::to_string),
        unknown,
    };
    match dep_type {
        "blocks" => DepMapping::Edge {
            type_: "BLOCKS",
            from: depends_on_id.to_string(),
            to: issue_id.to_string(),
            bd_type: None,
            unknown: false,
        },
        "parent-child" => DepMapping::Edge {
            type_: "PARENT_OF",
            from: depends_on_id.to_string(),
            to: issue_id.to_string(),
            bd_type: None,
            unknown: false,
        },
        "waits-for" => forward("WAITS_FOR", None, false),
        "related" | "relates-to" => forward("RELATED", None, false),
        "discovered-from" => forward("DISCOVERED_FROM", None, false),
        "conditional-blocks" | "tracks" | "duplicates" | "supersedes" | "replies-to" | "until"
        | "caused-by" | "validates" | "delegated-from" => forward("RELATED", Some(dep_type), false),
        "authored-by" | "assigned-to" | "approved-by" | "attests" => DepMapping::Identity,
        other => forward("RELATED", Some(other), true),
    }
}

/// The `metadata` JSON string one planned edge carries: bd's dependency
/// metadata with `bd_type` merged into it when the edge keeps a bd dependency
/// type.
///
/// bd writes `metadata` as a JSON string (`"{}"` in a real export). With no
/// `bd_type` the metadata is passed through unchanged, except that empty
/// metadata (`{}` or blank) is nothing to write and comes back as `None`; with
/// a `bd_type` the JSON object is extended with it, and a metadata value that
/// is not a JSON object is replaced by the object holding `bd_type` alone.
pub fn merge_metadata(bd_metadata: Option<&Value>, bd_type: Option<&str>) -> Option<String> {
    let raw = match bd_metadata {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => Some(other.to_string()),
    };
    let Some(bd_type) = bd_type else {
        return raw.filter(|text| !metadata_is_empty(text));
    };
    let mut object = match raw
        .as_deref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
    {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    object.insert("bd_type".to_string(), Value::String(bd_type.to_string()));
    Some(Value::Object(object).to_string())
}

/// True when bd metadata holds nothing: blank text or an empty JSON object.
fn metadata_is_empty(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.is_empty()
        || matches!(
            serde_json::from_str::<Value>(trimmed),
            Ok(Value::Object(map)) if map.is_empty()
        )
}

/// The created edges counted by label, serialised under the edge labels for
/// the report's `created.edges`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct EdgeCounts {
    /// `BLOCKS` edges created.
    #[serde(rename = "BLOCKS")]
    pub blocks: usize,
    /// `WAITS_FOR` edges created.
    #[serde(rename = "WAITS_FOR")]
    pub waits_for: usize,
    /// `PARENT_OF` edges created.
    #[serde(rename = "PARENT_OF")]
    pub parent_of: usize,
    /// `RELATED` edges created.
    #[serde(rename = "RELATED")]
    pub related: usize,
    /// `DISCOVERED_FROM` edges created.
    #[serde(rename = "DISCOVERED_FROM")]
    pub discovered_from: usize,
}

impl EdgeCounts {
    /// Count one created edge by its label. Every label [`plan_edges`]
    /// creates is one of the five; anything else trips a `debug_assert!`.
    fn add(&mut self, type_: &str) {
        match type_ {
            "BLOCKS" => self.blocks += 1,
            "WAITS_FOR" => self.waits_for += 1,
            "PARENT_OF" => self.parent_of += 1,
            "RELATED" => self.related += 1,
            "DISCOVERED_FROM" => self.discovered_from += 1,
            other => debug_assert!(false, "not an edge label: {other}"),
        }
    }
}

/// One edge the conversion will create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedEdge {
    /// The rbd edge label.
    pub type_: &'static str,
    /// The issue the edge leaves.
    pub from: String,
    /// The issue the edge enters.
    pub to: String,
    /// The bd dependency's `created_at` (the owning issue's when the
    /// dependency has none), in rbd's stored timestamp form.
    pub created_at: String,
    /// The bd dependency's `created_by`, when it has one.
    pub created_by: Option<String>,
    /// The edge's `metadata` JSON string, from [`merge_metadata`].
    pub metadata: Option<String>,
}

/// An rbd gate the store already holds: the issue it gates and its `reason`
/// text, so a derived gate name from an earlier run is told from an id
/// collision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingGate {
    /// The issue the gate is on.
    pub issue: String,
    /// The gate's `reason` text, when it has one.
    pub reason: Option<String>,
}

/// What the store already holds, as the plan sees it. `StoreState::default()`
/// is an empty store.
#[derive(Debug, Clone, Default)]
pub struct StoreState {
    /// Existing `Issue` names.
    pub issue_ids: BTreeSet<String>,
    /// Existing `Issue` notes carrying a `bd-id:<bd id>` label, keyed by that
    /// whole label, to the note name, so a re-run finds a minted Issue even if
    /// the current record count would mint a different id.
    pub issue_bd_ids: BTreeMap<String, String>,
    /// Existing `Wisp` names.
    pub wisp_ids: BTreeSet<String>,
    /// Existing wisps by their `bd-id:<id>` label, to the wisp name, so a
    /// re-run finds a wisp whose derived hash length has since changed.
    pub wisp_bd_ids: BTreeMap<String, String>,
    /// Existing `Gate` names with the issue each gates and its reason.
    pub gate_ids: BTreeMap<String, ExistingGate>,
    /// Existing `Comment` names.
    pub comment_ids: BTreeSet<String>,
    /// Existing memories: key to text.
    pub memory_texts: BTreeMap<String, String>,
    /// Existing Issue-to-Issue edges as `(type, from, to)`.
    pub edges: BTreeSet<(String, String, String)>,
    /// Existing `PARENT_OF` parents by child id.
    pub parent_of: BTreeMap<String, Vec<String>>,
    /// Existing blocking precedence pairs, as `deps::precedence_edges` returns
    /// them.
    pub precedence: Vec<(String, String)>,
}

/// One bd dependency the conversion may turn into an edge, as the planner
/// hands the candidates to [`plan_edges`].
#[derive(Debug, Clone, PartialEq)]
pub struct DependencyCandidate {
    /// The dependent bd issue.
    pub issue_id: String,
    /// The bd issue it depends on.
    pub depends_on_id: String,
    /// The bd dependency type (`blocks`, `parent-child`, ...).
    pub dep_type: String,
    /// The bd dependency's `created_at`, or the owning issue's when the
    /// dependency has none, in rbd's stored timestamp form.
    pub created_at: String,
    /// The bd dependency's `created_by`, when it has one.
    pub created_by: Option<String>,
    /// The bd dependency's `metadata`, unchanged.
    pub metadata: Option<Value>,
}

/// What [`plan_edges`] decides: the edges to create and every count the
/// report needs to explain what happened to the rest.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EdgeOutcome {
    /// The edges to create, sorted by `(type, from, to)`.
    pub edges: Vec<PlannedEdge>,
    /// The created edges counted by label.
    pub created: EdgeCounts,
    /// Edges the store already holds (`existing_skipped.edges`).
    pub existing_skipped: usize,
    /// Edges with an endpoint that is not a converted issue
    /// (`dropped.edges.dangling`).
    pub dangling: usize,
    /// Edges touching a wisp (`dropped.edges.wisp`).
    pub wisp: usize,
    /// Identity edges (`dropped.edges.identity`).
    pub identity: usize,
    /// Self edges (`dropped.edges.self`).
    pub self_edge: usize,
    /// Edges that collapse onto one already kept (`dropped.edges.duplicate`).
    pub duplicate: usize,
    /// Second parents downgraded to `RELATED` (`notes.extra_parent`), one
    /// count per downgraded edge. The downgrade is counted whether or not the
    /// downgraded `RELATED` edge then turns out to be one the store already
    /// holds; that store hit is counted in `existing_skipped` as well.
    pub extra_parent: usize,
    /// The precedence edges downgraded to `RELATED` by the cycle rule, each
    /// named as `"<RBD TYPE> <from> -> <to>"` in the order they were walked;
    /// the report sorts them (`notes.cycle_downgraded`). A downgraded edge the
    /// store already holds is still named here and is counted in
    /// `existing_skipped` as well.
    pub cycle_downgraded: Vec<String>,
    /// Unknown bd dependency types by name (`notes.unknown_dep_type`).
    pub unknown_dep_type: BTreeMap<String, usize>,
}

/// One edge that survived the mapping and filtering, while the second-parent
/// and cycle rules are still to run. `bd_type` is the bd dependency type the
/// edge keeps in its metadata, so a downgrade sets it to the type it came
/// from.
#[derive(Debug, Clone)]
struct WorkingEdge {
    type_: &'static str,
    from: String,
    to: String,
    created_at: String,
    created_by: Option<String>,
    bd_type: Option<String>,
    metadata: Option<Value>,
}

/// The `(type, from, to)` key an edge is deduplicated and looked up in the
/// store by.
fn edge_key(edge: &WorkingEdge) -> (String, String, String) {
    (edge.type_.to_string(), edge.from.clone(), edge.to.clone())
}

/// The precedence name [`precedence_edge`] expects and the bd dependency type
/// a downgraded edge keeps, for the three precedence edge labels.
fn precedence_type(type_: &str) -> Option<(&'static str, &'static str)> {
    match type_ {
        "BLOCKS" => Some(("blocks", "blocks")),
        "WAITS_FOR" => Some(("waits_for", "waits-for")),
        "PARENT_OF" => Some(("parent_of", "parent-child")),
        _ => None,
    }
}

/// The order the candidates are walked in: by `created_at`, then the mapped
/// edge label, then the endpoints.
fn walk_order(a: &WorkingEdge, b: &WorkingEdge) -> std::cmp::Ordering {
    (
        a.created_at.as_str(),
        a.type_,
        a.from.as_str(),
        a.to.as_str(),
    )
        .cmp(&(
            b.created_at.as_str(),
            b.type_,
            b.from.as_str(),
            b.to.as_str(),
        ))
}

/// The order the planned edges come back in: by edge label, then the
/// endpoints, then `created_at` so a collision keeps the earliest edge.
fn report_order(a: &WorkingEdge, b: &WorkingEdge) -> std::cmp::Ordering {
    (
        a.type_,
        a.from.as_str(),
        a.to.as_str(),
        a.created_at.as_str(),
    )
        .cmp(&(
            b.type_,
            b.from.as_str(),
            b.to.as_str(),
            b.created_at.as_str(),
        ))
}

/// Apply the six edge rules of contract section 5 to one conversion's
/// dependency candidates, and return the edges to create with the counts the
/// report needs.
///
/// The rules run in this order: identity types are counted and dropped; an
/// edge touching a wisp is counted under `wisp`; a `blocks`/`waits-for` edge
/// onto a converted gate is the gate attachment and is skipped silently; an
/// edge with an endpoint outside `converted_issues` is `dangling`; a self edge
/// is dropped; the type is mapped, an unknown one bumping `unknown_dep_type`.
/// The surviving candidates are ordered by `(created_at, type, from, to)` and
/// collapsed to one edge per `(type, from, to)`, then every edge the store
/// already holds is skipped. `PARENT_OF` candidates then keep one parent per
/// child — the parent a dotted child's id names when it is among them, else
/// the earliest `created_at` (ties: the smaller parent id); a child the store
/// already has a parent for keeps that parent — and each loser becomes
/// `RELATED` with `bd_type: parent-child` and counts under `extra_parent`.
/// The precedence edges then go in that walk order against `state.precedence`
/// plus the accepted ones: an edge that would close a cycle becomes `RELATED`
/// with its bd type, is named in `cycle_downgraded`, and is not added to the
/// precedence set. The downgraded edges are deduplicated and checked against
/// the store again, and the result comes back sorted by `(type, from, to)`
/// with `created` counting it by label.
///
/// `converted_issues` already holds the store's existing issue ids;
/// `wisp_endpoints` is the bd wisp ids plus the store's wisp ids.
pub fn plan_edges(
    candidates: &[DependencyCandidate],
    state: &StoreState,
    converted_issues: &BTreeSet<String>,
    converted_gates: &BTreeSet<String>,
    wisp_endpoints: &BTreeSet<String>,
) -> EdgeOutcome {
    let mut outcome = EdgeOutcome::default();
    let mut mapped: Vec<WorkingEdge> = Vec::new();

    for candidate in candidates {
        let DepMapping::Edge {
            type_,
            from,
            to,
            bd_type,
            unknown,
        } = map_dependency(
            &candidate.dep_type,
            &candidate.issue_id,
            &candidate.depends_on_id,
        )
        else {
            outcome.identity += 1;
            continue;
        };
        if wisp_endpoints.contains(&candidate.issue_id)
            || wisp_endpoints.contains(&candidate.depends_on_id)
        {
            outcome.wisp += 1;
            continue;
        }
        if matches!(candidate.dep_type.as_str(), "blocks" | "waits-for")
            && converted_gates.contains(&candidate.depends_on_id)
        {
            continue;
        }
        if !converted_issues.contains(&candidate.issue_id)
            || !converted_issues.contains(&candidate.depends_on_id)
        {
            outcome.dangling += 1;
            continue;
        }
        if candidate.issue_id == candidate.depends_on_id {
            outcome.self_edge += 1;
            continue;
        }
        if unknown {
            *outcome
                .unknown_dep_type
                .entry(candidate.dep_type.clone())
                .or_insert(0) += 1;
        }
        mapped.push(WorkingEdge {
            type_,
            from,
            to,
            created_at: candidate.created_at.clone(),
            created_by: candidate.created_by.clone(),
            bd_type,
            metadata: candidate.metadata.clone(),
        });
    }

    mapped.sort_by(walk_order);

    // One edge per `(type, from, to)`: the first in walk order is kept.
    let mut collapsed: Vec<WorkingEdge> = Vec::with_capacity(mapped.len());
    let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    for edge in mapped {
        if seen.insert(edge_key(&edge)) {
            collapsed.push(edge);
        } else {
            outcome.duplicate += 1;
        }
    }

    // An edge the store already holds is skipped and never changed.
    let mut kept: Vec<WorkingEdge> = Vec::with_capacity(collapsed.len());
    for edge in collapsed {
        if state.edges.contains(&edge_key(&edge)) {
            outcome.existing_skipped += 1;
        } else {
            kept.push(edge);
        }
    }

    let mut resolved = resolve_parents(kept, state, &mut outcome);
    resolved.sort_by(walk_order);
    let accepted = resolve_cycles(resolved, state, &mut outcome);
    finish_edges(accepted, state, &mut outcome);
    outcome
}

/// Rule 3 of the contract: an issue keeps one `PARENT_OF` parent. The other
/// parent edges become `RELATED` with `bd_type: parent-child` and count under
/// `extra_parent`.
fn resolve_parents(
    edges: Vec<WorkingEdge>,
    state: &StoreState,
    outcome: &mut EdgeOutcome,
) -> Vec<WorkingEdge> {
    let mut parents_by_child: BTreeMap<String, Vec<WorkingEdge>> = BTreeMap::new();
    let mut resolved: Vec<WorkingEdge> = Vec::new();
    for edge in edges {
        if edge.type_ == "PARENT_OF" {
            parents_by_child
                .entry(edge.to.clone())
                .or_default()
                .push(edge);
        } else {
            resolved.push(edge);
        }
    }
    for (child, parents) in parents_by_child {
        // A child that already has a parent in the store keeps it; a new edge
        // never replaces an existing one.
        let store_parents: Vec<String> = state.parent_of.get(&child).cloned().unwrap_or_default();
        // The edges arrive in walk order, so the first is the earliest
        // `created_at`, with the smaller parent id on a tie. The parent the
        // child's dotted id names wins while it is one of them.
        let keep = if !store_parents.is_empty() {
            None
        } else {
            child
                .rsplit_once('.')
                .map(|(parent, _)| parent)
                .filter(|named| parents.iter().any(|edge| edge.from == *named))
                .map(str::to_string)
                .or_else(|| parents.first().map(|edge| edge.from.clone()))
        };
        for mut edge in parents {
            if keep.as_deref() != Some(edge.from.as_str()) {
                outcome.extra_parent += 1;
                edge.type_ = "RELATED";
                edge.bd_type = Some("parent-child".to_string());
            }
            resolved.push(edge);
        }
    }
    resolved
}

/// Rule 4 of the contract: the precedence edges are added in walk order, and
/// one that would close a cycle becomes `RELATED` with its bd type and is not
/// added to the precedence set. A pair the blocking relation already holds but
/// that closes no cycle keeps its edge: the contract downgrades only edges
/// that would close a cycle.
fn resolve_cycles(
    edges: Vec<WorkingEdge>,
    state: &StoreState,
    outcome: &mut EdgeOutcome,
) -> Vec<WorkingEdge> {
    let mut precedence = state.precedence.clone();
    let mut accepted: Vec<WorkingEdge> = Vec::with_capacity(edges.len());
    for mut edge in edges {
        let Some((dep_name, bd_type)) = precedence_type(edge.type_) else {
            accepted.push(edge);
            continue;
        };
        let Some(pair) = precedence_edge(dep_name, &edge.from, &edge.to) else {
            accepted.push(edge);
            continue;
        };
        if find_cycle(&precedence, &pair).is_some() {
            outcome
                .cycle_downgraded
                .push(format!("{} {} -> {}", edge.type_, edge.from, edge.to));
            edge.type_ = "RELATED";
            edge.bd_type = Some(bd_type.to_string());
        } else {
            precedence.push(pair);
        }
        accepted.push(edge);
    }
    accepted
}

/// The last pass: the result is sorted by `(type, from, to)`, the downgraded
/// `RELATED` edges are deduplicated and checked against the store like the
/// rest, and every edge left is counted in `created`.
fn finish_edges(mut edges: Vec<WorkingEdge>, state: &StoreState, outcome: &mut EdgeOutcome) {
    edges.sort_by(report_order);
    let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut planned: Vec<PlannedEdge> = Vec::with_capacity(edges.len());
    for edge in edges {
        let key = edge_key(&edge);
        if !seen.insert(key.clone()) {
            outcome.duplicate += 1;
            continue;
        }
        if state.edges.contains(&key) {
            outcome.existing_skipped += 1;
            continue;
        }
        outcome.created.add(edge.type_);
        planned.push(PlannedEdge {
            type_: edge.type_,
            from: edge.from,
            to: edge.to,
            created_at: edge.created_at,
            created_by: edge.created_by,
            metadata: merge_metadata(edge.metadata.as_ref(), edge.bd_type.as_deref()),
        });
    }
    outcome.edges = planned;
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::convert::test_support::*;

    // --- dependency table and the edge rules ------------------------------

    /// Plan edges against an empty store, with no gates and no wisps.
    fn edge_outcome(candidates: &[DependencyCandidate], converted: &[&str]) -> EdgeOutcome {
        plan_edges(
            candidates,
            &StoreState::default(),
            &id_set(converted),
            &id_set(&[]),
            &id_set(&[]),
        )
    }

    #[test]
    fn dependency_table_maps_every_row() {
        let edge = |dep_type: &str, issue: &str, dep_on: &str| match map_dependency(
            dep_type, issue, dep_on,
        ) {
            DepMapping::Edge {
                type_,
                from,
                to,
                bd_type,
                unknown,
            } => (type_, from, to, bd_type, unknown),
            DepMapping::Identity => panic!("{dep_type} must map to an edge"),
        };
        assert_eq!(
            edge("blocks", "bd-b", "bd-a"),
            ("BLOCKS", "bd-a".into(), "bd-b".into(), None, false)
        );
        assert_eq!(
            edge("parent-child", "bd-c", "bd-p"),
            ("PARENT_OF", "bd-p".into(), "bd-c".into(), None, false)
        );
        assert_eq!(
            edge("waits-for", "bd-w", "bd-x"),
            ("WAITS_FOR", "bd-w".into(), "bd-x".into(), None, false)
        );
        assert_eq!(
            edge("related", "bd-a", "bd-b"),
            ("RELATED", "bd-a".into(), "bd-b".into(), None, false)
        );
        assert_eq!(
            edge("relates-to", "bd-a", "bd-b"),
            ("RELATED", "bd-a".into(), "bd-b".into(), None, false)
        );
        assert_eq!(
            edge("discovered-from", "bd-a", "bd-b"),
            ("DISCOVERED_FROM", "bd-a".into(), "bd-b".into(), None, false)
        );
        for dep_type in [
            "conditional-blocks",
            "tracks",
            "duplicates",
            "supersedes",
            "replies-to",
            "until",
            "caused-by",
            "validates",
            "delegated-from",
        ] {
            assert_eq!(
                edge(dep_type, "bd-a", "bd-b"),
                (
                    "RELATED",
                    "bd-a".into(),
                    "bd-b".into(),
                    Some(dep_type.to_string()),
                    false
                ),
                "{dep_type}"
            );
        }
        for dep_type in ["authored-by", "assigned-to", "approved-by", "attests"] {
            assert!(
                matches!(
                    map_dependency(dep_type, "bd-a", "bd-b"),
                    DepMapping::Identity
                ),
                "{dep_type}"
            );
        }
        assert_eq!(
            edge("teleports", "bd-a", "bd-b"),
            (
                "RELATED",
                "bd-a".into(),
                "bd-b".into(),
                Some("teleports".to_string()),
                true
            )
        );
    }

    #[test]
    fn bd_type_merges_into_bd_metadata() {
        let empty = Value::String("{}".into());
        assert_eq!(
            merge_metadata(Some(&empty), Some("conditional-blocks")).as_deref(),
            Some(r#"{"bd_type":"conditional-blocks"}"#)
        );
        let some = Value::String(r#"{"a":1}"#.into());
        assert_eq!(
            merge_metadata(Some(&some), Some("tracks")).as_deref(),
            Some(r#"{"a":1,"bd_type":"tracks"}"#)
        );
        assert_eq!(
            merge_metadata(None, Some("tracks")).as_deref(),
            Some(r#"{"bd_type":"tracks"}"#)
        );
        assert_eq!(merge_metadata(Some(&empty), None), None);
        assert_eq!(merge_metadata(None, None), None);
        let raw = Value::String("not json".into());
        assert_eq!(
            merge_metadata(Some(&raw), None).as_deref(),
            Some("not json")
        );
        // A metadata value that is not a JSON object is replaced by the
        // object holding `bd_type` alone.
        assert_eq!(
            merge_metadata(Some(&raw), Some("tracks")).as_deref(),
            Some(r#"{"bd_type":"tracks"}"#)
        );
    }

    #[test]
    fn identity_edges_are_counted_and_dropped() {
        // The other endpoint is not a converted issue: the identity rule runs
        // first, so the edge is an identity edge, not a dangling one.
        let out = edge_outcome(
            &[candidate("bd-a", "bd-gone", "authored-by", T1)],
            &["bd-a"],
        );
        assert_eq!(
            out,
            EdgeOutcome {
                identity: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_gate_attachment_is_not_an_edge() {
        // The gate is not a converted issue either, so the silent skip proves
        // the gate rule runs before the dangling rule.
        let out = plan_edges(
            &[
                candidate("bd-a", "bd-gate", "blocks", T1),
                candidate("bd-a", "bd-gate", "waits-for", T2),
            ],
            &StoreState::default(),
            &id_set(&["bd-a"]),
            &id_set(&["bd-gate"]),
            &id_set(&[]),
        );
        assert_eq!(out, EdgeOutcome::default());
    }

    #[test]
    fn an_edge_touching_a_wisp_is_counted_wisp() {
        let out = plan_edges(
            &[candidate("bd-a", "bd-wisp-1", "related", T1)],
            &StoreState::default(),
            &id_set(&["bd-a"]),
            &id_set(&[]),
            &id_set(&["bd-wisp-1"]),
        );
        assert_eq!(
            out,
            EdgeOutcome {
                wisp: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn an_edge_to_a_non_converted_issue_is_dangling() {
        let out = edge_outcome(&[candidate("bd-a", "bd-gone", "related", T1)], &["bd-a"]);
        assert_eq!(
            out,
            EdgeOutcome {
                dangling: 1,
                ..Default::default()
            }
        );

        // An endpoint that exists only in the store is part of the converted
        // set, so the edge converts.
        let mut state = StoreState::default();
        state.issue_ids.insert("bd-b".to_string());
        let mut converted = id_set(&["bd-a"]);
        converted.extend(state.issue_ids.iter().cloned());
        let out = plan_edges(
            &[candidate("bd-a", "bd-b", "related", T1)],
            &state,
            &converted,
            &id_set(&[]),
            &id_set(&[]),
        );
        assert_eq!(out.dangling, 0);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(
            (out.edges[0].from.as_str(), out.edges[0].to.as_str()),
            ("bd-a", "bd-b")
        );
    }

    #[test]
    fn a_self_edge_is_dropped() {
        let out = edge_outcome(&[candidate("bd-a", "bd-a", "related", T1)], &["bd-a"]);
        assert_eq!(
            out,
            EdgeOutcome {
                self_edge: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn duplicate_edges_collapse() {
        let out = edge_outcome(
            &[
                candidate("bd-a", "bd-b", "related", T1),
                candidate("bd-a", "bd-b", "related", T2),
            ],
            &["bd-a", "bd-b"],
        );
        assert_eq!(out.duplicate, 1);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.created.related, 1);
        assert_eq!(out.edges[0].created_at, T1);
    }

    #[test]
    fn an_existing_edge_is_skipped() {
        let mut state = StoreState::default();
        state.edges.insert((
            "RELATED".to_string(),
            "bd-a".to_string(),
            "bd-b".to_string(),
        ));
        let out = plan_edges(
            &[candidate("bd-a", "bd-b", "related", T1)],
            &state,
            &id_set(&["bd-a", "bd-b"]),
            &id_set(&[]),
            &id_set(&[]),
        );
        assert_eq!(
            out,
            EdgeOutcome {
                existing_skipped: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn the_second_parent_becomes_related() {
        let out = edge_outcome(
            &[
                candidate("bd-c", "bd-p1", "parent-child", T1),
                candidate("bd-c", "bd-p2", "parent-child", T2),
            ],
            &["bd-c", "bd-p1", "bd-p2"],
        );
        assert_eq!(out.extra_parent, 1);
        assert_eq!(out.created.parent_of, 1);
        assert_eq!(out.created.related, 1);
        let parent = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "PARENT_OF")
            .expect("one PARENT_OF edge");
        assert_eq!(
            (parent.from.as_str(), parent.to.as_str()),
            ("bd-p1", "bd-c")
        );
        let related = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "RELATED")
            .expect("one RELATED edge");
        assert_eq!(
            (related.from.as_str(), related.to.as_str()),
            ("bd-p2", "bd-c")
        );
        assert_eq!(
            related.metadata.as_deref(),
            Some(r#"{"bd_type":"parent-child"}"#)
        );
        // The result is sorted by (type, from, to).
        assert_eq!(out.edges[0].type_, "PARENT_OF");
        assert_eq!(out.edges[1].type_, "RELATED");
    }

    #[test]
    fn equal_timestamps_keep_the_smaller_parent_id() {
        // Given in descending parent-id order, so the tie-break is the parent
        // id and not the order the candidates arrive in.
        let out = edge_outcome(
            &[
                candidate("bd-c", "bd-p2", "parent-child", T1),
                candidate("bd-c", "bd-p1", "parent-child", T1),
            ],
            &["bd-c", "bd-p1", "bd-p2"],
        );
        let parent = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "PARENT_OF")
            .expect("one PARENT_OF edge");
        assert_eq!(
            (parent.from.as_str(), parent.to.as_str()),
            ("bd-p1", "bd-c")
        );
        assert_eq!(out.extra_parent, 1);
    }

    #[test]
    fn a_dotted_child_keeps_the_parent_its_id_names() {
        // bd-a's edge is the earlier one, but the child's id names bd-x.
        let out = edge_outcome(
            &[
                candidate("bd-x.1", "bd-a", "parent-child", T1),
                candidate("bd-x.1", "bd-x", "parent-child", T2),
            ],
            &["bd-x.1", "bd-a", "bd-x"],
        );
        assert_eq!(out.extra_parent, 1);
        let parent = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "PARENT_OF")
            .expect("one PARENT_OF edge");
        assert_eq!(
            (parent.from.as_str(), parent.to.as_str()),
            ("bd-x", "bd-x.1")
        );
        let related = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "RELATED")
            .expect("one RELATED edge");
        assert_eq!(
            (related.from.as_str(), related.to.as_str()),
            ("bd-a", "bd-x.1")
        );
        assert_eq!(
            related.metadata.as_deref(),
            Some(r#"{"bd_type":"parent-child"}"#)
        );
    }

    #[test]
    fn a_child_with_a_store_parent_downgrades_the_new_edge() {
        let mut state = StoreState::default();
        state
            .parent_of
            .insert("bd-c".to_string(), vec!["bd-old".to_string()]);
        let out = plan_edges(
            &[candidate("bd-c", "bd-p1", "parent-child", T1)],
            &state,
            &id_set(&["bd-c", "bd-p1", "bd-old"]),
            &id_set(&[]),
            &id_set(&[]),
        );
        assert_eq!(out.extra_parent, 1);
        assert_eq!(out.created.parent_of, 0);
        assert_eq!(out.created.related, 1);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].type_, "RELATED");
        assert_eq!(
            (out.edges[0].from.as_str(), out.edges[0].to.as_str()),
            ("bd-p1", "bd-c")
        );
        assert_eq!(
            out.edges[0].metadata.as_deref(),
            Some(r#"{"bd_type":"parent-child"}"#)
        );
    }

    #[test]
    fn a_downgraded_parent_edge_the_store_holds_is_skipped() {
        // The second parent's downgraded RELATED edge is already in the store:
        // the downgrade is still counted, and the store hit is counted too, so
        // the edge is not planned twice.
        let mut state = StoreState::default();
        state.edges.insert((
            "RELATED".to_string(),
            "bd-p2".to_string(),
            "bd-c".to_string(),
        ));
        let out = plan_edges(
            &[
                candidate("bd-c", "bd-p1", "parent-child", T1),
                candidate("bd-c", "bd-p2", "parent-child", T2),
            ],
            &state,
            &id_set(&["bd-c", "bd-p1", "bd-p2"]),
            &id_set(&[]),
            &id_set(&[]),
        );
        assert_eq!(out.extra_parent, 1);
        assert_eq!(out.existing_skipped, 1);
        assert_eq!(out.created.parent_of, 1);
        assert_eq!(out.created.related, 0);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].type_, "PARENT_OF");
        assert_eq!(
            (out.edges[0].from.as_str(), out.edges[0].to.as_str()),
            ("bd-p1", "bd-c")
        );
    }

    #[test]
    fn a_cycle_against_the_store_is_downgraded() {
        let mut state = StoreState::default();
        state
            .precedence
            .push(("bd-c".to_string(), "bd-a".to_string()));
        let out = plan_edges(
            // bd-c depends on bd-a with blocks: BLOCKS bd-a -> bd-c.
            &[candidate("bd-c", "bd-a", "blocks", T1)],
            &state,
            &id_set(&["bd-a", "bd-c"]),
            &id_set(&[]),
            &id_set(&[]),
        );
        assert_eq!(
            out.cycle_downgraded,
            vec!["BLOCKS bd-a -> bd-c".to_string()]
        );
        assert_eq!(out.created.blocks, 0);
        assert_eq!(out.created.related, 1);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].type_, "RELATED");
        assert_eq!(
            (out.edges[0].from.as_str(), out.edges[0].to.as_str()),
            ("bd-a", "bd-c")
        );
        assert_eq!(
            out.edges[0].metadata.as_deref(),
            Some(r#"{"bd_type":"blocks"}"#)
        );
    }

    #[test]
    fn a_cycle_in_the_plan_is_downgraded() {
        let out = edge_outcome(
            &[
                candidate("bd-b", "bd-a", "blocks", T1),
                candidate("bd-c", "bd-b", "blocks", T2),
                candidate("bd-a", "bd-c", "blocks", T3),
            ],
            &["bd-a", "bd-b", "bd-c"],
        );
        assert_eq!(
            out.cycle_downgraded,
            vec!["BLOCKS bd-c -> bd-a".to_string()]
        );
        assert_eq!(out.created.blocks, 2);
        assert_eq!(out.created.related, 1);
        assert_eq!(out.edges.len(), 3);
        let related = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "RELATED")
            .expect("one RELATED edge");
        assert_eq!(
            (related.from.as_str(), related.to.as_str()),
            ("bd-c", "bd-a")
        );
        assert_eq!(related.metadata.as_deref(), Some(r#"{"bd_type":"blocks"}"#));
    }

    #[test]
    fn a_waits_for_cycle_is_found_in_precedence_order() {
        // BLOCKS bd-a -> bd-b holds the precedence pair (bd-a, bd-b); the
        // WAITS_FOR bd-a -> bd-b edge means bd-b precedes bd-a, which closes
        // the cycle in the blocking relation.
        let out = edge_outcome(
            &[
                candidate("bd-b", "bd-a", "blocks", T1),
                candidate("bd-a", "bd-b", "waits-for", T2),
            ],
            &["bd-a", "bd-b"],
        );
        assert_eq!(out.created.blocks, 1);
        assert_eq!(out.created.waits_for, 0);
        assert_eq!(out.created.related, 1);
        let related = out
            .edges
            .iter()
            .find(|edge| edge.type_ == "RELATED")
            .expect("one RELATED edge");
        assert_eq!(
            (related.from.as_str(), related.to.as_str()),
            ("bd-a", "bd-b")
        );
        assert_eq!(
            related.metadata.as_deref(),
            Some(r#"{"bd_type":"waits-for"}"#)
        );
        assert_eq!(
            out.cycle_downgraded,
            vec!["WAITS_FOR bd-a -> bd-b".to_string()]
        );
    }

    #[test]
    fn a_repeated_precedence_pair_is_not_a_cycle() {
        // Both edges say bd-a precedes bd-b: the same precedence pair twice,
        // which closes no cycle, so both edges are created.
        let out = edge_outcome(
            &[
                candidate("bd-b", "bd-a", "blocks", T1),
                candidate("bd-b", "bd-a", "waits-for", T2),
            ],
            &["bd-a", "bd-b"],
        );
        assert_eq!(out.created.blocks, 1);
        assert_eq!(out.created.waits_for, 1);
        assert_eq!(out.created.related, 0);
        assert!(out.cycle_downgraded.is_empty());
        assert_eq!(out.edges.len(), 2);
    }

    #[test]
    fn an_unknown_dependency_type_is_counted() {
        let out = edge_outcome(
            &[candidate("bd-a", "bd-b", "teleports", T1)],
            &["bd-a", "bd-b"],
        );
        assert_eq!(out.unknown_dep_type.get("teleports"), Some(&1));
        assert_eq!(out.created.related, 1);
        assert_eq!(out.edges[0].type_, "RELATED");
        assert_eq!(
            (out.edges[0].from.as_str(), out.edges[0].to.as_str()),
            ("bd-a", "bd-b")
        );
        assert_eq!(
            out.edges[0].metadata.as_deref(),
            Some(r#"{"bd_type":"teleports"}"#)
        );
    }

    #[test]
    fn bd_metadata_merges_into_a_planned_edge() {
        let mut with_metadata = candidate("bd-a", "bd-b", "conditional-blocks", T1);
        with_metadata.metadata = Some(Value::String(r#"{"a":1}"#.to_string()));
        let plain = candidate("bd-b", "bd-c", "related", T1);
        let out = edge_outcome(&[with_metadata, plain], &["bd-a", "bd-b", "bd-c"]);
        let downgraded = out
            .edges
            .iter()
            .find(|edge| edge.from == "bd-a")
            .expect("the conditional-blocks edge");
        assert_eq!(downgraded.type_, "RELATED");
        assert_eq!(downgraded.created_by.as_deref(), Some("dev"));
        assert_eq!(
            downgraded.metadata.as_deref(),
            Some(r#"{"a":1,"bd_type":"conditional-blocks"}"#)
        );
        let related = out
            .edges
            .iter()
            .find(|edge| edge.from == "bd-b")
            .expect("the related edge");
        assert_eq!(related.type_, "RELATED");
        assert_eq!(related.metadata, None);
    }

    #[test]
    fn created_counts_by_type() {
        let out = edge_outcome(
            &[
                candidate("bd-b", "bd-a", "blocks", T1),
                candidate("bd-w", "bd-x", "waits-for", T1),
                candidate("bd-c", "bd-p", "parent-child", T1),
                candidate("bd-r1", "bd-r2", "related", T1),
                candidate("bd-d1", "bd-d2", "discovered-from", T1),
            ],
            &[
                "bd-a", "bd-b", "bd-w", "bd-x", "bd-c", "bd-p", "bd-r1", "bd-r2", "bd-d1", "bd-d2",
            ],
        );
        assert_eq!(out.edges.len(), 5);
        assert_eq!(out.created.blocks, 1);
        assert_eq!(out.created.waits_for, 1);
        assert_eq!(out.created.parent_of, 1);
        assert_eq!(out.created.related, 1);
        assert_eq!(out.created.discovered_from, 1);
    }
}
