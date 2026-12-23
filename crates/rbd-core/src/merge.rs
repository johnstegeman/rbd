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

/// Design 2.4's identity properties: an add/add (no base) whose sides disagree
/// on either is an id collision, and the side chosen for the identity keeps
/// its pair; they are never merged as scalars.
const IDENTITY_PROPS: [&str; 2] = ["created_at", "created_by"];

/// The `id_collision` record kind (design 2.4 and section 6), shared with the
/// driver so the literal lives in one place.
pub const ID_COLLISION_KIND: &str = "id_collision";

/// The `status` property, which decides an Issue's status group and is what
/// 2.2's normalisation reads.
const STATUS: &str = "status";

/// The status group on an Issue (design 2.1 rule 3): the deciding key first,
/// then the properties that come with it.
const ISSUE_STATUS_GROUP: [&str; 3] = [STATUS, "closed_at", "close_reason"];

/// The status group on a Gate: `state` decides, `checked_at` comes with it.
const GATE_STATUS_GROUP: [&str; 2] = ["state", "checked_at"];

/// The claim group (design 2.2): `claimed_by` then `claimed_at`, the order the
/// group's values are always read and written in.
const CLAIM_GROUP: [&str; 2] = ["claimed_by", "claimed_at"];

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

/// The total order rule 2's equal-clock tie-break compares: a property's shape
/// rank first, then its canonical text, so two shapes with the same text
/// (`Text("1")` and `Int(1)`) still have a fixed order and swapped sides reach
/// the same result. An absent value is the smallest of all.
fn prop_order(prop: Option<&Prop>) -> (u8, String) {
    let rank = match prop {
        None => 0,
        Some(Prop::Text(_)) => 1,
        Some(Prop::Int(_)) => 2,
        Some(Prop::List(_)) => 3,
    };
    (rank, canonical_text(prop).unwrap_or_default())
}

/// Merge three snapshots of one note: `base` is `%O` (absent for an add/add,
/// which design 2.4 settles), `ours` is `%A` and `theirs` is `%B`. The result
/// carries `ours`'s label and name — except for an id collision, where the
/// identity comes from the earlier side — and every conflict record the merge
/// produced, with `at`, `sync` and `actor` left empty for the caller to fill.
///
/// This runs design 2.1's scalar rules (1, 2, 4, 5 and 7) and its groups
/// (rule 3: the status group; 2.2: the claim group, with the normalisation
/// that follows the groups), plus 2.3's edge-entry and `labels` set rules, and
/// 2.4's add/add rules: with no base, two sides with the same `created_at` and
/// `created_by` are the same note created twice and merge by the normal rules;
/// otherwise it is an id collision, merged by the normal rules with an empty
/// base, whose identity (`name`, `created_at`, `created_by` and label) comes
/// from the earlier side, and an `id_collision` record is appended with an
/// empty `detail` for the caller to fill with both originals
/// ([`id_collision_detail`]).
pub fn merge_notes(base: Option<&Note>, ours: &Note, theirs: &Note) -> (Note, Vec<ConflictRecord>) {
    let clock_ours = note_clock(ours);
    let clock_theirs = note_clock(theirs);
    let mut records = Vec::new();
    // 2.4: an empty base whose sides disagree on the identity is an id
    // collision; the earlier side keeps the identity and both originals go
    // into an `id_collision` record the caller fills.
    let identity = base
        .is_none()
        .then(|| colliding_identity(ours, theirs))
        .flatten();
    let props = merge_props(
        base,
        ours,
        theirs,
        &clock_ours,
        &clock_theirs,
        identity,
        &mut records,
    );
    let edges = merge_edges(base, ours, theirs, &clock_ours, &clock_theirs, &mut records);
    let (label, name) = match identity {
        Some(identity) => (identity.label.clone(), identity.name.clone()),
        None => (ours.label.clone(), ours.name.clone()),
    };
    let merged = Note {
        label,
        name,
        props,
        edges,
    };
    if identity.is_some() {
        records.push(record(
            &merged,
            ID_COLLISION_KIND,
            None,
            None,
            None,
            serde_json::json!({}),
        ));
    }
    (merged, records)
}

/// The `detail` of an `id_collision` record (design 2.4 and section 6): both
/// original notes in full, as strings, `ours` being `%A` and `theirs` `%B`.
pub fn id_collision_detail(ours_text: &str, theirs_text: &str) -> serde_json::Value {
    serde_json::json!({ "ours": ours_text, "theirs": theirs_text })
}

/// Design 2.4's id collision: with no base, `created_at` and `created_by` are
/// the note's identity, and sides that disagree on either are two different
/// notes created under the same id. Returns the side whose identity the merge
/// keeps — the earlier `created_at`, an absent one being the earliest, and on
/// equal `created_at` the larger `created_by` (an absent one being the
/// smallest) — or `None` when both sides carry the same identity: the same
/// note created twice, which merges by the normal rules.
fn colliding_identity<'a>(ours: &'a Note, theirs: &'a Note) -> Option<&'a Note> {
    let [created_at_prop, created_by_prop] = IDENTITY_PROPS;
    let created_at =
        |note: &Note| canonical_text(note.props.get(created_at_prop)).unwrap_or_default();
    let created_by =
        |note: &Note| canonical_text(note.props.get(created_by_prop)).unwrap_or_default();
    let (ours_at, theirs_at) = (created_at(ours), created_at(theirs));
    let (ours_by, theirs_by) = (created_by(ours), created_by(theirs));
    if ours_at == theirs_at && ours_by == theirs_by {
        return None;
    }
    let ours_keeps = match ours_at.cmp(&theirs_at) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => ours_by >= theirs_by,
    };
    Some(if ours_keeps { ours } else { theirs })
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
/// clocks fall back to the larger value in the total order ([`prop_order`]),
/// where an absent value (null) is the smallest of all. The outcome does not
/// depend on which side is called ours, so two clones merging the same pair
/// reach the same note.
fn ours_wins(
    ours: Option<&Prop>,
    theirs: Option<&Prop>,
    clock_ours: &str,
    clock_theirs: &str,
) -> bool {
    if clock_ours != clock_theirs {
        return clock_ours > clock_theirs;
    }
    prop_order(ours) >= prop_order(theirs)
}

/// Rule 2 applied to a whole group (design 2.1 rule 3): the later note clock
/// decides, and on equal clocks the larger group order, comparing each
/// property in the group's order (the deciding key first). Side-independent.
fn group_ours_wins(
    ours: &[Option<Prop>],
    theirs: &[Option<Prop>],
    clock_ours: &str,
    clock_theirs: &str,
) -> bool {
    if clock_ours != clock_theirs {
        clock_ours > clock_theirs
    } else {
        group_order(ours) >= group_order(theirs)
    }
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
///
/// The two groups (design 2.1 rule 3 and 2.2) are decided once each, as units,
/// before every other property goes through the scalar rule; design 2.2's
/// normalisation runs on the groups' result. On an id collision (2.4) the
/// side's pair is the result and never a conflict record. In an ordinary
/// three-way merge (2.1 rule 6) the base value of either immutable identity
/// property stands whenever the base has it, and no record is written.
fn merge_props(
    base: Option<&Note>,
    ours: &Note,
    theirs: &Note,
    clock_ours: &str,
    clock_theirs: &str,
    identity: Option<&Note>,
    records: &mut Vec<ConflictRecord>,
) -> BTreeMap<String, Prop> {
    let mut merged = BTreeMap::new();

    // Rule 3: the status group's properties are never read as scalars of
    // their own, so a merge cannot take the status from one side and its
    // `closed_at` from the other.
    let status = status_group(&ours.label);
    if let Some(group) = status {
        let values =
            merge_status_group(group, base, ours, theirs, clock_ours, clock_theirs, records);
        put_group(&mut merged, group, values);
    }

    // 2.2: the claim group, on every label the same way.
    let claim = merge_claim_group(base, ours, theirs, clock_ours, clock_theirs, records);
    put_group(&mut merged, &CLAIM_GROUP, claim);

    // 2.2's normalisation, once both groups are chosen.
    normalise_claim(&mut merged);

    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for note in [Some(ours), Some(theirs), base].into_iter().flatten() {
        keys.extend(note.props.keys().map(String::as_str));
    }

    for key in keys {
        if CLAIM_GROUP.contains(&key) || status.is_some_and(|group| group.contains(&key)) {
            // Decided as a unit of its group above.
            continue;
        }

        let o = base.and_then(|base| base.props.get(key));
        let a = ours.props.get(key);

        if IDENTITY_PROPS.contains(&key) {
            if let Some(identity) = identity {
                // 2.4: an id collision keeps the identity side's `created_at`
                // and `created_by`; they are not scalars and never a record.
                // When that side has no value for one of them, the other
                // side's value stands rather than dropping the key.
                if let Some(value) = identity
                    .props
                    .get(key)
                    .or_else(|| ours.props.get(key))
                    .or_else(|| theirs.props.get(key))
                {
                    merged.insert(key.to_string(), value.clone());
                }
                continue;
            }
            if let Some(base_value) = o {
                // 2.1 rule 6: `created_at` and `created_by` are immutable, so
                // with a base value present the base stands whatever the
                // sides did. With no base value the scalar rule below settles
                // it, keeping a property one side added.
                merged.insert(key.to_string(), base_value.clone());
                continue;
            }
        }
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

/// The status group of a label (design 2.1 rule 3): the properties that move
/// together, the deciding key first. `Comment`, `Memory` and `Wisp` have none.
fn status_group(label: &str) -> Option<&'static [&'static str]> {
    match label {
        "Issue" => Some(&ISSUE_STATUS_GROUP),
        "Gate" => Some(&GATE_STATUS_GROUP),
        _ => None,
    }
}

/// One side's values for a group of properties, in the group's order; an
/// absent property is null.
fn group_values(note: &Note, group: &[&str]) -> Vec<Option<Prop>> {
    group
        .iter()
        .map(|key| note.props.get(*key).cloned())
        .collect()
}

/// A group's value as rule 2's tie-break compares it: each property in the
/// group's order (the deciding key first) in the same total order as a scalar
/// ([`prop_order`]).
fn group_order(values: &[Option<Prop>]) -> Vec<(u8, String)> {
    values
        .iter()
        .map(|prop| prop_order(prop.as_ref()))
        .collect()
}

/// Put a chosen group's values into the result, leaving out the properties it
/// has no value for: an absent property is null.
fn put_group(merged: &mut BTreeMap<String, Prop>, group: &[&str], values: Vec<Option<Prop>>) {
    for (key, value) in group.iter().zip(values) {
        if let Some(value) = value {
            merged.insert((*key).to_string(), value);
        }
    }
}

/// Design 2.1 rule 3: the status group is settled as one unit. Rule 1 decides
/// first (equal on both sides, or changed on one side only); otherwise the
/// group comes whole from the side rule 2 chooses for the group's deciding key
/// (`status` on an Issue, `state` on a Gate) — the later note clock, and on
/// equal clocks the larger canonical value, the rest of the group breaking a
/// tie after the key. So a merge never produces a status one side set with a
/// `closed_at` the other side set.
///
/// Both sides changed the group: a `field` record naming the deciding key is
/// appended when their keys differ. When only the companions differ the side
/// with the larger value is taken without a record, since there is no conflict
/// to report in the key the record can name.
fn merge_status_group(
    group: &[&str],
    base: Option<&Note>,
    ours: &Note,
    theirs: &Note,
    clock_ours: &str,
    clock_theirs: &str,
    records: &mut Vec<ConflictRecord>,
) -> Vec<Option<Prop>> {
    let o = base.map(|note| group_values(note, group));
    let a = group_values(ours, group);
    let b = group_values(theirs, group);

    if a == b {
        return a;
    }
    if let Some(o) = &o {
        if a == *o {
            return b;
        }
        if b == *o {
            return a;
        }
    }

    let (kept, lost) = if group_ours_wins(&a, &b, clock_ours, clock_theirs) {
        (a, b)
    } else {
        (b, a)
    };

    if canonical_text(kept[0].as_ref()) != canonical_text(lost[0].as_ref()) {
        records.push(record(
            ours,
            "field",
            Some(group[0]),
            kept[0].as_ref(),
            lost[0].as_ref(),
            serde_json::json!({
                "clocks": { "ours": clock_ours, "theirs": clock_theirs }
            }),
        ));
    }
    kept
}

/// Design 2.2's claim group, settled as one unit: `claimed_by` and
/// `claimed_at` move together.
///
/// Neither side changed the claim: the base's. One side changed it (a new
/// claim, or a release): that side. Both sides made a new claim: the earlier
/// `claimed_at`, an equal one broken by the smaller `claimed_by`, and the
/// loser is recorded as a `claim`. A new claim against a release: the claim,
/// recorded as `claim_over_release` — but a release needs a base claim: with
/// an empty base (an add/add, 2.4) the side without a claim released nothing,
/// so the claiming side is simply the one side that changed the claim and no
/// record is written.
///
/// Both sides changed the claim and neither made a new claim (both released
/// it, or only the claim's other details differ): rule 2's side order chooses
/// and there is no record, since the two sides agree there is no claim.
fn merge_claim_group(
    base: Option<&Note>,
    ours: &Note,
    theirs: &Note,
    clock_ours: &str,
    clock_theirs: &str,
    records: &mut Vec<ConflictRecord>,
) -> Vec<Option<Prop>> {
    let o = base.map(|note| group_values(note, &CLAIM_GROUP));
    let a = group_values(ours, &CLAIM_GROUP);
    let t = group_values(theirs, &CLAIM_GROUP);

    if a == t {
        return a;
    }
    if let Some(o) = &o {
        if a == *o {
            return t;
        }
        if t == *o {
            return a;
        }
    }

    let base_claim = o.unwrap_or_else(|| vec![None, None]);
    let ours_new = is_new_claim(&a, &base_claim);
    let theirs_new = is_new_claim(&t, &base_claim);
    // The record's `field` is `claimed_at`, so `kept` and `lost` are the two
    // sides' claim timestamps; the detail carries the note clocks and both
    // sides' `claimed_by`, `ours` being %A and `theirs` %B.
    let detail = serde_json::json!({
        "clocks": { "ours": clock_ours, "theirs": clock_theirs },
        "claimed_by": {
            "ours": canonical_text(a[0].as_ref()),
            "theirs": canonical_text(t[0].as_ref()),
        },
    });

    if ours_new && theirs_new {
        let (kept, lost) = if claim_order(&a) < claim_order(&t) {
            (a, t)
        } else {
            (t, a)
        };
        records.push(record(
            ours,
            "claim",
            Some(CLAIM_GROUP[1]),
            kept[1].as_ref(),
            lost[1].as_ref(),
            detail,
        ));
        return kept;
    }

    if ours_new || theirs_new {
        let (kept, released) = if ours_new { (a, t) } else { (t, a) };
        // `claim_over_release` is a release only when the base had a claim:
        // with no base claim (an add/add, 2.4) the side without a claim
        // released nothing, so the claiming side is just the one side that
        // changed the claim and no record is written (2.2, table row 2).
        if base_claim[1].is_some() {
            records.push(record(
                ours,
                "claim_over_release",
                Some(CLAIM_GROUP[1]),
                kept[1].as_ref(),
                released[1].as_ref(),
                detail,
            ));
        }
        return kept;
    }

    if group_ours_wins(&a, &t, clock_ours, clock_theirs) {
        a
    } else {
        t
    }
}

/// A side has a *new claim* when its `claimed_at` is non-null and differs from
/// the base's (design 2.2).
fn is_new_claim(side: &[Option<Prop>], base: &[Option<Prop>]) -> bool {
    side[1].is_some() && side[1] != base[1]
}

/// How design 2.2 orders two new claims, the earlier one kept: the
/// `claimed_at` first, an equal one broken by the `claimed_by`.
fn claim_order(claim: &[Option<Prop>]) -> (Option<String>, Option<String>) {
    (
        canonical_text(claim[1].as_ref()),
        canonical_text(claim[0].as_ref()),
    )
}

/// Design 2.2's normalisation, after the status group and the claim group are
/// chosen: a claim on an `open` issue becomes `in_progress`, and `in_progress`
/// with no claim becomes `open`. Every other combination is left (`closed` and
/// `deferred` keep a claim, as the commands allow); close versus claim was
/// settled by the status group's last write. A claim is a present `claimed_at`,
/// the same key [`is_new_claim`] uses, so the two agree; a stray `claimed_by`
/// without `claimed_at` is not a claim and does not normalise the status. A
/// merge fix is not a conflict record: no command produces the state being
/// fixed.
fn normalise_claim(merged: &mut BTreeMap<String, Prop>) {
    let claimed = merged.contains_key(CLAIM_GROUP[1]);
    let fixed = match (canonical_text(merged.get(STATUS)).as_deref(), claimed) {
        (Some("open"), true) => "in_progress",
        (Some("in_progress"), false) => "open",
        _ => return,
    };
    merged.insert(STATUS.to_string(), Prop::Text(fixed.to_string()));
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
/// `field` is a bare property name. A `claim` or `claim_over_release` record's
/// `field` is `claimed_at`, so its `kept` and `lost` are the two claims'
/// timestamps, and its `detail` carries `clocks` and both sides' `claimed_by`
/// under `claimed_by` (`{"ours": ..., "theirs": ...}`) as well. An
/// `id_collision` record (2.4) has no `field`, null `kept` and `lost`, and an
/// empty `detail` the caller fills with both originals ([`id_collision_detail`]).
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
