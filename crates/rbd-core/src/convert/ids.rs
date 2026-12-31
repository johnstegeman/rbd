//! Deterministic keep-or-mint id planning for `rbd convert-from-bd`: the one
//! bd id -> converted Issue id map every later conversion step reads
//! (`docs/superpowers/specs/2026-12-30-convert-from-bd-completeness-design.md`,
//! "The id map and the keep-or-mint rule"). Pure: no store access and no I/O.

use std::collections::{BTreeMap, BTreeSet};

use crate::ids::{
    domain_digest_suffix, hash_length, label_shape_reason, report_prefix, MAX_ID_LEN,
    PADDED_BASE36_LEN,
};

use super::mapping::normalise_ts;
use super::plan::Problem;
use super::reader::{BdIssue, CONVERSION_TAG};

/// Mint reason: rule 3 on an Issue-classified record that is not a molecule
/// root.
pub const REASON_ISSUE: &str = "issue";
/// Mint reason: rule 3 on a molecule root.
pub const REASON_MOLECULE_ROOT: &str = "molecule_root";
/// Mint reason: rule 2 on a direct child of a molecule root.
pub const REASON_MOLECULE_STEP: &str = "molecule_step";
/// Mint reason: rule 2 on a deeper descendant of a molecule root.
pub const REASON_MOLECULE_DESCENDANT: &str = "molecule_descendant";

/// The result of [`plan_ids`]: the id map, the ids minted in this run with
/// their reasons, and the preflight problems.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdOutcome {
    /// bd id -> converted Issue id, one entry per record that converts.
    pub map: BTreeMap<String, String>,
    /// bd id -> mint reason, only for ids minted in this run.
    pub minted: BTreeMap<String, &'static str>,
    /// The preflight problems the id rules raised (`bad_id`).
    pub problems: Vec<Problem>,
}

/// Build the bd id -> converted Issue id map for `records`, following the
/// keep-or-mint rules in order:
///
/// 1. A record whose bd id is in `existing_minted` (a `bd-id:` label an
///    earlier run wrote) maps to that note name and is not minted.
/// 2. A record whose bd id is kept by
///    [`label_shape_reason("Issue", bd_id, prefix)`](crate::ids::label_shape_reason)
///    — or is already in `taken` — maps to itself and is not minted.
/// 3. A non-kept record inside a converted molecule tree (following `parent`
///    reaches a bd id in `molecule_roots` that maps) gets a child id of its
///    mapped parent `P`: a unique numeric suffix after its bd parent is kept
///    (`<P>.<n>`), and every other sibling takes `<P>.<k>` with `k` the lowest
///    free positive integer, suffix-less siblings ordered by the topology of
///    their `needs` edges then `(created_at, id)`.
/// 4. Otherwise a bd id starting with `<prefix>-` is minted:
///    `<prefix>-<hash>`, the hash cut from the digest of
///    ([`CONVERSION_TAG`], bd id) at [`hash_length`] of `record_count`
///    characters, lengthened by one character to the left while the candidate
///    is taken.
/// 5. A bd id with any other prefix is a `bad_id` problem and maps to nothing.
///
/// All iteration runs in sorted key order, so the outcome is deterministic.
#[allow(clippy::too_many_arguments)]
pub fn plan_ids(
    records: &[&BdIssue],
    molecule_roots: &BTreeSet<String>,
    parent: &BTreeMap<String, String>,
    needs: &BTreeMap<String, BTreeSet<String>>,
    prefix: &str,
    record_count: usize,
    taken: &BTreeSet<String>,
    existing_minted: &BTreeMap<String, String>,
) -> IdOutcome {
    let mut outcome = IdOutcome::default();
    // The records by bd id, in sorted order; a duplicate id keeps its first
    // record (duplicates are a `duplicate_id` problem the planner reports).
    let mut by_id: BTreeMap<String, &BdIssue> = BTreeMap::new();
    for record in records {
        by_id.entry(record.id.clone()).or_insert(record);
    }

    // The collision set: the store's ids, the note names earlier runs
    // minted, and every bd id this run keeps.
    let mut claimed: BTreeSet<String> = taken.clone();
    claimed.extend(existing_minted.values().cloned());
    let kept = |id: &str| label_shape_reason("Issue", id, prefix).is_none() || taken.contains(id);
    for id in by_id.keys() {
        if !existing_minted.contains_key(id) && kept(id) {
            claimed.insert(id.clone());
        }
    }

    // Rules 1 and 2 (kept, already in the store, or an earlier run's minted
    // note found by its label).
    let mut pending: BTreeSet<String> = BTreeSet::new();
    for id in by_id.keys() {
        if let Some(name) = existing_minted.get(id) {
            outcome.map.insert(id.clone(), name.clone());
        } else if kept(id) {
            outcome.map.insert(id.clone(), id.clone());
        } else {
            pending.insert(id.clone());
        }
    }

    let start_length = hash_length(record_count as u64);
    let max_hash = crate::ids::max_hash_len(prefix, "").min(PADDED_BASE36_LEN);
    // How a record's ancestry names a molecule root: walking `parent` reaches
    // an ancestor in `molecule_roots`. A root is never its own descendant.
    let inside_molecule_tree = |id: &str| -> bool {
        // Every step walks to the parent, and the `parent` map `id_inputs`
        // builds cannot hold a cycle, so the walk ends at a root or at an id
        // with no parent well within `by_id.len()` steps. A cycle would run
        // the loop out and answer `false` (the id is then treated as an
        // ordinary issue) — that is the post-loop fallback.
        let mut cursor = id;
        for _ in 0..=by_id.len() {
            let Some(above) = parent.get(cursor) else {
                return false;
            };
            if molecule_roots.contains(above) {
                return true;
            }
            cursor = above;
        }
        false
    };
    let mut descendants: BTreeSet<String> = BTreeSet::new();
    let mut ordinary: Vec<String> = Vec::new();
    for id in &pending {
        if !molecule_roots.contains(id) && inside_molecule_tree(id) {
            descendants.insert(id.clone());
        } else {
            ordinary.push(id.clone());
        }
    }

    // Rule 3 and rule 4 for everything outside a molecule tree, roots first in
    // sorted order (their ids are what the descendants hang under).
    for id in ordinary {
        let reason = if molecule_roots.contains(&id) {
            REASON_MOLECULE_ROOT
        } else {
            REASON_ISSUE
        };
        mint_or_problem(
            &id,
            reason,
            prefix,
            start_length,
            max_hash,
            &mut claimed,
            &mut outcome,
        );
    }

    // Evidence of the mapped parent for every descendant, grouped by the bd
    // parent the edge rules keep.
    let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in &descendants {
        if let Some(above) = parent.get(id) {
            children.entry(above.clone()).or_default().push(id.clone());
        }
    }
    let mut remaining = descendants;
    // Each pass plans the children of one parent whose converted id is
    // already decided and removes them from `remaining`, so the loop runs at
    // most `remaining.len()` times. A descendant whose parent chain never
    // reaches a decided parent (an ancestor that is a problem, or a `parent`
    // cycle) stays in `remaining`; the loop breaks and the ordinary mint
    // below handles it.
    while !remaining.is_empty() {
        // The lowest bd parent (sorted) whose converted id is already decided
        // and whose children are still unprocessed: top-down, deterministically.
        let next = children.iter().find_map(|(bd_parent, kids)| {
            let converted_parent = outcome.map.get(bd_parent)?.clone();
            let siblings: Vec<String> = kids
                .iter()
                .filter(|kid| remaining.contains(*kid))
                .cloned()
                .collect();
            if siblings.is_empty() {
                None
            } else {
                Some((bd_parent.clone(), converted_parent, siblings))
            }
        });
        let Some((bd_parent, converted_parent, siblings)) = next else {
            break;
        };
        plan_siblings(
            &bd_parent,
            &converted_parent,
            &siblings,
            &by_id,
            needs,
            molecule_roots,
            &mut claimed,
            &mut outcome,
        );
        for sibling in &siblings {
            remaining.remove(sibling);
        }
    }

    // A descendant whose parent chain never mapped is an ordinary issue.
    for id in remaining {
        mint_or_problem(
            &id,
            REASON_ISSUE,
            prefix,
            start_length,
            max_hash,
            &mut claimed,
            &mut outcome,
        );
    }

    outcome
}

/// Rule 3 (mint in the store prefix's namespace) or rule 4 (a foreign prefix
/// is a `bad_id` problem and nothing mints), recording the outcome.
fn mint_or_problem(
    id: &str,
    reason: &'static str,
    prefix: &str,
    start_length: usize,
    max_hash: usize,
    claimed: &mut BTreeSet<String>,
    outcome: &mut IdOutcome,
) {
    let namespace = format!("{prefix}-");
    if !id.starts_with(&namespace) {
        // `kept` sends every id the shape check accepts to the map above, so
        // a foreign-prefix id here failed validation; the check names its
        // reason, and an id it had no reason to refuse is still not a valid id
        // for this store.
        let shape_reason = label_shape_reason("Issue", id, prefix)
            .unwrap_or("it is not a valid Issue id for this store");
        let export_prefix = report_prefix(id);
        outcome.problems.push(Problem {
            code: "bad_id",
            id: id.to_string(),
            detail: format!(
                "bd id {:?} cannot be kept in a store with prefix {:?}: {shape_reason}; the export uses the prefix {export_prefix:?} (create the store with `rbd init --prefix {export_prefix}`)",
                id, prefix
            ),
        });
        return;
    }
    let mut length = start_length;
    loop {
        if length > max_hash {
            outcome.problems.push(Problem {
                code: "bad_id",
                id: id.to_string(),
                detail: format!(
                    "no unused issue id is available for the store prefix {prefix:?}: every hash length up to {max_hash} characters is taken"
                ),
            });
            return;
        }
        let candidate = format!(
            "{prefix}-{}",
            domain_digest_suffix(&[CONVERSION_TAG, id], 0, length)
        );
        if !claimed.contains(&candidate) {
            claimed.insert(candidate.clone());
            outcome.map.insert(id.to_string(), candidate);
            outcome.minted.insert(id.to_string(), reason);
            return;
        }
        length += 1;
    }
}

/// Rule 2 for one mapped parent and its unprocessed children: numeric dotted
/// suffixes that are unique among the siblings (and whose child id is free)
/// are kept; the rest are numbered by the `needs` topology then
/// `(created_at, id)` with the lowest positive free integer.
#[allow(clippy::too_many_arguments)]
fn plan_siblings(
    bd_parent: &str,
    converted_parent: &str,
    siblings: &[String],
    by_id: &BTreeMap<String, &BdIssue>,
    needs: &BTreeMap<String, BTreeSet<String>>,
    molecule_roots: &BTreeSet<String>,
    claimed: &mut BTreeSet<String>,
    outcome: &mut IdOutcome,
) {
    let reason = if molecule_roots.contains(bd_parent) {
        REASON_MOLECULE_STEP
    } else {
        REASON_MOLECULE_DESCENDANT
    };
    // The usable suffix of a bd child id: the canonical positive integer after
    // `<bd-parent>.`, or `None`.
    let suffix_of = |id: &str| -> Option<u64> {
        let digits = id.strip_prefix(bd_parent)?.strip_prefix('.')?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let number: u64 = digits.parse().ok()?;
        if number == 0 || number.to_string() != digits {
            return None;
        }
        Some(number)
    };
    let mut occurrences: BTreeMap<u64, usize> = BTreeMap::new();
    for id in siblings {
        if let Some(number) = suffix_of(id) {
            *occurrences.entry(number).or_default() += 1;
        }
    }
    let mut suffixless: Vec<String> = Vec::new();
    for id in siblings {
        if let Some(number) = suffix_of(id).filter(|number| occurrences[number] == 1) {
            let candidate = format!("{converted_parent}.{number}");
            if candidate.chars().count() <= MAX_ID_LEN && !claimed.contains(&candidate) {
                claimed.insert(candidate.clone());
                outcome.map.insert(id.clone(), candidate);
                outcome.minted.insert(id.clone(), reason);
                continue;
            }
        }
        suffixless.push(id.clone());
    }

    let ordered = order_by_needs(&suffixless, needs, by_id);
    let mut next_number: u64 = 1;
    for id in ordered {
        let candidate = loop {
            let candidate = format!("{converted_parent}.{next_number}");
            if candidate.chars().count() > MAX_ID_LEN {
                outcome.problems.push(Problem {
                    code: "bad_id",
                    id: id.clone(),
                    detail: format!(
                        "no unused child id is available under {converted_parent:?} within {MAX_ID_LEN} characters"
                    ),
                });
                break None;
            }
            next_number += 1;
            if !claimed.contains(&candidate) {
                break Some(candidate);
            }
        };
        let Some(candidate) = candidate else {
            continue;
        };
        claimed.insert(candidate.clone());
        outcome.map.insert(id.clone(), candidate);
        outcome.minted.insert(id.clone(), reason);
    }
}

/// Order siblings with no usable suffix: a blocker in `needs` comes before what
/// it blocks; at each step the lowest `(created_at, id)` ready sibling is taken
/// (a missing or unparsable `created_at` sorts as the empty string); a leftover
/// cycle falls back to `(created_at, id)`.
fn order_by_needs(
    ids: &[String],
    needs: &BTreeMap<String, BTreeSet<String>>,
    by_id: &BTreeMap<String, &BdIssue>,
) -> Vec<String> {
    let key = |id: &str| -> (String, String) {
        let created_at = by_id
            .get(id)
            .and_then(|issue| issue.str("created_at"))
            .as_deref()
            .and_then(normalise_ts)
            .unwrap_or_default();
        (created_at, id.to_string())
    };
    let mut remaining: BTreeSet<String> = ids.iter().cloned().collect();
    let mut ordered = Vec::with_capacity(ids.len());
    while !remaining.is_empty() {
        let ready = remaining.iter().filter(|id| {
            needs
                .get(*id)
                .map(|blockers| blockers.iter().all(|blocker| !remaining.contains(blocker)))
                .unwrap_or(true)
        });
        let next = match ready.min_by_key(|id| key(id)) {
            Some(id) => id.clone(),
            None => remaining
                .iter()
                .min_by_key(|id| key(id))
                .cloned()
                .expect("remaining is non-empty"),
        };
        remaining.remove(&next);
        ordered.push(next);
    }
    ordered
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Map, Value};

    /// A raw RFC 3339 timestamp; normalises to `2026-12-28T18:00:00.000Z`.
    const T1: &str = "2026-12-28T18:00:00Z";

    fn rec(id: &str, created_at: Option<&str>) -> BdIssue {
        let mut map = Map::new();
        if let Some(at) = created_at {
            map.insert("created_at".into(), Value::String(at.into()));
        }
        BdIssue { id: id.into(), map }
    }

    fn set(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    fn edges(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(child, parent)| (child.to_string(), parent.to_string()))
            .collect()
    }

    fn no_parent() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    fn no_needs() -> BTreeMap<String, BTreeSet<String>> {
        BTreeMap::new()
    }

    fn no_taken() -> BTreeSet<String> {
        BTreeSet::new()
    }

    fn no_existing() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    #[test]
    fn kept_ids_stay_and_in_namespace_others_mint_deterministically() {
        let kept = rec("pi-rex-8qpl", Some(T1));
        let root = rec("pi-rex-mol-2j7d", Some(T1));
        let records = vec![&kept, &root];
        let roots = set(&["pi-rex-mol-2j7d"]);
        let outcome = plan_ids(
            &records,
            &roots,
            &no_parent(),
            &no_needs(),
            "pi-rex",
            2,
            &no_taken(),
            &no_existing(),
        );
        assert_eq!(outcome.map["pi-rex-8qpl"], "pi-rex-8qpl");
        let minted_id = &outcome.map["pi-rex-mol-2j7d"];
        assert_eq!(minted_id.len(), "pi-rex-".len() + 4, "{minted_id}");
        assert!(minted_id.starts_with("pi-rex-"));
        assert_eq!(label_shape_reason("Issue", minted_id, "pi-rex"), None);
        assert_eq!(outcome.minted.len(), 1);
        assert_eq!(outcome.minted["pi-rex-mol-2j7d"], REASON_MOLECULE_ROOT);
        assert!(outcome.problems.is_empty());
        let again = plan_ids(
            &records,
            &roots,
            &no_parent(),
            &no_needs(),
            "pi-rex",
            2,
            &no_taken(),
            &no_existing(),
        );
        assert_eq!(outcome, again);
    }

    #[test]
    fn a_foreign_prefix_is_a_bad_id_problem_and_nothing_mints() {
        let foreign = rec("bd-abc", Some(T1));
        let outcome = plan_ids(
            &[&foreign],
            &set(&[]),
            &no_parent(),
            &no_needs(),
            "pi-rex",
            1,
            &no_taken(),
            &no_existing(),
        );
        assert_eq!(outcome.problems.len(), 1, "{:?}", outcome.problems);
        assert_eq!(outcome.problems[0].code, "bad_id");
        assert_eq!(outcome.problems[0].id, "bd-abc");
        assert!(
            outcome.problems[0].detail.contains("rbd init --prefix bd"),
            "{}",
            outcome.problems[0].detail
        );
        assert!(!outcome.map.contains_key("bd-abc"));
        assert!(outcome.minted.is_empty());
    }

    #[test]
    fn a_collision_lengthens_the_hash_deterministically() {
        let record = rec("bd-mol-x", Some(T1));
        let base = plan_ids(
            &[&record],
            &set(&[]),
            &no_parent(),
            &no_needs(),
            "bd",
            1,
            &no_taken(),
            &no_existing(),
        );
        let short = base.map["bd-mol-x"].clone();
        assert_eq!(short.len(), "bd-".len() + 4, "{short}");
        let taken = set(&[short.as_str()]);
        let outcome = plan_ids(
            &[&record],
            &set(&[]),
            &no_parent(),
            &no_needs(),
            "bd",
            1,
            &taken,
            &no_existing(),
        );
        let long = &outcome.map["bd-mol-x"];
        let hash = long.strip_prefix("bd-").expect("prefix");
        let short_hash = short.strip_prefix("bd-").expect("prefix");
        assert_eq!(hash.len(), 5, "{long}");
        assert!(
            hash.ends_with(short_hash),
            "{long} must extend {short} to the left"
        );
        assert!(!taken.contains(long));
        assert_eq!(label_shape_reason("Issue", long, "bd"), None);
        let again = plan_ids(
            &[&record],
            &set(&[]),
            &no_parent(),
            &no_needs(),
            "bd",
            1,
            &taken,
            &no_existing(),
        );
        assert_eq!(outcome, again);
    }

    #[test]
    fn record_count_sets_the_mint_length_not_the_store_count() {
        assert_eq!(crate::ids::hash_length(2000), 5);
        let record = rec("bd-mol-x", Some(T1));
        let big = plan_ids(
            &[&record],
            &set(&[]),
            &no_parent(),
            &no_needs(),
            "bd",
            2000,
            &no_taken(),
            &no_existing(),
        );
        assert_eq!(big.map["bd-mol-x"].len(), "bd-".len() + 5);
        let small = plan_ids(
            &[&record],
            &set(&[]),
            &no_parent(),
            &no_needs(),
            "bd",
            10,
            &no_taken(),
            &no_existing(),
        );
        assert_eq!(small.map["bd-mol-x"].len(), "bd-".len() + 4);
        let crowded: BTreeSet<String> = (0..3000).map(|index| format!("other{index}")).collect();
        let with_crowded_store = plan_ids(
            &[&record],
            &set(&[]),
            &no_parent(),
            &no_needs(),
            "bd",
            10,
            &crowded,
            &no_existing(),
        );
        assert_eq!(with_crowded_store.map["bd-mol-x"], small.map["bd-mol-x"]);
    }

    #[test]
    fn steps_number_by_blocks_topology_then_created_at_then_id() {
        let root = rec("pi-rex-mol-root", Some(T1));
        let aa0 = rec("pi-rex-mol-aa0", Some(T1));
        let bb0 = rec("pi-rex-mol-bb0", Some(T1));
        let cc0 = rec("pi-rex-mol-cc0", Some(T1));
        let records = vec![&root, &aa0, &bb0, &cc0];
        let roots = set(&["pi-rex-mol-root"]);
        let parent = edges(&[
            ("pi-rex-mol-aa0", "pi-rex-mol-root"),
            ("pi-rex-mol-bb0", "pi-rex-mol-root"),
            ("pi-rex-mol-cc0", "pi-rex-mol-root"),
        ]);
        let mut needs = no_needs();
        needs.insert("pi-rex-mol-aa0".into(), set(&["pi-rex-mol-bb0"]));
        let outcome = plan_ids(
            &records,
            &roots,
            &parent,
            &needs,
            "pi-rex",
            4,
            &no_taken(),
            &no_existing(),
        );
        let root_id = &outcome.map["pi-rex-mol-root"];
        assert_eq!(outcome.map["pi-rex-mol-aa0"], format!("{root_id}.2"));
        assert_eq!(outcome.map["pi-rex-mol-bb0"], format!("{root_id}.1"));
        assert_eq!(outcome.map["pi-rex-mol-cc0"], format!("{root_id}.3"));
        for step in ["pi-rex-mol-aa0", "pi-rex-mol-bb0", "pi-rex-mol-cc0"] {
            assert_eq!(outcome.minted[step], REASON_MOLECULE_STEP, "{step}");
        }
        assert!(outcome.problems.is_empty(), "{:?}", outcome.problems);
    }

    #[test]
    fn numeric_suffixes_are_kept_and_gaps_are_not_closed() {
        let root = rec("pi-rex-mol-root", Some(T1));
        let two = rec("pi-rex-mol-root.2", Some(T1));
        let five = rec("pi-rex-mol-root.5", Some(T1));
        let plain = rec("pi-rex-mol-pp0", Some(T1));
        let records = vec![&root, &two, &five, &plain];
        let roots = set(&["pi-rex-mol-root"]);
        let parent = edges(&[
            ("pi-rex-mol-root.2", "pi-rex-mol-root"),
            ("pi-rex-mol-root.5", "pi-rex-mol-root"),
            ("pi-rex-mol-pp0", "pi-rex-mol-root"),
        ]);
        let outcome = plan_ids(
            &records,
            &roots,
            &parent,
            &no_needs(),
            "pi-rex",
            4,
            &no_taken(),
            &no_existing(),
        );
        let root_id = &outcome.map["pi-rex-mol-root"];
        assert_eq!(outcome.map["pi-rex-mol-root.2"], format!("{root_id}.2"));
        assert_eq!(outcome.map["pi-rex-mol-root.5"], format!("{root_id}.5"));
        assert_eq!(outcome.map["pi-rex-mol-pp0"], format!("{root_id}.1"));
        assert!(outcome.problems.is_empty(), "{:?}", outcome.problems);
    }

    #[test]
    fn a_valid_plain_step_under_a_minted_root_keeps_its_id() {
        let root = rec("pi-rex-mol-root", Some(T1));
        let child = rec("pi-rex-9nhc", Some(T1));
        let records = vec![&root, &child];
        let roots = set(&["pi-rex-mol-root"]);
        let parent = edges(&[("pi-rex-9nhc", "pi-rex-mol-root")]);
        let outcome = plan_ids(
            &records,
            &roots,
            &parent,
            &no_needs(),
            "pi-rex",
            2,
            &no_taken(),
            &no_existing(),
        );
        assert_eq!(outcome.map["pi-rex-9nhc"], "pi-rex-9nhc");
        assert!(!outcome.minted.contains_key("pi-rex-9nhc"));
        assert_eq!(outcome.minted["pi-rex-mol-root"], REASON_MOLECULE_ROOT);
        assert!(outcome.problems.is_empty(), "{:?}", outcome.problems);
    }

    #[test]
    fn existing_minted_records_are_mapped_by_their_label() {
        let root = rec("pi-rex-mol-root", Some(T1));
        let mut existing = no_existing();
        existing.insert("pi-rex-mol-root".into(), "pi-rex-abcd".into());
        let outcome = plan_ids(
            &[&root],
            &set(&["pi-rex-mol-root"]),
            &no_parent(),
            &no_needs(),
            "pi-rex",
            1,
            &no_taken(),
            &existing,
        );
        assert_eq!(outcome.map["pi-rex-mol-root"], "pi-rex-abcd");
        assert!(outcome.minted.is_empty());
        assert!(outcome.problems.is_empty());
    }

    #[test]
    fn deeper_descendants_are_molecule_descendants_under_their_mapped_parent() {
        let root = rec("pi-rex-mol-root", Some(T1));
        let step = rec("pi-rex-mol-s1", Some(T1));
        let grandchild = rec("pi-rex-mol-s1.1", Some(T1));
        let records = vec![&root, &step, &grandchild];
        let roots = set(&["pi-rex-mol-root"]);
        let parent = edges(&[
            ("pi-rex-mol-s1", "pi-rex-mol-root"),
            ("pi-rex-mol-s1.1", "pi-rex-mol-s1"),
        ]);
        let outcome = plan_ids(
            &records,
            &roots,
            &parent,
            &no_needs(),
            "pi-rex",
            3,
            &no_taken(),
            &no_existing(),
        );
        let root_id = &outcome.map["pi-rex-mol-root"];
        let step_id = &outcome.map["pi-rex-mol-s1"];
        assert_eq!(step_id, &format!("{root_id}.1"));
        assert_eq!(outcome.map["pi-rex-mol-s1.1"], format!("{step_id}.1"));
        assert_eq!(outcome.minted["pi-rex-mol-s1"], REASON_MOLECULE_STEP);
        assert_eq!(
            outcome.minted["pi-rex-mol-s1.1"],
            REASON_MOLECULE_DESCENDANT
        );
        assert!(outcome.problems.is_empty(), "{:?}", outcome.problems);
    }

    #[test]
    fn a_cycle_falls_back_to_created_at_then_id_and_a_missing_timestamp_sorts_first() {
        let root = rec("pi-rex-mol-root", Some(T1));
        let late = rec("pi-rex-mol-aa", Some("2026-12-28T18:05:00Z"));
        let early = rec("pi-rex-mol-bb", None);
        let records = vec![&root, &late, &early];
        let roots = set(&["pi-rex-mol-root"]);
        let parent = edges(&[
            ("pi-rex-mol-aa", "pi-rex-mol-root"),
            ("pi-rex-mol-bb", "pi-rex-mol-root"),
        ]);
        // Each blocks the other, so the topological order has no ready step.
        let mut needs = no_needs();
        needs.insert("pi-rex-mol-aa".into(), set(&["pi-rex-mol-bb"]));
        needs.insert("pi-rex-mol-bb".into(), set(&["pi-rex-mol-aa"]));
        let outcome = plan_ids(
            &records,
            &roots,
            &parent,
            &needs,
            "pi-rex",
            3,
            &no_taken(),
            &no_existing(),
        );
        let root_id = &outcome.map["pi-rex-mol-root"];
        assert_eq!(outcome.map["pi-rex-mol-bb"], format!("{root_id}.1"));
        assert_eq!(outcome.map["pi-rex-mol-aa"], format!("{root_id}.2"));
    }

    #[test]
    fn exhaustion_is_a_bad_id_problem() {
        let prefix = "p".repeat(60);
        let record = rec(&format!("{prefix}-x"), Some(T1));
        let outcome = plan_ids(
            &[&record],
            &set(&[]),
            &no_parent(),
            &no_needs(),
            &prefix,
            1,
            &no_taken(),
            &no_existing(),
        );
        assert_eq!(outcome.problems.len(), 1, "{:?}", outcome.problems);
        assert_eq!(outcome.problems[0].code, "bad_id");
        assert_eq!(outcome.problems[0].id, record.id);
        assert!(
            outcome.problems[0]
                .detail
                .contains("no unused issue id is available"),
            "{}",
            outcome.problems[0].detail
        );
        assert!(outcome.map.is_empty());
        assert!(outcome.minted.is_empty());
    }

    #[test]
    fn mint_reason_names_are_the_report_keys() {
        // The constants are the report's `minted.by_reason` keys: pinned once
        // as literals so a rename cannot slip past the report contract.
        assert_eq!(REASON_ISSUE, "issue");
        assert_eq!(REASON_MOLECULE_ROOT, "molecule_root");
        assert_eq!(REASON_MOLECULE_STEP, "molecule_step");
        assert_eq!(REASON_MOLECULE_DESCENDANT, "molecule_descendant");
    }

    #[test]
    fn a_taken_numbered_suffix_falls_back_to_the_next_free_number() {
        let root = rec("pi-rex-mol-root", Some(T1));
        let two = rec("pi-rex-mol-root.2", Some(T1));
        let records = vec![&root, &two];
        let roots = set(&["pi-rex-mol-root"]);
        let parent = edges(&[("pi-rex-mol-root.2", "pi-rex-mol-root")]);
        let first = plan_ids(
            &records,
            &roots,
            &parent,
            &no_needs(),
            "pi-rex",
            2,
            &no_taken(),
            &no_existing(),
        );
        let root_id = &first.map["pi-rex-mol-root"];
        assert_eq!(first.map["pi-rex-mol-root.2"], format!("{root_id}.2"));
        // The numbered candidate already exists in the store, so the child is
        // numbered like a suffix-less sibling instead of keeping its suffix.
        let taken = set(&[format!("{root_id}.2").as_str()]);
        let outcome = plan_ids(
            &records,
            &roots,
            &parent,
            &no_needs(),
            "pi-rex",
            2,
            &taken,
            &no_existing(),
        );
        assert_eq!(outcome.map["pi-rex-mol-root.2"], format!("{root_id}.1"));
        assert_eq!(outcome.minted["pi-rex-mol-root.2"], REASON_MOLECULE_STEP);
        assert!(outcome.problems.is_empty(), "{:?}", outcome.problems);
    }

    #[test]
    fn a_child_number_past_max_id_len_is_a_bad_id_problem() {
        // A kept root id of 63 characters leaves no room for a `.n` child.
        let root_id = format!("pi-rex-{}", "a".repeat(56));
        let root = rec(&root_id, Some(T1));
        let kid = rec("pi-rex-mol-kid", Some(T1));
        let records = vec![&root, &kid];
        let roots = set(&[root_id.as_str()]);
        let parent = edges(&[("pi-rex-mol-kid", root_id.as_str())]);
        let outcome = plan_ids(
            &records,
            &roots,
            &parent,
            &no_needs(),
            "pi-rex",
            2,
            &no_taken(),
            &no_existing(),
        );
        assert_eq!(outcome.map[&root_id], root_id);
        assert!(!outcome.map.contains_key("pi-rex-mol-kid"));
        assert_eq!(outcome.problems.len(), 1, "{:?}", outcome.problems);
        assert_eq!(outcome.problems[0].code, "bad_id");
        assert_eq!(outcome.problems[0].id, "pi-rex-mol-kid");
        assert!(
            outcome.problems[0]
                .detail
                .contains("no unused child id is available under"),
            "{}",
            outcome.problems[0].detail
        );
    }
}
