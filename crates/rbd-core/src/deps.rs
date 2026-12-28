//! Dependency edges: the precedence graph, cycle detection and the single-parent check.
//!
//! A precedence graph turns the scheduling edge types into `(before, after)`
//! pairs: `blocks` and `parent_of` keep their stored direction, `waits_for` is
//! reversed because the awaited issue precedes the waiter. `related` and
//! `discovered_from` carry no precedence and stay out of the graph.
//!
//! Every walk here is iterative: a 10,000-issue chain must not overflow the
//! stack. The results match `tests/readiness/oracle/run_cycles.py`, including
//! the ascending-id BFS tie-break.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use relate::Connection;
use serde::Serialize;

use crate::error::{Error, Result};
use crate::ids::id_shape_reason;
use crate::issues::{opt_str, params, read_edges, resolve_id_in, run, text, Edges, IdMode};

/// Sorted adjacency lists: node to its directly following nodes.
type Adjacency<'a> = BTreeMap<&'a str, Vec<&'a str>>;

/// Map a scheduling edge type to its precedence direction `(before, after)`.
/// `blocks` and `parent_of` already point from the earlier to the later issue;
/// `waits_for` points from the waiter to the awaited one, so it is reversed.
/// Anything else (`related`, `discovered_from`, unknown types) is `None`.
pub fn precedence_edge(type_: &str, from: &str, to: &str) -> Option<(String, String)> {
    match type_ {
        "blocks" | "parent_of" => Some((from.to_string(), to.to_string())),
        "waits_for" => Some((to.to_string(), from.to_string())),
        _ => None,
    }
}

/// The shortest cycle the new precedence edge `(u, v)` would close, or `None`.
///
/// Adding `u -> v` closes a cycle only when `v` already reaches `u`, so the
/// search runs over the existing `edges` alone. The result starts at `u`, in
/// precedence order, with `u` not repeated at the end; a self edge yields
/// `Some([u])`.
pub fn find_cycle(edges: &[(String, String)], new_edge: &(String, String)) -> Option<Vec<String>> {
    let (u, v) = (new_edge.0.as_str(), new_edge.1.as_str());
    if u == v {
        return Some(vec![u.to_string()]);
    }
    let g = adjacency(edges);
    let path = reach_path(&g, v, u)?;
    let mut cycle = Vec::with_capacity(path.len());
    cycle.push(u.to_string());
    cycle.extend(path[..path.len() - 1].iter().map(|id| id.to_string()));
    Some(cycle)
}

/// One report per strongly connected component that holds a cycle: the
/// component's single node when it has a self edge, otherwise the shortest
/// cycle through the component's lowest id. Reports are sorted.
pub fn find_cycles(edges: &[(String, String)]) -> Vec<Vec<String>> {
    let g = adjacency(edges);
    let self_loops: HashSet<&str> = edges
        .iter()
        .filter(|(a, b)| a == b)
        .map(|(a, _)| a.as_str())
        .collect();
    let nodes: BTreeSet<&str> = edges
        .iter()
        .flat_map(|(a, b)| [a.as_str(), b.as_str()])
        .collect();
    let mut reports: Vec<Vec<String>> = Vec::new();
    for comp in strongly_connected(&g, &nodes) {
        let lo = comp[0];
        if self_loops.contains(lo) {
            reports.push(vec![lo.to_string()]);
            continue;
        }
        if comp.len() == 1 {
            continue;
        }
        // A cycle inside the component only uses edges whose ends are both in it.
        let inside_nodes: HashSet<&str> = comp.iter().copied().collect();
        let mut inside: Adjacency = BTreeMap::new();
        for &node in &comp {
            let following: Vec<&str> = g
                .get(node)
                .map(|next| {
                    next.iter()
                        .copied()
                        .filter(|m| inside_nodes.contains(m))
                        .collect()
                })
                .unwrap_or_default();
            if !following.is_empty() {
                inside.insert(node, following);
            }
        }
        // A component of more than one node, with no self loop, always has a
        // cycle through its lowest id.
        let cycle = shortest_cycle_through(&inside, lo)
            .expect("a component of more than one node has a cycle through its lowest id");
        reports.push(cycle);
    }
    reports.sort();
    reports
}

/// Every child with more than one parent, from stored `(parent, child)` pairs:
/// `(child, sorted parents)` sorted by child id. The parents are deduplicated:
/// a repeated `(parent, child)` pair counts once, as in the graph, which cannot
/// hold duplicate `PARENT_OF` edges.
pub fn find_two_parents(parent_of: &[(String, String)]) -> Vec<(String, Vec<String>)> {
    let mut parents: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (parent, child) in parent_of {
        parents
            .entry(child.as_str())
            .or_default()
            .insert(parent.as_str());
    }
    parents
        .into_iter()
        .filter(|(_, ps)| ps.len() > 1)
        .map(|(child, ps)| {
            (
                child.to_string(),
                ps.into_iter().map(str::to_string).collect(),
            )
        })
        .collect()
}

/// The human message for a refused edge: `dependency cycle: a -> b -> a`,
/// with the first id repeated at the end so the loop reads closed.
pub fn dependency_cycle_message(cycle: &[String]) -> String {
    debug_assert!(!cycle.is_empty(), "a cycle always names at least one id");
    let mut ids: Vec<&str> = cycle.iter().map(String::as_str).collect();
    if let Some(first) = cycle.first() {
        ids.push(first.as_str());
    }
    format!("dependency cycle: {}", ids.join(" -> "))
}

// --- the dep commands --------------------------------------------------------

/// Every edge type `dep add` and `dep rm` accept, as the pair
/// `(command-line name, relationship label)`: the one table both the type
/// check and the label lookup consult, so they cannot drift.
const DEP_EDGES: &[(&str, &str)] = &[
    ("blocks", "BLOCKS"),
    ("waits_for", "WAITS_FOR"),
    ("parent_of", "PARENT_OF"),
    ("related", "RELATED"),
    ("discovered_from", "DISCOVERED_FROM"),
];

/// Every edge type `dep add` and `dep rm` accept, as spelled on the command
/// line.
pub const DEP_TYPES: &[&str] = &[
    DEP_EDGES[0].0,
    DEP_EDGES[1].0,
    DEP_EDGES[2].0,
    DEP_EDGES[3].0,
    DEP_EDGES[4].0,
];

/// The relationship labels of the dependency edges, in `DEP_EDGES` order.
#[cfg(test)]
pub(crate) fn dep_labels() -> impl Iterator<Item = &'static str> {
    DEP_EDGES.iter().map(|(_, label)| *label)
}

/// The JSON data of `dep add` and `dep rm`: the resolved endpoints, the edge
/// type, and whether anything changed (`false` only when an existing edge was
/// re-added).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DepEdge {
    pub from: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub to: String,
    pub changed: bool,
}

/// Add an edge from `from` to `to`, inside the caller's write transaction.
///
/// The checks run in this order: the type is one of [`DEP_TYPES`] (exit 2);
/// both endpoints resolve (exit 3, or exit 6 for a Wisp); a self edge on
/// `related`/`discovered_from` is exit 6; an existing identical edge is a
/// no-op success with nothing written; for `parent_of` the dotted-id rule and
/// the single-parent rule are exit 6; a precedence cycle is exit 6. Closed
/// issues are allowed: this is not a field update. A real write moves
/// `updated_at` on `from` only.
pub fn dep_add(
    conn: &mut Connection,
    from: &str,
    type_: &str,
    to: &str,
    actor: &str,
    now: &str,
) -> Result<DepEdge> {
    check_dep_type(type_)?;
    let from = resolve_endpoint(conn, from, IdMode::Write, "dependency commands")?;
    let to = resolve_endpoint(conn, to, IdMode::Write, "dependency commands")?;
    if from == to && matches!(type_, "related" | "discovered_from") {
        return Err(Error::Validation(format!(
            "cannot link {to} to itself with {type_}"
        )));
    }
    let label = edge_label(type_);
    if edge_exists(conn, label, &from, &to)? {
        return Ok(DepEdge {
            from,
            type_: type_.to_string(),
            to,
            changed: false,
        });
    }
    if type_ == "parent_of" {
        // A dotted id names its parent: the prefix before the last `.`.
        // This runs before the existing-parent check because a dotted child's
        // parent is fixed by its id: a wrong parent is reported as a dotted-id
        // error even when the child already has its correct parent.
        if let Some((expected, _)) = to.rsplit_once('.') {
            if from != expected {
                return Err(Error::Validation(format!(
                    "issue {to} has a dotted id; its parent must be {expected}"
                )));
            }
        }
        if let Some(existing) = existing_parent(conn, &to)? {
            return Err(Error::Validation(format!(
                "{to} already has parent {existing}"
            )));
        }
    }
    if let Some(new_edge) = precedence_edge(type_, &from, &to) {
        if let Some(cycle) = find_cycle(&precedence_edges(conn)?, &new_edge) {
            return Err(Error::Validation(dependency_cycle_message(&cycle)));
        }
    }
    run(
        conn,
        &format!(
            "MATCH (a:Issue {{name: $from}}), (b:Issue {{name: $to}}) \
             CREATE (a)-[:{label} {{created_at: $now, created_by: $actor}}]->(b)"
        ),
        params(&[
            ("from", text(&from)),
            ("to", text(&to)),
            ("now", text(now)),
            ("actor", text(actor)),
        ]),
    )?;
    touch(conn, &from, now)?;
    Ok(DepEdge {
        from,
        type_: type_.to_string(),
        to,
        changed: true,
    })
}

/// Remove the stored edge from `from` to `to`, inside the caller's write
/// transaction. The existence check runs first: a missing edge is exit 3,
/// even on a dotted-id child. Removing the `parent_of` edge a dotted id depends
/// on (`from` is its dotted parent, the id up to its last `.`) is exit 6: the
/// id would no longer match its parent. Any other `parent_of` edge onto a
/// dotted-id issue can be removed, so a merge's wrong second parent can be
/// repaired. Closed issues are allowed, and a real removal moves `updated_at`
/// on `from` only.
pub fn dep_remove(
    conn: &mut Connection,
    from: &str,
    type_: &str,
    to: &str,
    now: &str,
) -> Result<DepEdge> {
    check_dep_type(type_)?;
    let from = resolve_endpoint(conn, from, IdMode::Write, "dependency commands")?;
    let to = resolve_endpoint(conn, to, IdMode::Write, "dependency commands")?;
    let label = edge_label(type_);
    if !edge_exists(conn, label, &from, &to)? {
        return Err(Error::NotFound(format!(
            "edge {from} {type_} {to} not found"
        )));
    }
    if type_ == "parent_of" {
        if let Some((expected, _)) = to.rsplit_once('.') {
            // Only the edge the id depends on is refused: a merge's wrong
            // second parent onto the same dotted child can be removed.
            if from == expected {
                return Err(Error::Validation(format!(
                    "issue {to} has a dotted id; its parent edge cannot be removed"
                )));
            }
        }
    }
    run(
        conn,
        &format!("MATCH (a:Issue {{name: $from}})-[r:{label}]->(b:Issue {{name: $to}}) DELETE r"),
        params(&[("from", text(&from)), ("to", text(&to))]),
    )?;
    touch(conn, &from, now)?;
    Ok(DepEdge {
        from,
        type_: type_.to_string(),
        to,
        changed: true,
    })
}

/// The `edges` object of one issue, the same shape `show` carries. A Wisp id
/// is exit 6, like the other dependency commands.
pub fn dep_list(conn: &mut Connection, id: &str) -> Result<Edges> {
    let id = resolve_endpoint(conn, id, IdMode::Read, "dependency commands")?;
    read_edges(conn, &id)
}

/// The scheduling edges of the durable graph in precedence order: `blocks` and
/// `parent_of` as stored, `waits_for` reversed so the awaited issue precedes
/// the waiter. Edges touching a Wisp are excluded by the label match.
pub fn precedence_edges(conn: &mut Connection) -> Result<Vec<(String, String)>> {
    let mut edges = query_pairs(
        conn,
        "MATCH (a:Issue)-[:BLOCKS]->(b:Issue) RETURN a.name, b.name",
    )?;
    for (waiter, awaited) in query_pairs(
        conn,
        "MATCH (a:Issue)-[:WAITS_FOR]->(b:Issue) RETURN a.name, b.name",
    )? {
        edges.push((awaited, waiter));
    }
    edges.extend(query_pairs(
        conn,
        "MATCH (a:Issue)-[:PARENT_OF]->(b:Issue) RETURN a.name, b.name",
    )?);
    Ok(edges)
}

/// Every stored `PARENT_OF` edge as `(parent, child)`, for [`find_two_parents`].
pub fn parent_edges(conn: &mut Connection) -> Result<Vec<(String, String)>> {
    query_pairs(
        conn,
        "MATCH (p:Issue)-[:PARENT_OF]->(c:Issue) RETURN p.name, c.name",
    )
}

/// Resolve one endpoint of a command against label `Issue` and label `Wisp`.
/// A Wisp is exit 6 with the resolved Wisp id; a node that is neither (a
/// Gate, an unknown id) is exit 3. The matching rules are those of
/// [`crate::issues::resolve_issue_id`], applied over both labels. `what` names
/// the commands in the Wisp refusal (`dependency commands`, `claim and
/// release`).
pub(crate) fn resolve_endpoint(
    conn: &mut Connection,
    input: &str,
    mode: IdMode,
    what: &str,
) -> Result<String> {
    let needle = input.to_ascii_lowercase();
    if let Some(why) = id_shape_reason(&needle) {
        return Err(Error::Validation(format!("invalid id {input:?}: {why}")));
    }
    let mut ids: Vec<String> = Vec::new();
    let mut issues: BTreeSet<String> = BTreeSet::new();
    let mut wisps: BTreeSet<String> = BTreeSet::new();
    for (cypher, is_wisp) in [
        ("MATCH (i:Issue) RETURN i.name", false),
        ("MATCH (w:Wisp) RETURN w.name", true),
    ] {
        let rows = run(conn, cypher, BTreeMap::new())?;
        for row in &rows.rows {
            if let Some(id) = row.first().and_then(opt_str) {
                if is_wisp {
                    wisps.insert(id.clone());
                } else {
                    issues.insert(id.clone());
                }
                ids.push(id);
            }
        }
    }
    ids.sort();
    ids.dedup();
    let id = resolve_id_in(&ids, input, &needle, mode)?;
    // A node labelled both `:Issue` and `:Wisp` is treated as the Issue, so an
    // Issue id wins over a Wisp id.
    if !issues.contains(&id) && wisps.contains(&id) {
        return Err(wisp_endpoint_error(&id, what));
    }
    Ok(id)
}

fn wisp_endpoint_error(id: &str, what: &str) -> Error {
    Error::Validation(format!("{id} is a wisp; {what} apply to issues only"))
}

fn check_dep_type(type_: &str) -> Result<()> {
    if DEP_EDGES.iter().any(|(name, _)| *name == type_) {
        Ok(())
    } else {
        Err(Error::Usage(format!(
            "unknown edge type {type_:?}; expected one of {}",
            DEP_TYPES.join(", ")
        )))
    }
}

fn edge_label(type_: &str) -> &'static str {
    DEP_EDGES
        .iter()
        .find(|(name, _)| *name == type_)
        .map(|(_, label)| *label)
        .unwrap_or_else(|| unreachable!("{type_} was checked against DEP_TYPES"))
}

fn edge_exists(conn: &mut Connection, label: &str, from: &str, to: &str) -> Result<bool> {
    let rows = run(
        conn,
        &format!(
            "MATCH (a:Issue {{name: $from}})-[:{label}]->(b:Issue {{name: $to}}) RETURN a.name"
        ),
        params(&[("from", text(from)), ("to", text(to))]),
    )?;
    Ok(!rows.rows.is_empty())
}

/// The lowest parent id `to` already has, or `None` when it has no parent.
fn existing_parent(conn: &mut Connection, to: &str) -> Result<Option<String>> {
    let rows = run(
        conn,
        "MATCH (p:Issue)-[:PARENT_OF]->(c:Issue {name: $to}) RETURN p.name",
        params(&[("to", text(to))]),
    )?;
    let mut parents: Vec<String> = rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(opt_str))
        .collect();
    parents.sort();
    Ok(parents.into_iter().next())
}

/// Set `updated_at` on the issue the note belongs to.
fn touch(conn: &mut Connection, id: &str, now: &str) -> Result<()> {
    run(
        conn,
        "MATCH (i:Issue {name: $id}) SET i.updated_at = $now",
        params(&[("id", text(id)), ("now", text(now))]),
    )?;
    Ok(())
}

fn query_pairs(conn: &mut Connection, cypher: &str) -> Result<Vec<(String, String)>> {
    let rows = run(conn, cypher, BTreeMap::new())?;
    Ok(rows
        .rows
        .iter()
        .filter_map(|row| {
            let a = row.first().and_then(opt_str)?;
            let b = row.get(1).and_then(opt_str)?;
            Some((a, b))
        })
        .collect())
}

/// Build the sorted adjacency lists of `edges`.
fn adjacency<'a>(edges: &'a [(String, String)]) -> Adjacency<'a> {
    let mut g: Adjacency<'a> = BTreeMap::new();
    for (a, b) in edges {
        g.entry(a.as_str()).or_default().push(b.as_str());
    }
    for next in g.values_mut() {
        next.sort_unstable();
        next.dedup();
    }
    g
}

/// Breadth-first search from `start` to `goal`, both inclusive. Neighbours are
/// visited in ascending id order and the first path found wins, which is the
/// tie-break the oracle uses.
fn reach_path<'a>(g: &Adjacency<'a>, start: &'a str, goal: &'a str) -> Option<Vec<&'a str>> {
    if start == goal {
        return Some(vec![start]);
    }
    let mut prev: HashMap<&'a str, Option<&'a str>> = HashMap::new();
    prev.insert(start, None);
    let mut queue = VecDeque::from([start]);
    while let Some(node) = queue.pop_front() {
        for &next in g.get(node).map(Vec::as_slice).unwrap_or(&[]) {
            if prev.contains_key(next) {
                continue;
            }
            prev.insert(next, Some(node));
            if next == goal {
                let mut path = vec![next];
                let mut cur = next;
                while let Some(&Some(parent)) = prev.get(cur) {
                    path.push(parent);
                    cur = parent;
                }
                path.reverse();
                return Some(path);
            }
            queue.push_back(next);
        }
    }
    None
}

/// The shortest cycle through `lo` inside one component: the path from `lo` to
/// the first node (in BFS order from `lo`) that has an edge back to `lo`.
fn shortest_cycle_through<'a>(g: &Adjacency<'a>, lo: &'a str) -> Option<Vec<String>> {
    let mut prev: HashMap<&'a str, Option<&'a str>> = HashMap::new();
    prev.insert(lo, None);
    let mut queue = VecDeque::from([lo]);
    let mut closing: Option<&'a str> = None;
    while let Some(node) = queue.pop_front() {
        for &next in g.get(node).map(Vec::as_slice).unwrap_or(&[]) {
            if next == lo {
                closing = Some(node);
                break;
            }
            if !prev.contains_key(next) {
                prev.insert(next, Some(node));
                queue.push_back(next);
            }
        }
        if closing.is_some() {
            break;
        }
    }
    let mut cur = closing?;
    let mut path = vec![cur.to_string()];
    while let Some(&Some(parent)) = prev.get(cur) {
        path.push(parent.to_string());
        cur = parent;
    }
    path.reverse();
    Some(path)
}

/// The strongly connected components of `g`, each sorted by id, over every
/// node in `nodes`. Kosaraju with an explicit stack on both passes.
fn strongly_connected<'a>(g: &Adjacency<'a>, nodes: &BTreeSet<&'a str>) -> Vec<Vec<&'a str>> {
    let mut reverse: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
    for (&from, next) in g {
        for &to in next {
            reverse.entry(to).or_default().push(from);
        }
    }

    let mut visited: HashSet<&'a str> = HashSet::new();
    let mut finish_order: Vec<&'a str> = Vec::with_capacity(nodes.len());
    for &start in nodes {
        if !visited.insert(start) {
            continue;
        }
        let mut stack: Vec<(&'a str, usize)> = vec![(start, 0)];
        while let Some(&mut (node, ref mut next_index)) = stack.last_mut() {
            let following = g.get(node).map(Vec::as_slice).unwrap_or(&[]);
            if *next_index < following.len() {
                let next = following[*next_index];
                *next_index += 1;
                if visited.insert(next) {
                    stack.push((next, 0));
                }
            } else {
                finish_order.push(node);
                stack.pop();
            }
        }
    }

    let mut assigned: HashSet<&'a str> = HashSet::new();
    let mut components: Vec<Vec<&'a str>> = Vec::new();
    for &start in finish_order.iter().rev() {
        if !assigned.insert(start) {
            continue;
        }
        let mut component = Vec::new();
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            component.push(node);
            for &next in reverse.get(node).map(Vec::as_slice).unwrap_or(&[]) {
                if assigned.insert(next) {
                    stack.push(next);
                }
            }
        }
        component.sort_unstable();
        components.push(component);
    }
    components
}

#[cfg(test)]
mod tests {
    use super::{DEP_EDGES, DEP_TYPES};

    /// `DEP_TYPES` is the public list of accepted types; it must name every row
    /// of the one table the type check consults, in table order.
    #[test]
    fn dep_types_names_every_dep_edge_in_order() {
        let names: Vec<&str> = DEP_EDGES.iter().map(|(name, _)| *name).collect();
        assert_eq!(DEP_TYPES, names.as_slice());
    }
}
