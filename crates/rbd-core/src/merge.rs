//! The merge driver's in-memory model (design section 2.6): what one note is,
//! as the driver sees it. [`crate::driver`] reads a note file into a [`Note`]
//! through relate and renders a [`Note`] back; the merge rules of design
//! section 2 work on these maps and nothing else.

use std::collections::{BTreeMap, BTreeSet};

use crate::conflicts::ConflictRecord;

/// One property value as the driver merges it: the shapes rbd's notes use.
/// Anything else a note holds is refused when it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prop {
    /// A string property or body section (`title`, `description`, ...).
    Text(String),
    /// An integer property (`priority`).
    Int(i64),
    /// A string list property (the Issue `labels` list).
    List(Vec<String>),
}

/// One note's graph content: its label and id, every node property except
/// `name`, and its outgoing relationships with their properties.
///
/// `name` is the note's identity, so it is the struct's own field rather than
/// a property. An edge's key is the relationship type and the target's
/// "label-qualified ref": `"<Label>/<name>"`, the wikilink path the note
/// writes (`Issue/rbd-oi4`, `Wisp/rbd-w1`), so an edge keeps the label
/// directory of the note it points at. An edge with no properties has an
/// empty property map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// The note's label: its directory in the vault (`Issue`, `Gate`,
    /// `Comment`, `Memory`, `Wisp`).
    pub label: String,
    /// The note's id: its file name without `.md`.
    pub name: String,
    /// Every node property except `name`.
    pub props: BTreeMap<String, Prop>,
    /// `(relationship type, target ref)` -> the edge's properties. A target
    /// ref is `"<Label>/<name>"`: the target's label, a `/`, then its id.
    /// Nothing in the driver defaults the label; a ref without a `/` is a
    /// failure on both paths.
    pub edges: BTreeMap<(String, String), BTreeMap<String, Prop>>,
}

/// The note-level clock that decides rule 2: the side's `updated_at`.
const UPDATED_AT: &str = "updated_at";

/// The one list property the design merges as a set (2.3).
const LABELS: &str = "labels";

/// Edge properties the design calls immutable (2.3): the base's value stands,
/// and a difference between the sides never records a conflict.
const IMMUTABLE_EDGE_PROPS: [&str; 2] = ["created_at", "created_by"];

/// A property's canonical text, the value rule 2's tie-break compares and the
/// one a note's clock is read from: `None` for an absent value, the string
/// itself for [`Prop::Text`], the decimal text for [`Prop::Int`], and the
/// items joined with `", "` for [`Prop::List`].
pub fn canonical_text(prop: Option<&Prop>) -> Option<String> {
    prop.map(|prop| match prop {
        Prop::Text(s) => s.clone(),
        Prop::Int(i) => i.to_string(),
        Prop::List(items) => items.join(", "),
    })
}

/// Merge three snapshots of one note: `base` is `%O` (absent for an add/add,
/// which design 2.4 settles), `ours` is `%A` and `theirs` is `%B`. The result
/// carries `ours`'s label and name, and every conflict record the merge
/// produced, with `at`, `sync` and `actor` left empty for the caller to fill.
///
/// This runs design 2.1's scalar rules (1, 2, 4, 5 and 7) and 2.3's edge-entry
/// and `labels` set rules. Groups (status, claim — 2.1 rule 3 and 2.2) and the
/// add/add identity rules (2.4) are settled elsewhere.
pub fn merge_notes(base: Option<&Note>, ours: &Note, theirs: &Note) -> (Note, Vec<ConflictRecord>) {
    let clock_ours = note_clock(ours);
    let clock_theirs = note_clock(theirs);
    let mut records = Vec::new();
    let props = merge_props(base, ours, theirs, &clock_ours, &clock_theirs, &mut records);
    let edges = merge_edges(base, ours, theirs, &clock_ours, &clock_theirs, &mut records);
    (
        Note {
            label: ours.label.clone(),
            name: ours.name.clone(),
            props,
            edges,
        },
        records,
    )
}

/// A side's note clock: its `updated_at` as canonical text, the empty string
/// (the oldest) when the note has none.
fn note_clock(note: &Note) -> String {
    canonical_text(note.props.get(UPDATED_AT)).unwrap_or_default()
}

/// What the scalar rule settled one property on.
enum Resolved {
    /// Only one side changed it, or neither did: no record.
    Unchanged(Option<Prop>),
    /// Both sides changed it: what was kept and what was lost.
    Conflicted {
        kept: Option<Prop>,
        lost: Option<Prop>,
    },
}

/// Rule 2's side choice: the side with the later `updated_at` wins; equal
/// clocks fall back to the larger canonical text, where an absent value (null)
/// is the smallest of all. The outcome does not depend on which side is called
/// ours, so two clones merging the same pair reach the same note.
fn ours_wins(
    ours: Option<&Prop>,
    theirs: Option<&Prop>,
    clock_ours: &str,
    clock_theirs: &str,
) -> bool {
    if clock_ours != clock_theirs {
        return clock_ours > clock_theirs;
    }
    canonical_text(ours) >= canonical_text(theirs)
}

/// The scalar rule (design 2.1 rules 1 and 2) for one property: `a == b` is
/// that value, `a == o` is `b`, `b == o` is `a`, and anything else is both
/// changed, settled by the note clocks and recorded.
fn merge_scalar(
    base: Option<&Prop>,
    ours: Option<&Prop>,
    theirs: Option<&Prop>,
    clock_ours: &str,
    clock_theirs: &str,
) -> Resolved {
    if ours == theirs {
        return Resolved::Unchanged(ours.cloned());
    }
    if ours == base {
        return Resolved::Unchanged(theirs.cloned());
    }
    if theirs == base {
        return Resolved::Unchanged(ours.cloned());
    }
    if ours_wins(ours, theirs, clock_ours, clock_theirs) {
        Resolved::Conflicted {
            kept: ours.cloned(),
            lost: theirs.cloned(),
        }
    } else {
        Resolved::Conflicted {
            kept: theirs.cloned(),
            lost: ours.cloned(),
        }
    }
}

/// Every node property of the result, from the base, ours and theirs.
fn merge_props(
    base: Option<&Note>,
    ours: &Note,
    theirs: &Note,
    clock_ours: &str,
    clock_theirs: &str,
    records: &mut Vec<ConflictRecord>,
) -> BTreeMap<String, Prop> {
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for note in [Some(ours), Some(theirs), base].into_iter().flatten() {
        keys.extend(note.props.keys().map(String::as_str));
    }

    let mut merged = BTreeMap::new();
    for key in keys {
        let o = base.and_then(|base| base.props.get(key));
        let a = ours.props.get(key);
        let b = theirs.props.get(key);

        if key == UPDATED_AT {
            // Rule 4: the result's clock is the larger of the two and is never
            // a conflict, however both sides changed it.
            if let Some(value) = larger_text_value(a, b) {
                merged.insert(key.to_string(), value);
            }
            continue;
        }

        if key == LABELS
            && [o, a, b]
                .into_iter()
                .all(|prop| matches!(prop, None | Some(Prop::List(_))))
        {
            // 2.3: the Issue `labels` list merges as a set, not as a scalar.
            if let Some(value) = merge_labels(o, a, b) {
                merged.insert(key.to_string(), value);
            }
            continue;
        }

        match merge_scalar(o, a, b, clock_ours, clock_theirs) {
            Resolved::Unchanged(value) => {
                if let Some(value) = value {
                    merged.insert(key.to_string(), value);
                }
            }
            Resolved::Conflicted { kept, lost } => {
                records.push(record(
                    ours,
                    "field",
                    Some(key),
                    kept.as_ref(),
                    lost.as_ref(),
                    serde_json::json!({
                        "clocks": { "ours": clock_ours, "theirs": clock_theirs }
                    }),
                ));
                if let Some(value) = kept {
                    merged.insert(key.to_string(), value);
                }
            }
        }
    }
    merged
}

/// Rule 4's larger value: the one with the larger canonical text, where an
/// absent value is the smallest, so a present clock beats a missing one.
fn larger_text_value(ours: Option<&Prop>, theirs: Option<&Prop>) -> Option<Prop> {
    if canonical_text(ours) >= canonical_text(theirs) {
        ours.cloned()
    } else {
        theirs.cloned()
    }
}

/// The set rule 2.3 gives the Issue `labels` list: an item is in the result
/// unless it is in the base and missing on either side, and an item new on
/// either side is kept. The result is sorted and deduplicated, as the store
/// writes labels; an empty set is no `labels` property at all.
fn merge_labels(base: Option<&Prop>, ours: Option<&Prop>, theirs: Option<&Prop>) -> Option<Prop> {
    let set = |prop: Option<&Prop>| match prop {
        Some(Prop::List(items)) => items.iter().cloned().collect::<BTreeSet<String>>(),
        _ => BTreeSet::new(),
    };
    let (base, ours, theirs) = (set(base), set(ours), set(theirs));
    let labels: Vec<String> = ours
        .union(&theirs)
        .filter(|item| {
            // Removal by either side wins: an item the base had and one side
            // dropped stays dropped.
            !(base.contains(*item) && !(ours.contains(*item) && theirs.contains(*item)))
        })
        .cloned()
        .collect();
    if labels.is_empty() {
        None
    } else {
        Some(Prop::List(labels))
    }
}

/// Every outgoing edge of the result, from the base, ours and theirs.
fn merge_edges(
    base: Option<&Note>,
    ours: &Note,
    theirs: &Note,
    clock_ours: &str,
    clock_theirs: &str,
    records: &mut Vec<ConflictRecord>,
) -> BTreeMap<(String, String), BTreeMap<String, Prop>> {
    let mut keys: BTreeSet<&(String, String)> = BTreeSet::new();
    for note in [Some(ours), Some(theirs), base].into_iter().flatten() {
        keys.extend(note.edges.keys());
    }

    let mut merged = BTreeMap::new();
    for key in keys {
        let o = base.and_then(|base| base.edges.get(key));
        let a = ours.edges.get(key);
        let b = theirs.edges.get(key);
        match (a, b) {
            (None, None) => {}
            // Removal by either side wins over a concurrent property change of
            // the same entry: an entry the base had that either side dropped is
            // gone. An entry new on one side is kept as that side wrote it.
            (Some(_), None) | (None, Some(_)) => {
                if o.is_none() {
                    let present = a.or(b).cloned().unwrap_or_default();
                    merged.insert(key.clone(), present);
                }
            }
            (Some(a_props), Some(b_props)) => {
                let mut prop_keys: BTreeSet<&str> = BTreeSet::new();
                for map in [Some(a_props), Some(b_props), o].into_iter().flatten() {
                    prop_keys.extend(map.keys().map(String::as_str));
                }
                let mut edge_props = BTreeMap::new();
                for prop_key in prop_keys {
                    let op = o.and_then(|map| map.get(prop_key));
                    let ap = a_props.get(prop_key);
                    let bp = b_props.get(prop_key);

                    if IMMUTABLE_EDGE_PROPS.contains(&prop_key) {
                        // An immutable property is the base's while the entry
                        // existed there; with no base value the scalar rule
                        // settles it silently. It is never a conflict record.
                        let value = if ap == bp {
                            ap.cloned()
                        } else if let Some(base_value) = op {
                            Some(base_value.clone())
                        } else {
                            match merge_scalar(None, ap, bp, clock_ours, clock_theirs) {
                                Resolved::Unchanged(value) => value,
                                Resolved::Conflicted { kept, .. } => kept,
                            }
                        };
                        if let Some(value) = value {
                            edge_props.insert(prop_key.to_string(), value);
                        }
                        continue;
                    }

                    match merge_scalar(op, ap, bp, clock_ours, clock_theirs) {
                        Resolved::Unchanged(value) => {
                            if let Some(value) = value {
                                edge_props.insert(prop_key.to_string(), value);
                            }
                        }
                        Resolved::Conflicted { kept, lost } => {
                            records.push(record(
                                ours,
                                "field",
                                Some(prop_key),
                                kept.as_ref(),
                                lost.as_ref(),
                                serde_json::json!({
                                    "edge": format!("{}->{}", key.0, key.1),
                                    "clocks": { "ours": clock_ours, "theirs": clock_theirs }
                                }),
                            ));
                            if let Some(value) = kept {
                                edge_props.insert(prop_key.to_string(), value);
                            }
                        }
                    }
                }
                merged.insert(key.clone(), edge_props);
            }
        }
    }
    merged
}

/// One conflict record for a property of `note`. `at`, `sync` and `actor` are
/// empty: the caller fills them. A `field` record's `detail` carries both
/// sides' note clocks under `clocks` (`ours` is `%A`, `theirs` is `%B`) — the
/// basis of rule 2's choice, design section 2.1 — and an edge property's
/// conflict names the edge too (`{"edge": "<TYPE>-><Label>/<name>"}`), since
/// `field` is a bare property name.
fn record(
    note: &Note,
    kind: &str,
    field: Option<&str>,
    kept: Option<&Prop>,
    lost: Option<&Prop>,
    detail: serde_json::Value,
) -> ConflictRecord {
    ConflictRecord {
        at: String::new(),
        sync: String::new(),
        actor: String::new(),
        kind: kind.to_string(),
        id: note.name.clone(),
        field: field.map(str::to_string),
        kept: prop_json(kept),
        lost: prop_json(lost),
        detail,
    }
}

/// One property as a record's `kept`/`lost` value: a JSON string, number,
/// array of strings, or null.
fn prop_json(prop: Option<&Prop>) -> serde_json::Value {
    match prop {
        None => serde_json::Value::Null,
        Some(Prop::Text(s)) => serde_json::Value::String(s.clone()),
        Some(Prop::Int(i)) => serde_json::Value::from(*i),
        Some(Prop::List(items)) => serde_json::Value::Array(
            items
                .iter()
                .cloned()
                .map(serde_json::Value::String)
                .collect(),
        ),
    }
}
