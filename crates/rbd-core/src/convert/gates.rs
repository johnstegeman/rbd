// --- gates (contract section 6) ---------------------------------------------

use std::collections::{BTreeMap, BTreeSet};

use crate::gates::{validate_fields, GateFields};
use crate::ids::{domain_digest_suffix, SHORT_ID_LEN};

use super::edges::{DependencyCandidate, StoreState};
use super::mapping::{normalise_ts, title_of};
use super::markers::escape_marker_lines;
use super::metadata::convert_metadata;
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
/// `timeout` and `waiters` (comma-joined). Nothing of the bd gate is lost: the
/// `timeout` keeps the shape the export carries it in, a string as its text
/// and an integer as its decimal digits (see [`timeout_text`]).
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
    if let Some(timeout) = timeout_text(issue) {
        condition.push_str(&format!(" timeout={timeout}"));
    }
    let waiters = string_items(issue.raw("waiters"));
    if !waiters.is_empty() {
        condition.push_str(&format!(" waiters={}", waiters.join(",")));
    }
    paragraphs.push(condition);
    paragraphs.join("\n\n")
}

/// The bd gate's `timeout` as the reason prints it: a JSON string prints as
/// its text, a JSON number as its decimal digits (bd exports Go's
/// `time.Duration` as a number of nanoseconds, e.g. `1800000000000`). An
/// empty string and any other JSON type are omitted.
fn timeout_text(issue: &BdIssue) -> Option<String> {
    match issue.timeout_raw()? {
        serde_json::Value::String(text) if !text.is_empty() => Some(text.clone()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Convert a bd gate's raw `timeout` to rbd's canonical duration form, or
/// `None` when it cannot be typed (the gate degrades to a human gate).
///
/// Accepts the two shapes a bd export carries: an integer number of
/// nanoseconds (Go's `time.Duration` with no custom marshaller) or a Go
/// duration string (`"1h"`, `"24h0m0s"`, `"90m"`). The value must be a
/// whole number of seconds, strictly positive, and is rendered with units
/// `d`, `h`, `m` and `s`, largest first, zero parts omitted (`1d` = 24h:
/// `1800000000000` ns -> `30m`, `"24h0m0s"` -> `1d`, `"90m"` -> `1h30m`).
///
/// The Go duration reader behind this is deliberate duplication, not a second
/// gate duration grammar: Go durations (`ns`, `us`, `µs`, `ms`, with compound
/// strings like `24h0m0s`) and the `d`/`h`/`m`/`s` form `gates::parse_duration`
/// reads are different languages. This converts only the export's text; the
/// written `timeout` is still checked by `gates::validate_fields`.
pub fn convert_timeout(value: Option<&serde_json::Value>) -> Option<String> {
    const NANOS_PER_SECOND: u128 = 1_000_000_000;
    let nanos: u128 = match value? {
        serde_json::Value::Number(number) => {
            let signed = number
                .as_i64()
                .map(i128::from)
                .or_else(|| number.as_u64().map(i128::from))?;
            if signed <= 0 {
                return None;
            }
            signed as u128
        }
        serde_json::Value::String(text) => parse_go_duration(text)?,
        _ => return None,
    };
    if !nanos.is_multiple_of(NANOS_PER_SECOND) {
        return None;
    }
    let seconds = nanos / NANOS_PER_SECOND;
    let mut out = String::new();
    for (part, unit) in [
        (seconds / 86_400, 'd'),
        ((seconds % 86_400) / 3_600, 'h'),
        ((seconds % 3_600) / 60, 'm'),
        (seconds % 60, 's'),
    ] {
        if part > 0 {
            out.push_str(&format!("{part}{unit}"));
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Sum a Go duration string (`"24h0m0s"`, `"90m"`) into nanoseconds.
///
/// One or more `<digits><unit>` segments back to back, no separators, with
/// units `ns`, `us`, `µs`, `μs`, `ms`, `s`, `m` and `h` (longest match first;
/// Go accepts both micro signs, U+00B5 and U+03BC).
/// `None` for anything else, including decimal or signed forms.
fn parse_go_duration(text: &str) -> Option<u128> {
    if text.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut total: u128 = 0;
    while index < bytes.len() {
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == start {
            return None;
        }
        let digits: u128 = text[start..index].parse().ok()?;
        let rest = &text[index..];
        let (unit_nanos, consumed) = if rest.starts_with("ns") {
            (1u128, 2)
        } else if rest.starts_with("us") {
            (1_000u128, 2)
        } else if rest.starts_with("\u{b5}s") {
            (1_000u128, "\u{b5}s".len())
        } else if rest.starts_with("\u{3bc}s") {
            (1_000u128, "\u{3bc}s".len())
        } else if rest.starts_with("ms") {
            (1_000_000u128, 2)
        } else if rest.starts_with('s') {
            (1_000_000_000u128, 1)
        } else if rest.starts_with('m') {
            (60_000_000_000u128, 1)
        } else if rest.starts_with('h') {
            (3_600_000_000_000u128, 1)
        } else {
            return None;
        };
        index += consumed;
        total = total.checked_add(digits.checked_mul(unit_nanos)?)?;
    }
    Some(total)
}

/// Translate a bd gate record's `await_type` into the rbd gate fields to
/// create, or `None` when the gate degrades to a human gate.
///
/// `human` (or no `await_type`) is a plain human gate; `timer` takes its
/// `timeout` from [`convert_timeout`]; `gh:run` and `gh:pr` take their
/// `await_id` from the record. Any other `await_type`, or whatever
/// [`validate_fields`] refuses (a timer with no usable timeout, a gh gate
/// with no usable `await_id`), is `None`: the caller writes a human gate
/// with the full condition in its reason and counts the gate as degraded.
pub fn translate_gate(issue: &BdIssue) -> Option<GateFields> {
    let fields = match issue.str("await_type").as_deref() {
        None | Some("human") => GateFields::human(),
        Some("timer") => GateFields {
            type_: "timer".to_string(),
            timeout: convert_timeout(issue.timeout_raw()),
            await_id: None,
        },
        Some(kind @ ("gh:run" | "gh:pr")) => GateFields {
            type_: kind.to_string(),
            timeout: None,
            await_id: issue.await_id(),
        },
        Some(_) => return None,
    };
    validate_fields(&fields).ok()?;
    Some(fields)
}

/// One rbd Gate the conversion will create (contract section 6): the derived
/// id, the converted issue it holds, its state, the typed gate fields and
/// metadata, the reason text, and the timestamps and actor taken from the bd
/// gate record.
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
    /// The typed gate fields written on the Gate note: the type, and the
    /// `timeout` or `await_id` the type carries (a degraded gate is
    /// [`GateFields::human`]).
    pub fields: GateFields,
    /// The gate record's converted metadata, copied to every created gate.
    pub metadata: BTreeMap<String, String>,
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
    /// The created gates counted by the rbd type written on the Gate note
    /// (`gates.by_rbd_type`): `human`, `timer`, `gh:run` or `gh:pr`.
    pub by_rbd_type: BTreeMap<String, usize>,
    /// Created gates whose type degraded to `human` (`gates.degraded`).
    pub degraded: usize,
    /// Labels on gate records, dropped and counted (`dropped.labels`).
    pub dropped_labels: usize,
    /// Comments on gate records, dropped and counted (`dropped.comments`).
    pub dropped_comments: usize,
    /// Metadata keys dropped from gate records, counted by key name
    /// (`dropped.metadata_keys`): an invalid entry once per record, and every
    /// key of a record that creates no gate (a repeat or an orphan).
    pub dropped_metadata_keys: BTreeMap<String, usize>,
    /// Gate records whose reason text had body marker lines escaped
    /// (`notes.heading_escaped`, contract section 4): counted once per record
    /// however many gates it creates, and never for a record that creates no
    /// gate.
    pub heading_escaped: usize,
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
/// the gate's `await_type` or `none`, `by_rbd_type` under the rbd type it is
/// written as, and `degraded` when its type had to become `human`. The gate
/// record's metadata is converted once per record considered, and a record
/// that creates no gate has every key counted as dropped. A repeated gate
/// record for the same bd id in one export is skipped and counted under
/// `existing_skipped`; the first record wins, and the repeat's own labels,
/// comments and metadata are dropped and counted like any other record's.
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
        // already holds. Its metadata is converted once per record considered:
        // invalid entries are counted here, and a record that creates no gate
        // (a repeat or an orphan) has every kept key counted below.
        outcome.dropped_labels += gate.labels().len();
        outcome.dropped_comments += gate.comments().len();
        let metadata = convert_metadata(gate.metadata(), None, &mut outcome.dropped_metadata_keys);
        if !seen_gate_ids.insert(gate.id.clone()) {
            // A second record for the same bd gate in one export: the first
            // wins and the repeat is skipped.
            count_metadata_dropped(&mut outcome.dropped_metadata_keys, &metadata);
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
            count_metadata_dropped(&mut outcome.dropped_metadata_keys, &metadata);
            outcome.orphans.push(gate.id.clone());
            continue;
        }
        // The reason is a body text the conversion writes, so its marker
        // lines are escaped before it is compared with an existing gate's
        // reason: a re-run finds the gate it wrote.
        let (reason, escaped_lines) = escape_marker_lines(&gate_reason(gate));
        let reason_escaped = escaped_lines > 0;
        let mut escaped_counted = false;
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
        let (fields, degraded) = match translate_gate(gate) {
            Some(fields) => (fields, false),
            None => (GateFields::human(), true),
        };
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
            *outcome.by_rbd_type.entry(fields.type_.clone()).or_insert(0) += 1;
            if degraded {
                outcome.degraded += 1;
            }
            if reason_escaped && !escaped_counted {
                escaped_counted = true;
                outcome.heading_escaped += 1;
            }
            outcome.gates.push(PlannedGate {
                id,
                issue,
                state: if closed { "passed" } else { "pending" },
                reason: reason.clone(),
                fields: fields.clone(),
                metadata: metadata.clone(),
                checked_at: checked_at.clone(),
                created_at: created_at.clone(),
                updated_at: updated_at.clone(),
                created_by: created_by.clone(),
            });
        }
    }
    outcome
}

/// Count every kept key of a converted gate metadata map as dropped: the
/// record creates no gate, so nothing carries the map.
fn count_metadata_dropped(
    dropped: &mut BTreeMap<String, usize>,
    metadata: &BTreeMap<String, String>,
) {
    for key in metadata.keys() {
        *dropped.entry(key.clone()).or_insert(0) += 1;
    }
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
    fn gate_reason_prints_an_integer_timeout_as_its_digits() {
        // bd exports Go's `time.Duration` as an integer number of nanoseconds:
        // the reason keeps the value as the export carries it, in the
        // `timeout` position after `await_id` and before `waiters`.
        let issue = gate_issue(&[
            ("id", json!("bd-x1f3")),
            ("title", json!("Review the PR")),
            ("await_type", json!("gh:pr")),
            ("await_id", json!("42")),
            ("timeout", json!(1800000000000i64)),
            ("waiters", json!(["ada", "bob"])),
        ]);
        assert_eq!(
            gate_reason(&issue),
            "Review the PR\n\nbd gate bd-x1f3: await_type=gh:pr await_id=42 timeout=1800000000000 waiters=ada,bob"
        );
        let timer = gate_issue(&[
            ("id", json!("bd-gt02")),
            ("title", json!("Nanosecond timer gate")),
            ("await_type", json!("timer")),
            ("timeout", json!(1800000000000i64)),
        ]);
        assert_eq!(
            gate_reason(&timer),
            "Nanosecond timer gate\n\nbd gate bd-gt02: await_type=timer timeout=1800000000000"
        );
        // An empty string and a non-text, non-number timeout stay omitted.
        let empty = gate_issue(&[
            ("id", json!("bd-g")),
            ("title", json!("T")),
            ("timeout", json!("")),
        ]);
        assert_eq!(gate_reason(&empty), "T\n\nbd gate bd-g:");
        let flag = gate_issue(&[
            ("id", json!("bd-g")),
            ("title", json!("T")),
            ("timeout", json!(true)),
        ]);
        assert_eq!(gate_reason(&flag), "T\n\nbd gate bd-g:");
    }

    #[test]
    fn a_degraded_gate_keeps_its_fractional_integer_timeout_in_the_reason() {
        let gate = gate_record(
            "bd-gt11",
            &[
                ("title", s("Fractional timer gate")),
                ("await_type", s("timer")),
                ("timeout", json!(1500000000i64)),
            ],
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-gt11")],
            &id_set(&["bd-1"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.created, 1);
        assert_eq!(outcome.degraded, 1, "{outcome:?}");
        let planned = &outcome.gates[0];
        assert_eq!(planned.fields, GateFields::human());
        assert_eq!(
            planned.reason,
            "Fractional timer gate\n\nbd gate bd-gt11: await_type=timer timeout=1500000000"
        );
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

    #[test]
    fn timeout_conversion_takes_whole_seconds_in_canonical_form() {
        assert_eq!(
            convert_timeout(Some(&json!(1800000000000i64))),
            Some("30m".to_string())
        );
        assert_eq!(
            convert_timeout(Some(&json!(86400000000000i64))),
            Some("1d".to_string())
        );
        assert_eq!(convert_timeout(Some(&s("24h0m0s"))), Some("1d".to_string()));
        assert_eq!(convert_timeout(Some(&s("90m"))), Some("1h30m".to_string()));
        assert_eq!(convert_timeout(Some(&s("30s"))), Some("30s".to_string()));
        assert_eq!(
            convert_timeout(Some(&s("1h30m10s"))),
            Some("1h30m10s".to_string())
        );
        assert_eq!(convert_timeout(Some(&s("48h"))), Some("2d".to_string()));
        assert_eq!(convert_timeout(Some(&s("2d"))), None);
        assert_eq!(convert_timeout(Some(&s("0s"))), None);
        assert_eq!(convert_timeout(Some(&s("500ms"))), None);
        assert_eq!(convert_timeout(Some(&s("1us"))), None);
        // A micro-second suffixed duration is parsed with either micro sign
        // Go accepts, so a whole-second multiple of µs/μs converts.
        assert_eq!(
            convert_timeout(Some(&s("1000000\u{b5}s"))),
            Some("1s".to_string())
        );
        assert_eq!(
            convert_timeout(Some(&s("1000000\u{3bc}s"))),
            Some("1s".to_string())
        );
        assert_eq!(convert_timeout(Some(&s("1.5s"))), None);
        assert_eq!(convert_timeout(Some(&s("bogus"))), None);
        assert_eq!(convert_timeout(Some(&s(""))), None);
        assert_eq!(convert_timeout(Some(&s("30"))), None);
        assert_eq!(convert_timeout(Some(&json!(0))), None);
        assert_eq!(convert_timeout(Some(&json!(-1000000000))), None);
        assert_eq!(convert_timeout(Some(&json!(1500000000))), None);
        assert_eq!(convert_timeout(Some(&json!(1.5))), None);
        assert_eq!(convert_timeout(Some(&json!(true))), None);
        assert_eq!(convert_timeout(None), None);
    }

    #[test]
    fn translate_gate_maps_the_await_types_and_degrades_the_rest() {
        let human = gate_record("bd-g", &[("await_type", s("human"))]);
        assert_eq!(translate_gate(&human), Some(GateFields::human()));
        let absent = gate_record("bd-g", &[("title", s("T"))]);
        assert_eq!(translate_gate(&absent), Some(GateFields::human()));

        let timer = gate_record("bd-g", &[("await_type", s("timer")), ("timeout", s("90m"))]);
        assert_eq!(
            translate_gate(&timer),
            Some(GateFields {
                type_: "timer".to_string(),
                timeout: Some("1h30m".to_string()),
                await_id: None,
            })
        );
        let timer_nanos = gate_record(
            "bd-g",
            &[
                ("await_type", s("timer")),
                ("timeout", json!(1800000000000i64)),
            ],
        );
        assert_eq!(
            translate_gate(&timer_nanos)
                .and_then(|fields| fields.timeout)
                .as_deref(),
            Some("30m")
        );
        // Missing, sub-second, fractional and unparseable timeouts degrade.
        for timeout in [
            None,
            Some(s("500ms")),
            Some(s("1.5s")),
            Some(s("bogus")),
            Some(json!(1500000000)),
            Some(json!(0)),
        ] {
            let mut fields: Vec<(&str, serde_json::Value)> = vec![("await_type", s("timer"))];
            if let Some(timeout) = timeout {
                fields.push(("timeout", timeout));
            }
            assert_eq!(
                translate_gate(&gate_record("bd-g", &fields)),
                None,
                "{fields:?}"
            );
        }

        let pr = gate_record(
            "bd-g",
            &[("await_type", s("gh:pr")), ("await_id", s("123"))],
        );
        assert_eq!(
            translate_gate(&pr),
            Some(GateFields {
                type_: "gh:pr".to_string(),
                timeout: None,
                await_id: Some("123".to_string()),
            })
        );
        let run = gate_record(
            "bd-g",
            &[("await_type", s("gh:run")), ("await_id", s("run-1"))],
        );
        assert_eq!(
            translate_gate(&run),
            Some(GateFields {
                type_: "gh:run".to_string(),
                timeout: None,
                await_id: Some("run-1".to_string()),
            })
        );
        // A gh gate with no await_id, one over 256 bytes and one with a
        // control character all degrade.
        let pr_without = gate_record("bd-g", &[("await_type", s("gh:pr"))]);
        assert_eq!(translate_gate(&pr_without), None);
        let long = gate_record(
            "bd-g",
            &[
                ("await_type", s("gh:pr")),
                ("await_id", s(&"x".repeat(257))),
            ],
        );
        assert_eq!(translate_gate(&long), None);
        let control = gate_record(
            "bd-g",
            &[("await_type", s("gh:run")), ("await_id", s("a\nb"))],
        );
        assert_eq!(translate_gate(&control), None);

        // Any other await_type degrades to a human gate.
        let bead = gate_record("bd-g", &[("await_type", s("bead")), ("await_id", s("x"))]);
        assert_eq!(translate_gate(&bead), None);
        let mail = gate_record(
            "bd-g",
            &[("await_type", s("mail")), ("await_id", s("msg-1"))],
        );
        assert_eq!(translate_gate(&mail), None);
    }

    #[test]
    fn plan_gates_counts_degraded_gates_and_by_rbd_type() {
        let timer = gate_record(
            "bd-gt",
            &[
                ("title", s("Timer")),
                ("await_type", s("timer")),
                ("timeout", s("30m")),
            ],
        );
        let pr = gate_record("bd-gp", &[("title", s("PR")), ("await_type", s("gh:pr"))]);
        let human = gate_record(
            "bd-gh",
            &[("title", s("Human")), ("await_type", s("human"))],
        );
        let orphan = gate_record(
            "bd-go",
            &[
                ("title", s("Orphan")),
                ("await_type", s("timer")),
                ("timeout", s("30m")),
            ],
        );
        let outcome = plan_gates(
            &[timer, pr, human, orphan],
            &[
                blocks("bd-a", "bd-gt"),
                blocks("bd-b", "bd-gp"),
                blocks("bd-c", "bd-gh"),
                blocks("bd-d", "bd-go"),
            ],
            &id_set(&["bd-a", "bd-b", "bd-c"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.created, 3);
        assert_eq!(
            outcome.by_rbd_type,
            BTreeMap::from([("human".to_string(), 2), ("timer".to_string(), 1)])
        );
        assert_eq!(outcome.degraded, 1);
        assert_eq!(
            outcome.by_await_type,
            BTreeMap::from([
                ("gh:pr".to_string(), 1),
                ("human".to_string(), 1),
                ("timer".to_string(), 1),
            ])
        );
        let planned_timer = outcome
            .gates
            .iter()
            .find(|gate| gate.issue == "bd-a")
            .expect("the timer gate");
        assert_eq!(planned_timer.fields.type_, "timer");
        assert_eq!(planned_timer.fields.timeout.as_deref(), Some("30m"));
        assert_eq!(planned_timer.fields.await_id, None);
        let degraded = outcome
            .gates
            .iter()
            .find(|gate| gate.issue == "bd-b")
            .expect("the degraded gate");
        assert_eq!(degraded.fields, GateFields::human());
        assert!(
            degraded.reason.contains("await_type=gh:pr"),
            "{}",
            degraded.reason
        );
    }

    #[test]
    fn gate_metadata_is_copied_and_counted_once_per_record() {
        let gate = gate_record(
            "bd-g",
            &[
                ("title", s("Review")),
                ("await_type", s("human")),
                ("metadata", json!({"a": "1", "bad key": "2"})),
            ],
        );
        // Two gated issues: the record creates two gates, each carrying the
        // converted metadata, while its dropped keys are counted once for the
        // record (plus the repeat record's copy below).
        let outcome = plan_gates(
            &[gate.clone(), gate],
            &[blocks("bd-1", "bd-g"), blocks("bd-2", "bd-g")],
            &id_set(&["bd-1", "bd-2"]),
            &StoreState::default(),
        );
        assert_eq!(outcome.created, 2);
        for created in &outcome.gates {
            assert_eq!(
                created.metadata,
                BTreeMap::from([("a".to_string(), "1".to_string())]),
                "{}",
                created.issue
            );
        }
        // The invalid key is counted for both records considered; the repeat
        // record's kept key goes nowhere and is counted as dropped too.
        assert_eq!(
            outcome.dropped_metadata_keys,
            BTreeMap::from([("a".to_string(), 1), ("bad key".to_string(), 2)])
        );
    }

    #[test]
    fn an_orphan_gate_counts_all_its_metadata_keys_as_dropped() {
        let gate = gate_record(
            "bd-g",
            &[
                ("title", s("Review")),
                ("await_type", s("human")),
                ("metadata", json!({"a": "1", "bad key": "2"})),
            ],
        );
        let outcome = plan_gates(
            &[gate],
            &[blocks("bd-1", "bd-g")],
            &id_set(&["bd-skip"]),
            &StoreState::default(),
        );
        assert!(outcome.gates.is_empty());
        assert_eq!(outcome.orphans, vec!["bd-g".to_string()]);
        assert_eq!(
            outcome.dropped_metadata_keys,
            BTreeMap::from([("a".to_string(), 1), ("bad key".to_string(), 1)])
        );
    }
}
