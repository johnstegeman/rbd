// --- gates (contract section 6) ---------------------------------------------

use std::collections::{BTreeMap, BTreeSet};

use crate::ids::{domain_digest_suffix, SHORT_ID_LEN};

use super::edges::{DependencyCandidate, StoreState};
use super::mapping::{normalise_ts, title_of};
use super::reader::{string_items, BdIssue, CONVERSION_TAG};

/// The derived rbd Gate id for one `(gate, gated issue)` pair: `gate-` plus
/// the last [`SHORT_ID_LEN`] characters of the SHA-256 digest of
/// ([`CONVERSION_TAG`], the bd gate id, the gated issue id), with `attempt`
/// hashed in for a collision retry. Deterministic, so a re-run derives the
/// same id and finds the gate it made.
pub fn gate_id(gate_bd_id: &str, issue_id: &str, attempt: u32) -> String {
    format!(
        "gate-{}",
        domain_digest_suffix(
            &[CONVERSION_TAG, gate_bd_id, issue_id],
            attempt,
            SHORT_ID_LEN
        )
    )
}

/// The reason text a converted gate carries (contract section 6): the gate's
/// title (`(untitled)` when it is blank), a blank line, the gate's description
/// when it has one, a blank line, and a final `bd gate <id>:` line listing the
/// condition fields that are set, in the order `await_type`, `await_id`,
/// `timeout` and `waiters` (comma-joined). Nothing of the bd gate is lost.
pub fn gate_reason(issue: &BdIssue) -> String {
    let (title, _) = title_of(issue);
    let mut paragraphs = vec![title];
    if let Some(description) = issue.str("description") {
        paragraphs.push(description);
    }
    let mut condition = format!("bd gate {}:", issue.id);
    if let Some(await_type) = issue.str("await_type") {
        condition.push_str(&format!(" await_type={await_type}"));
    }
    if let Some(await_id) = issue.str("await_id") {
        condition.push_str(&format!(" await_id={await_id}"));
    }
    if let Some(timeout) = issue.str("timeout") {
        condition.push_str(&format!(" timeout={timeout}"));
    }
    let waiters = string_items(issue.raw("waiters"));
    if !waiters.is_empty() {
        condition.push_str(&format!(" waiters={}", waiters.join(",")));
    }
    paragraphs.push(condition);
    paragraphs.join("\n\n")
}

/// One rbd Gate the conversion will create (contract section 6): the derived
/// id, the converted issue it holds, its state and reason text, and the
/// timestamps and actor taken from the bd gate record. A converted gate is
/// always of type `human`, whatever the bd gate awaited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedGate {
    /// The derived gate id from [`gate_id`].
    pub id: String,
    /// The converted issue the gate holds.
    pub issue: String,
    /// `passed` when the bd gate's status is `closed`, otherwise `pending`.
    pub state: &'static str,
    /// The built reason text from [`gate_reason`].
    pub reason: String,
    /// The bd gate's `closed_at` (else `updated_at`) for a passed gate, in
    /// rbd's stored timestamp form; `None` for a pending gate.
    pub checked_at: Option<String>,
    /// The bd gate's `created_at`, in rbd's stored timestamp form.
    pub created_at: String,
    /// The bd gate's `updated_at`, falling back to `created_at`.
    pub updated_at: String,
    /// The bd gate's `created_by`, when it has one.
    pub created_by: Option<String>,
}

/// What [`plan_gates`] decides: the gates to create and every count the report
/// needs to explain the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateOutcome {
    /// The gates to create.
    pub gates: Vec<PlannedGate>,
    /// Gates created in this run (`created.gates`).
    pub created: usize,
    /// Gate pairs an earlier run already converted (`existing_skipped.gates`).
    pub existing_skipped: usize,
    /// Bd gate ids with no converted gated issue (`skipped.orphan_gates`), in
    /// gate-record order: the report sorts the list by id.
    pub orphans: Vec<String>,
    /// The created gates counted by the bd gate's `await_type`
    /// (`gates.by_await_type`); `none` for a gate classified by
    /// `issue_type: gate` alone.
    pub by_await_type: BTreeMap<String, usize>,
    /// Labels on gate records, dropped and counted (`dropped.labels`).
    pub dropped_labels: usize,
    /// Comments on gate records, dropped and counted (`dropped.comments`).
    pub dropped_comments: usize,
}

/// Plan the rbd gates for one conversion (contract section 6).
///
/// A bd gate becomes one rbd gate for each converted issue that depends on it
/// with a `blocks` or `waits-for` dependency, with the id [`gate_id`] derives
/// for the pair. A derived id the store already holds for a gate on the same
/// issue with the same reason is this pair's gate from an earlier run and is
/// skipped (`existing_skipped`); an id held by any other gate is a collision
/// and retries with the next attempt. A gate with no converted gated issue is
/// an orphan, listed in `orphans`. A gate record's own labels and comments
/// are dropped and counted, and each created gate bumps `by_await_type` under
/// the gate's `await_type` or `none`. A repeated gate record for the same bd
/// id in one export is skipped and counted under `existing_skipped`; the
/// first record wins, and the repeat's own labels and comments are dropped and
/// counted like any other record's.
pub fn plan_gates(
    gate_records: &[BdIssue],
    candidates: &[DependencyCandidate],
    converted_issues: &BTreeSet<String>,
    state: &StoreState,
) -> GateOutcome {
    let mut outcome = GateOutcome::default();
    let mut seen_gate_ids: BTreeSet<String> = BTreeSet::new();
    for gate in gate_records {
        // A gate record's own labels and comments are dropped whatever
        // happens to the record, including a repeat of a bd id this export
        // already holds.
        outcome.dropped_labels += gate.labels().len();
        outcome.dropped_comments += gate.comments().len();
        if !seen_gate_ids.insert(gate.id.clone()) {
            // A second record for the same bd gate in one export: the first
            // wins and the repeat is skipped.
            outcome.existing_skipped += 1;
            continue;
        }
        let mut gated: BTreeSet<String> = BTreeSet::new();
        for candidate in candidates {
            if !matches!(candidate.dep_type.as_str(), "blocks" | "waits-for") {
                continue;
            }
            if candidate.depends_on_id != gate.id {
                continue;
            }
            if converted_issues.contains(&candidate.issue_id) {
                gated.insert(candidate.issue_id.clone());
            }
        }
        if gated.is_empty() {
            outcome.orphans.push(gate.id.clone());
            continue;
        }
        let reason = gate_reason(gate);
        let closed = gate.str("status").as_deref() == Some("closed");
        let gate_updated_at = gate.str("updated_at").as_deref().and_then(normalise_ts);
        let created_at = gate
            .str("created_at")
            .as_deref()
            .and_then(normalise_ts)
            .unwrap_or_default();
        let updated_at = gate_updated_at
            .clone()
            .unwrap_or_else(|| created_at.clone());
        let checked_at = if closed {
            gate.str("closed_at")
                .as_deref()
                .and_then(normalise_ts)
                .or_else(|| Some(updated_at.clone()))
        } else {
            None
        };
        let created_by = gate.str("created_by");
        let await_type = gate.str("await_type").unwrap_or_else(|| "none".to_string());
        for issue in gated {
            let mut attempt = 0;
            let id = loop {
                let id = gate_id(&gate.id, &issue, attempt);
                match state.gate_ids.get(&id) {
                    Some(existing)
                        if existing.issue == issue
                            && existing.reason.as_deref() == Some(reason.as_str()) =>
                    {
                        outcome.existing_skipped += 1;
                        break None;
                    }
                    Some(_) => attempt += 1,
                    None => break Some(id),
                }
            };
            let Some(id) = id else {
                continue;
            };
            outcome.created += 1;
            *outcome.by_await_type.entry(await_type.clone()).or_insert(0) += 1;
            outcome.gates.push(PlannedGate {
                id,
                issue,
                state: if closed { "passed" } else { "pending" },
                reason: reason.clone(),
                checked_at: checked_at.clone(),
                created_at: created_at.clone(),
                updated_at: updated_at.clone(),
                created_by: created_by.clone(),
            });
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;
    use serde_json::Map;
    use serde_json::Value;

    use crate::convert::edges::ExistingGate;
    use crate::convert::reader::field_text;
    use crate::convert::test_support::*;
    use crate::ids::label_shape_reason;

    // --- gates (contract section 6) ---------------------------------------

    /// A bd record built from typed fields; the `id` field also sets
    /// [`BdIssue::id`], as the export reader does.
    fn gate_issue(fields: &[(&str, serde_json::Value)]) -> BdIssue {
        let map: Map<String, Value> = fields
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect();
        let id = field_text(map.get("id")).unwrap_or_default();
        BdIssue { id, map }
    }

    /// A gate record with its bd id and typed fields.
    fn gate_record(id: &str, fields: &[(&str, serde_json::Value)]) -> BdIssue {
        let mut all: Vec<(&str, serde_json::Value)> =
            vec![("id", serde_json::Value::String(id.to_string()))];
        all.extend(fields.iter().cloned());
        gate_issue(&all)
    }

    #[test]
    fn gate_reason_keeps_the_bd_condition() {
        let issue = gate_issue(&[
            ("id", json!("bd-x1f3")),
            ("title", json!("Review the PR")),
            ("description", json!("Check the diff")),
            ("await_type", json!("gh:pr")),
            ("await_id", json!("42")),
            ("timeout", json!("24h0m0s")),
        ]);
        assert_eq!(
            gate_reason(&issue),
            "Review the PR\n\nCheck the diff\n\nbd gate bd-x1f3: await_type=gh:pr await_id=42 timeout=24h0m0s"
        );
        let no_description = gate_issue(&[
            ("id", json!("bd-g")),
            ("title", json!("T")),
            ("await_type", json!("human")),
        ]);
        assert_eq!(
            gate_reason(&no_description),
            "T\n\nbd gate bd-g: await_type=human"
        );
        let waiters = gate_issue(&[
            ("id", json!("bd-g")),
            ("title", json!("T")),
            ("waiters", json!(["ada", "bob"])),
        ]);
        assert_eq!(gate_reason(&waiters), "T\n\nbd gate bd-g: waiters=ada,bob");
        let untitled = gate_issue(&[("id", json!("bd-g"))]);
        assert_eq!(gate_reason(&untitled), "(untitled)\n\nbd gate bd-g:");
    }

    #[test]
    fn gate_id_is_deterministic_and_shaped() {
        let id = gate_id("bd-g", "bd-x", 0);
        assert_eq!(
            id,
            format!(
                "gate-{}",
                crate::ids::domain_digest_suffix(&["convert-from-bd", "bd-g", "bd-x"], 0, 8)
            )
        );
        assert_eq!(id.len(), 13);
        assert_ne!(id, gate_id("bd-g", "bd-x", 1));
        assert_eq!(label_shape_reason("Gate", &id, "rbd"), None);
    }

    #[test]
    fn a_gate_converts_once_per_gated_issue() {
        // The design spec settles `gates.by_await_type` as the count of rbd
        // gates created in this run, so the two gates below count two; a
        // second dependency on the same gate does not make a third.
        let gate = gate_record(
            "bd-g",
            &[("title", s("Review")), ("await_type", s("human"))],
        );
        let outcome = plan_gates(
            &[gate],
            &[
                blocks("bd-1", "bd-g"),
                blocks("bd-2", "bd-g"),
                dep("bd-2", "bd-g", "waits-for", T2),
            ],
            &id_set(&["bd-1", "bd-2"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.created, 2);
        assert_eq!(outcome.gates.len(), 2);
        let ids: Vec<&str> = outcome.gates.iter().map(|gate| gate.id.as_str()).collect();
        assert!(ids.contains(&gate_id("bd-g", "bd-1", 0).as_str()));
        assert!(ids.contains(&gate_id("bd-g", "bd-2", 0).as_str()));
        assert!(outcome
            .gates
            .iter()
            .all(|gate| gate.issue == "bd-1" || gate.issue == "bd-2"));
        assert_eq!(
            outcome.by_await_type,
            BTreeMap::from([("human".to_string(), 2)])
        );
        assert!(outcome.orphans.is_empty());
        assert_eq!(outcome.existing_skipped, 0);
    }

    #[test]
    fn a_repeated_gate_record_is_skipped_once() {
        let gate = gate_record(
            "bd-g",
            &[("title", s("Review")), ("await_type", s("human"))],
        );
        let outcome = plan_gates(
            &[gate.clone(), gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.created, 1);
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(outcome.gates[0].id, gate_id("bd-g", "bd-1", 0));
        assert_eq!(outcome.existing_skipped, 1);
        assert!(outcome.orphans.is_empty());
    }

    #[test]
    fn a_passed_gate_carries_its_check_time() {
        let closed = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("status", s("closed")),
                ("created_at", s("2026-12-28T18:00:00Z")),
                ("updated_at", s("2026-12-28T18:10:00Z")),
                ("closed_at", s("2026-12-28T18:05:00Z")),
            ],
        );
        let outcome = plan_gates(
            &[closed],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(outcome.gates[0].state, "passed");
        assert_eq!(
            outcome.gates[0].checked_at.as_deref(),
            Some("2026-12-28T18:05:00.000Z")
        );

        // Closed without `closed_at`: the check time falls back to `updated_at`.
        let closed_no_time = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("status", s("closed")),
                ("created_at", s("2026-12-28T18:00:00Z")),
                ("updated_at", s("2026-12-28T18:10:00Z")),
            ],
        );
        let outcome = plan_gates(
            &[closed_no_time],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates[0].state, "passed");
        assert_eq!(
            outcome.gates[0].checked_at.as_deref(),
            Some("2026-12-28T18:10:00.000Z")
        );
        // Closed without `closed_at` and without a usable `updated_at`: the
        // check time falls back to the resolved `updated_at`, which itself
        // falls back to `created_at`.
        let closed_only_created = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("status", s("closed")),
                ("created_at", s("2026-12-28T18:00:00Z")),
            ],
        );
        let outcome = plan_gates(
            &[closed_only_created],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates[0].state, "passed");
        assert_eq!(
            outcome.gates[0].checked_at.as_deref(),
            Some("2026-12-28T18:00:00.000Z")
        );

        let closed_bad_updated = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("status", s("closed")),
                ("created_at", s("2026-12-28T18:00:00Z")),
                ("updated_at", s("not a timestamp")),
            ],
        );
        let outcome = plan_gates(
            &[closed_bad_updated],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates[0].state, "passed");
        assert_eq!(
            outcome.gates[0].checked_at.as_deref(),
            Some("2026-12-28T18:00:00.000Z")
        );
        let open = gate_record("bd-g", &[("title", s("T")), ("status", s("open"))]);
        let outcome = plan_gates(
            &[open],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates[0].state, "pending");
        assert_eq!(outcome.gates[0].checked_at, None);
    }

    #[test]
    fn an_orphan_gate_is_skipped_and_reported() {
        let gate = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("await_type", s("human")),
                ("labels", json!(["a", "b"])),
                ("comments", json!([{"id": "c1", "text": "hi"}])),
            ],
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-other")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert!(outcome.gates.is_empty());
        assert_eq!(outcome.created, 0);
        assert_eq!(outcome.orphans, vec!["bd-g".to_string()]);
        assert!(outcome.by_await_type.is_empty());
        // A gate record's labels and comments are dropped and counted whether
        // or not the gate converts.
        assert_eq!(outcome.dropped_labels, 2);
        assert_eq!(outcome.dropped_comments, 1);
    }

    #[test]
    fn a_gate_on_a_skipped_or_wisp_issue_is_orphan() {
        let gate = gate_record("bd-g", &[("title", s("T")), ("await_type", s("human"))]);
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-skip", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert!(outcome.gates.is_empty());
        assert_eq!(outcome.orphans, vec!["bd-g".to_string()]);
    }

    #[test]
    fn an_existing_gate_from_an_earlier_run_is_skipped() {
        let gate = gate_record(
            "bd-g",
            &[("title", s("Review")), ("await_type", s("human"))],
        );
        let mut state = StoreState::default();
        state.gate_ids.insert(
            gate_id("bd-g", "bd-1", 0),
            ExistingGate {
                issue: "bd-1".to_string(),
                reason: Some("Review\n\nbd gate bd-g: await_type=human".to_string()),
            },
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &state,
        );
        assert_eq!(outcome.existing_skipped, 1);
        assert_eq!(outcome.created, 0);
        assert!(outcome.gates.is_empty());
        assert!(outcome.by_await_type.is_empty());
    }

    #[test]
    fn a_colliding_gate_id_retries() {
        let gate = gate_record(
            "bd-g",
            &[("title", s("Review")), ("await_type", s("human"))],
        );
        let mut state = StoreState::default();
        state.gate_ids.insert(
            gate_id("bd-g", "bd-1", 0),
            ExistingGate {
                issue: "bd-other".to_string(),
                reason: Some("someone else's gate".to_string()),
            },
        );
        let outcome = plan_gates(
            std::slice::from_ref(&gate),
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &state,
        );
        assert_eq!(outcome.created, 1);
        assert_eq!(outcome.existing_skipped, 0);
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(outcome.gates[0].id, gate_id("bd-g", "bd-1", 1));

        // A different gate on the same issue (another reason) is a collision
        // too: the derived id belongs to that gate, not to this pair.
        let mut state = StoreState::default();
        state.gate_ids.insert(
            gate_id("bd-g", "bd-1", 0),
            ExistingGate {
                issue: "bd-1".to_string(),
                reason: Some("a hand-made gate".to_string()),
            },
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &state,
        );
        assert_eq!(outcome.created, 1);
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(outcome.gates[0].id, gate_id("bd-g", "bd-1", 1));
    }

    #[test]
    fn gate_labels_and_comments_are_dropped_and_counted() {
        let gate = gate_record(
            "bd-g",
            &[
                ("title", s("Review")),
                ("await_type", s("human")),
                ("labels", json!(["a", "b"])),
                ("comments", json!([{"id": "c1", "text": "hi"}])),
            ],
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.dropped_labels, 2);
        assert_eq!(outcome.dropped_comments, 1);
        assert_eq!(outcome.created, 1);
    }

    #[test]
    fn gates_by_await_type_uses_none_for_a_bare_gate() {
        let gate = gate_record("bd-g", &[("issue_type", s("gate")), ("title", s("T"))]);
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(
            outcome.by_await_type,
            BTreeMap::from([("none".to_string(), 1)])
        );
    }

    #[test]
    fn gate_timestamps_come_from_the_gate() {
        let gate = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("created_at", s("2026-12-28T18:00:00Z")),
                ("created_by", s("ada")),
            ],
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        let planned = &outcome.gates[0];
        assert_eq!(planned.created_at, "2026-12-28T18:00:00.000Z");
        assert_eq!(planned.updated_at, "2026-12-28T18:00:00.000Z");
        assert_eq!(planned.created_by.as_deref(), Some("ada"));

        let gate = gate_record(
            "bd-g",
            &[
                ("title", s("T")),
                ("created_at", s("2026-12-28T18:00:00Z")),
                ("updated_at", s("2026-12-28T18:30:00Z")),
            ],
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        let planned = &outcome.gates[0];
        assert_eq!(planned.created_at, "2026-12-28T18:00:00.000Z");
        assert_eq!(planned.updated_at, "2026-12-28T18:30:00.000Z");
        assert_eq!(planned.created_by, None);
    }

    #[test]
    fn the_reason_text_is_always_set() {
        let untitled = gate_record("bd-g1", &[]);
        let titled = gate_record("bd-g2", &[("title", s("Review"))]);
        let outcome = plan_gates(
            &[untitled, titled],
            &[blocks("bd-1", "bd-g1"), blocks("bd-2", "bd-g2")],
            &id_set(&["bd-1", "bd-2"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.gates.len(), 2);
        let reasons: BTreeMap<&str, &str> = outcome
            .gates
            .iter()
            .map(|gate| (gate.issue.as_str(), gate.reason.as_str()))
            .collect();
        assert_eq!(reasons["bd-1"], "(untitled)\n\nbd gate bd-g1:");
        assert_eq!(reasons["bd-2"], "Review\n\nbd gate bd-g2:");
    }
}
