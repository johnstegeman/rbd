use rbd_core::{
    dependency_cycle_message, find_cycle, find_cycles, find_two_parents, precedence_edge,
};

fn e(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}
fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn precedence_edge_maps_each_type() {
    assert_eq!(
        precedence_edge("blocks", "a", "b"),
        Some(("a".to_string(), "b".to_string()))
    );
    assert_eq!(
        precedence_edge("waits_for", "w", "x"),
        Some(("x".to_string(), "w".to_string()))
    );
    assert_eq!(
        precedence_edge("parent_of", "p", "c"),
        Some(("p".to_string(), "c".to_string()))
    );
    assert_eq!(precedence_edge("related", "a", "b"), None);
    assert_eq!(precedence_edge("discovered_from", "a", "b"), None);
    assert_eq!(precedence_edge("gate", "a", "b"), None);
}

#[test]
fn find_cycle_reports_shortest_and_breaks_ties_by_id() {
    let edges = e(&[("a", "b"), ("a", "c"), ("b", "d"), ("c", "d")]);
    assert_eq!(
        find_cycle(&edges, &("d".into(), "a".into())),
        Some(strs(&["d", "a", "b"]))
    );
    let edges = e(&[("a", "b"), ("b", "c"), ("c", "d"), ("a", "d")]);
    assert_eq!(
        find_cycle(&edges, &("d".into(), "a".into())),
        Some(strs(&["d", "a"]))
    );
    assert_eq!(
        find_cycle(&[], &("a".into(), "a".into())),
        Some(strs(&["a"]))
    );
    assert_eq!(
        find_cycle(&e(&[("a", "b")]), &("a".into(), "c".into())),
        None
    );
    assert_eq!(
        dependency_cycle_message(&strs(&["b", "a"])),
        "dependency cycle: b -> a -> b"
    );
}

#[test]
fn find_cycles_reports_one_shortest_cycle_per_component_sorted() {
    assert_eq!(
        find_cycles(&e(&[("a", "b"), ("b", "c"), ("c", "a"), ("a", "c")])),
        vec![strs(&["a", "c"])]
    );
    assert_eq!(
        find_cycles(&e(&[("a", "b"), ("b", "a"), ("x", "y"), ("y", "x")])),
        vec![strs(&["a", "b"]), strs(&["x", "y"])]
    );
    assert_eq!(find_cycles(&e(&[("a", "a")])), vec![strs(&["a"])]);
    assert_eq!(
        find_cycles(&e(&[("p", "c"), ("x", "p"), ("c", "x")])),
        vec![strs(&["c", "x", "p"])]
    );
    assert_eq!(
        find_cycles(&e(&[("a", "b"), ("b", "c")])),
        Vec::<Vec<String>>::new()
    );
}

#[test]
fn walks_are_iterative_on_a_long_chain() {
    let chain: Vec<(String, String)> = (0..10_000)
        .map(|i| (format!("n{i:05}"), format!("n{:05}", i + 1)))
        .collect();
    assert_eq!(find_cycles(&chain), Vec::<Vec<String>>::new());
    assert_eq!(
        find_cycle(&chain, &("n00000".into(), "n09999".into())),
        None
    );
}

#[test]
fn find_two_parents_lists_the_child_and_all_parents() {
    let parents = e(&[("p1", "c"), ("p2", "c"), ("p1", "d")]);
    assert_eq!(
        find_two_parents(&parents),
        vec![("c".to_string(), strs(&["p1", "p2"]))]
    );
}
