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
        if let Some(cycle) = shortest_cycle_through(&inside, lo) {
            reports.push(cycle);
        }
    }
    reports.sort();
    reports
}

/// Every child with more than one parent, from stored `(parent, child)` pairs:
/// `(child, sorted parents)` sorted by child id.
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
    let mut ids: Vec<&str> = cycle.iter().map(String::as_str).collect();
    if let Some(first) = cycle.first() {
        ids.push(first.as_str());
    }
    format!("dependency cycle: {}", ids.join(" -> "))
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
/// node in `nodes` (and every node an edge mentions). Kosaraju with an
/// explicit stack on both passes.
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
