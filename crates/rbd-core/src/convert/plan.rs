// --- comments, wisps, memories, preflight and the plan -----------------------

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use crate::body::escape_body_text;
use crate::ids::{
    domain_digest_suffix, hash_length, report_prefix, PADDED_BASE36_LEN, SHORT_ID_LEN,
};
use crate::issues::DEFAULT_PRIORITY;
use crate::memories::{derive_key, is_valid_key, truncate_key, MAX_MEMORY_BYTES, SUFFIX_BASE_LEN};

use super::edges::{
    plan_edges, DependencyCandidate, EdgeCounts, EdgeOutcome, PlannedEdge, StoreState,
};
use super::gates::{plan_gates, GateOutcome, PlannedGate};
use super::ids::{plan_ids, IdOutcome};
use super::mapping::{
    classify, dropped_fields, is_template_molecule, map_status, map_type, normalise_labels,
    normalise_ts, parse_priority, title_of, Class,
};
use super::metadata::convert_metadata;
use super::reader::{BdIssue, Record, CONVERSION_TAG};

/// The derived rbd Comment id for one bd comment: `cmt-` plus the last
/// [`SHORT_ID_LEN`] characters of the SHA-256 digest of
/// ([`CONVERSION_TAG`], the issue id, the bd comment id), with `attempt`
/// hashed in for a collision retry. Deterministic, so a re-run derives the
/// same id and finds the comment it made.
pub fn comment_id(issue_id: &str, bd_comment_id: &str, attempt: u32) -> String {
    format!(
        "cmt-{}",
        domain_digest_suffix(
            &[CONVERSION_TAG, issue_id, bd_comment_id],
            attempt,
            SHORT_ID_LEN
        )
    )
}

/// The minted rbd Wisp id for one bd ephemeral issue: `<prefix>-w-<hash>`,
/// the hash cut from the SHA-256 digest of ([`CONVERSION_TAG`], the bd id) at
/// `length` characters (the length `create` would use for a new wisp). The
/// bd id is kept as the label `bd-id:<id>` so a re-run finds the wisp even if
/// the hash length grew. A `length` past the padded digest's width repeats the
/// same digest, so a collision search must stop at [`max_wisp_hash_len`].
pub fn wisp_id(prefix: &str, bd_id: &str, length: usize) -> String {
    format!(
        "{prefix}-w-{}",
        domain_digest_suffix(&[CONVERSION_TAG, bd_id], 0, length)
    )
}

/// The longest hash a converted wisp id can use for `prefix`: the padded
/// digest's width ([`PADDED_BASE36_LEN`], past which [`wisp_id`] repeats the
/// same digest) and the room left inside [`crate::ids::MAX_ID_LEN`] beside `<prefix>-w-`,
/// whichever is smaller. A collision search beyond it cannot find a new id.
fn max_wisp_hash_len(prefix: &str) -> usize {
    crate::ids::max_hash_len(prefix, "w-").min(PADDED_BASE36_LEN)
}

/// Escape the body marker lines of one planned body text (contract section
/// 4): `None` stays absent, and the flag says whether any line was changed.
/// The escape is [`escape_body_text`], the one function every body write
/// goes through (ADR 0023).
fn escape_body(text: Option<String>) -> (Option<String>, bool) {
    let Some(text) = text else {
        return (None, false);
    };
    let escaped = escape_body_text(&text);
    let changed = escaped != text;
    (Some(escaped), changed)
}

/// The note label a converted Issue writes as [`PlannedNote::label`]: the
/// Cypher node label and the report's note kind.
const ISSUE_LABEL: &str = "Issue";
/// The note label a converted bd ephemeral record writes: a wisp, which
/// carries no metadata (rbd has none on a wisp).
const WISP_LABEL: &str = "Wisp";

/// One Issue or Wisp note the conversion will create (contract sections 4 and
/// 7): every property the note carries, with timestamps in rbd's stored form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedNote {
    /// The relate label: `Issue` or `Wisp`.
    pub label: &'static str,
    /// The note name: the mapped Issue id for an Issue, the [`wisp_id`] for a
    /// Wisp.
    pub id: String,
    /// The title; `(untitled)` when bd's was empty or blank.
    pub title: String,
    /// The rbd status after the status table and template handling.
    pub status: String,
    /// The priority, 0 to 4.
    pub priority: i64,
    /// The rbd type (`task`, `bug`, `feature`, `epic`, `chore`, `decision`,
    /// `spike`, `story` or `molecule`).
    pub type_: String,
    /// The assignee, when bd had one.
    pub assignee: Option<String>,
    /// The labels, sorted and deduplicated, including the ones the conversion
    /// adds (`bd-type:`, `pinned`, `template`, `bd-id:`).
    pub labels: Vec<String>,
    /// The bd `created_at` in rbd's stored timestamp form.
    pub created_at: String,
    /// The bd `updated_at`, falling back to `created_at`.
    pub updated_at: String,
    /// The bd `created_by`, when it had one.
    pub created_by: Option<String>,
    /// The bd `closed_at` (for a closed record, falling back to `updated_at`).
    pub closed_at: Option<String>,
    /// The bd `close_reason`.
    pub close_reason: Option<String>,
    /// The claimant for an `in_progress` issue: the assignee.
    pub claimed_by: Option<String>,
    /// When the issue was claimed: `started_at`, else `updated_at`.
    pub claimed_at: Option<String>,
    /// The bd `external_ref`.
    pub external_ref: Option<String>,
    /// The bd `description` body.
    pub description: Option<String>,
    /// The bd `design` body.
    pub design: Option<String>,
    /// The bd `acceptance_criteria` body.
    pub acceptance: Option<String>,
    /// The bd `notes` body.
    pub notes: Option<String>,
    /// The flat metadata map of the note (ADR 0016), empty when bd had none.
    pub metadata: BTreeMap<String, String>,
}

/// One rbd Comment the conversion will create (contract section 8): a bd
/// comment on a converted Issue, with its derived id and its `ON` edge target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedComment {
    /// The derived comment id from [`comment_id`].
    pub id: String,
    /// The converted issue the comment is on.
    pub issue: String,
    /// The bd author, or `unknown` when bd had none.
    pub author: String,
    /// The bd `created_at` (the issue's when the comment has none), in rbd's
    /// stored timestamp form.
    pub created_at: String,
    /// The comment text, as bd had it.
    pub text: String,
}

/// One rbd Memory the conversion will create (contract section 8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedMemory {
    /// The memory key, kept or derived.
    pub key: String,
    /// The memory text.
    pub text: String,
}

/// A preflight problem: one record that cannot convert (contract section 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// The problem code: `bad_id`, `duplicate_id`, `bad_priority`,
    /// `bad_timestamp` or `bad_text`.
    pub code: &'static str,
    /// The id of the record that cannot convert (the bd memory key for a
    /// memory line).
    pub id: String,
    /// What is wrong, in words the user can act on.
    pub detail: String,
}

/// An existing memory with a different text under the same key: skipped and
/// listed under `conflicts` (contract section 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryConflict {
    /// The memory key the conflict is on.
    pub key: String,
    /// Why the memory was skipped.
    pub detail: String,
}

/// One memory whose key was derived from its text, listed under
/// `notes.memory_key_changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryKeyChange {
    /// The bd key, which is not a valid rbd key.
    pub old: String,
    /// The key the conversion uses instead.
    pub new: String,
}

/// The `source` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SourceReport {
    /// `bd_export` when `bd export` was run, `file` for `--from`; the caller
    /// sets it.
    pub kind: String,
    /// The number of records read from the export.
    pub records: usize,
    /// The sorted set of id prefixes seen on Issue-classified records.
    pub prefixes: Vec<String>,
}

/// The `created` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CreatedReport {
    /// Issues created.
    pub issues: usize,
    /// Wisps created.
    pub wisps: usize,
    /// Gates created.
    pub gates: usize,
    /// Comments created.
    pub comments: usize,
    /// Memories created.
    pub memories: usize,
    /// Molecule roots created (Issue notes of type `molecule`).
    pub molecules: usize,
    /// Created Issue notes that are direct `PARENT_OF` children of a converted
    /// molecule root.
    pub molecule_steps: usize,
    /// Edges created, by label.
    pub edges: EdgeCounts,
}

/// The `existing_skipped` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ExistingSkippedReport {
    /// Issues the store already held.
    pub issues: usize,
    /// Wisps the store already held (found by their `bd-id:` label).
    pub wisps: usize,
    /// Gates an earlier run already converted.
    pub gates: usize,
    /// Comments the store already held.
    pub comments: usize,
    /// Memories the store already held with the same text.
    pub memories: usize,
    /// Edges the store already held.
    pub edges: usize,
}

/// The `skipped.infra` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct InfraSkipped {
    /// Infra beads skipped in total.
    pub total: usize,
    /// Infra beads skipped, by kind.
    pub by_type: BTreeMap<String, usize>,
}

/// The `skipped` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SkippedReport {
    /// Infra beads, skipped with the per-type counts.
    pub infra: InfraSkipped,
    /// Bd gate ids with no converted gated issue, sorted by id.
    pub orphan_gates: Vec<String>,
    /// Records whose `_type` is an issue kind the conversion does not know.
    pub unknown_type: usize,
}

/// The `gates` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GatesReport {
    /// Created gates, counted by the bd gate's `await_type` (`none` for a bare
    /// gate).
    pub by_await_type: BTreeMap<String, usize>,
    /// Created gates, counted by the rbd gate type written on the note
    /// (`human`, `timer`, `gh:run`, `gh:pr`).
    pub by_rbd_type: BTreeMap<String, usize>,
    /// Created gates whose type degraded to `human`.
    pub degraded: usize,
}

/// The `dropped.edges` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DroppedEdges {
    /// Edges with an endpoint that is not a converted issue.
    pub dangling: usize,
    /// Edges touching a wisp.
    pub wisp: usize,
    /// Identity edges (`authored-by`, `assigned-to`, `approved-by`, `attests`).
    pub identity: usize,
    /// Self edges.
    #[serde(rename = "self")]
    pub self_edge: usize,
    /// Edges that collapse onto one already kept.
    pub duplicate: usize,
}

/// The `dropped` block of the conversion report (contract section 8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DroppedReport {
    /// Dropped edges, by reason.
    pub edges: DroppedEdges,
    /// Dropped fields, counted by name.
    pub fields: BTreeMap<String, usize>,
    /// Labels rbd would refuse (blank ones).
    pub labels: usize,
    /// Comments dropped (empty texts, or on records that do not carry them).
    pub comments: usize,
    /// Dropped metadata keys, counted by key name.
    pub metadata_keys: BTreeMap<String, usize>,
}

/// The `notes` block of the conversion report (contract section 8, plus
/// `empty_title`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NotesReport {
    /// Bd `blocked` statuses that became `open`.
    pub blocked_to_open: usize,
    /// Bd `in_progress`/`hooked` issues with no assignee that became `open`.
    pub in_progress_unclaimed: usize,
    /// Second parents downgraded to `RELATED`.
    pub extra_parent: usize,
    /// Precedence edges downgraded to `RELATED` by the cycle rule, as edge
    /// texts (`"<TYPE> <from> -> <to>"`), sorted.
    pub cycle_downgraded: Vec<String>,
    /// Bd statuses rbd does not know, counted by value.
    pub unknown_status: BTreeMap<String, usize>,
    /// Unknown bd dependency types, counted by type.
    pub unknown_dep_type: BTreeMap<String, usize>,
    /// Memories whose key was derived, sorted by old then new key.
    pub memory_key_changed: Vec<MemoryKeyChange>,
    /// Empty or blank bd titles that became `(untitled)`.
    pub empty_title: usize,
    /// Records whose body property text had body-section marker lines
    /// neutralised (section 4 of the contract, ADR 0023): one bd issue line
    /// (its four body properties and its comments) or one memory line,
    /// counted once however many of its texts were changed. A gate record's
    /// `reason` is frontmatter and is written unescaped, so it never counts.
    pub heading_escaped: usize,
}

/// The `minted` block of the conversion report: the Issue ids minted in this
/// run, by reason.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MintedReport {
    /// Ids minted in this run (the sum of `by_reason`).
    pub count: usize,
    /// Ids minted in this run, counted by mint reason (`issue`,
    /// `molecule_root`, `molecule_step`, `molecule_descendant`), sorted.
    pub by_reason: BTreeMap<String, usize>,
}

/// The conversion report: the `--json` `data` object of contract section 8,
/// in field order (plus `notes.empty_title`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ConversionReport {
    /// `convert` or `dry_run`; the caller sets it.
    pub mode: String,
    /// The input the records came from.
    pub source: SourceReport,
    /// Records created.
    pub created: CreatedReport,
    /// Records the store already held.
    pub existing_skipped: ExistingSkippedReport,
    /// Records skipped by design.
    pub skipped: SkippedReport,
    /// Created gates by await type.
    pub gates: GatesReport,
    /// Records and fields dropped and counted.
    pub dropped: DroppedReport,
    /// Mapping notes.
    pub notes: NotesReport,
    /// Issue ids minted in this run, by reason.
    pub minted: MintedReport,
    /// Templates converted to plain `deferred` issues.
    pub templates: usize,
    /// Preflight problems, sorted by code then id.
    pub problems: Vec<Problem>,
    /// Memory conflicts, sorted by key.
    pub conflicts: Vec<MemoryConflict>,
}

impl ConversionReport {
    /// Zero the counts of what a blocked real conversion would have created:
    /// the `created` block, the created gates (by await type, by rbd type and
    /// degraded), the minted ids and the template count. A blocked dry run
    /// keeps them, since it reports what it would have made.
    pub fn zero_blocked_counts(&mut self) {
        self.created = CreatedReport::default();
        self.gates.by_await_type.clear();
        self.gates.by_rbd_type.clear();
        self.gates.degraded = 0;
        self.minted = MintedReport::default();
        self.templates = 0;
    }
}

/// Everything one planning pass decided, plus the report of contract section
/// 8 and whether preflight blocks the conversion.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The Issue and Wisp notes to create.
    pub notes: Vec<PlannedNote>,
    /// The gates to create.
    pub gates: Vec<PlannedGate>,
    /// The comments to create.
    pub comments: Vec<PlannedComment>,
    /// The edges to create.
    pub edges: Vec<PlannedEdge>,
    /// The memories to create.
    pub memories: Vec<PlannedMemory>,
    /// The counts and lists the report carries.
    pub report: ConversionReport,
    /// True when preflight blocks the conversion: problems are present and
    /// `--skip-invalid` did not drop them (`!report.problems.is_empty() &&
    /// !skip_invalid`). Nothing is written then.
    pub blocked: bool,
}

impl Plan {
    /// True when the plan creates nothing: no notes, gates, comments, edges
    /// or memories. A re-run that finds everything already in the store is
    /// empty, so it commits nothing and checkpoints nothing.
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
            && self.gates.is_empty()
            && self.comments.is_empty()
            && self.edges.is_empty()
            && self.memories.is_empty()
    }
}

/// What a conversion returns: the report and whether preflight blocks it.
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionOutcome {
    /// The report of contract section 8.
    pub report: ConversionReport,
    /// True when preflight blocks the conversion: problems are present and
    /// `--skip-invalid` did not drop them (`!problems.is_empty() &&
    /// !skip_invalid`). Nothing is written then.
    pub blocked: bool,
}

/// The mutable state of one planning pass over the export records.
struct Planner<'a> {
    prefix: &'a str,
    state: &'a StoreState,
    /// The bd id -> converted Issue id map this pass reads.
    id_map: BTreeMap<String, String>,
    /// The bd ids minted in this run, with their mint reasons.
    id_minted: BTreeMap<String, &'static str>,
    /// The `bad_id` problems the id rules raised, in plan order: an id can
    /// carry more than one (a duplicated foreign-prefix record), so every
    /// matching problem is pushed.
    id_problems: Vec<Problem>,
    report: ConversionReport,
    notes: Vec<PlannedNote>,
    comments: Vec<PlannedComment>,
    memories: Vec<PlannedMemory>,
    gate_records: Vec<BdIssue>,
    candidates: Vec<DependencyCandidate>,
    seen_issue_ids: BTreeSet<String>,
    prefixes: BTreeSet<String>,
    planned_issue_ids: BTreeSet<String>,
    planned_wisp_ids: BTreeSet<String>,
    wisp_bd_ids: BTreeSet<String>,
    planned_wisp_bd_labels: BTreeSet<String>,
    planned_comment_ids: BTreeSet<String>,
    planned_memory_texts: BTreeMap<String, String>,
    /// Converted ids of the molecule roots this plan creates.
    molecule_root_ids: BTreeSet<String>,
}

/// Plan one conversion over the parsed bd export records (contract sections 3
/// to 8): classification, preflight, issue and wisp mapping, comments,
/// memories, the gates and the six edge rules, and every count the report
/// carries. Pure over `records` and the store state `state`: no store and no
/// process.
///
/// `prefix` is the store's id prefix, which decides which Issue-classified bd
/// ids are valid. Problem records are never planned in either mode;
/// `skip_invalid` decides only whether they block the conversion, which is
/// recorded in [`Plan::blocked`] and carried into
/// [`ConversionOutcome::blocked`]. `report.mode` and `report.source.kind`
/// stay empty for the caller to set.
pub fn plan(records: &[Record], state: &StoreState, prefix: &str, skip_invalid: bool) -> Plan {
    let inputs = id_inputs(records);
    let IdOutcome {
        map: id_map,
        minted: id_minted,
        problems: id_problems,
    } = plan_ids(
        &inputs.records,
        &inputs.molecule_roots,
        &inputs.parent,
        &inputs.needs,
        prefix,
        records.len(),
        &state.issue_ids,
        &inverse(&state.issue_bd_ids),
    );
    let mut planner = Planner {
        prefix,
        state,
        id_map,
        id_minted,
        id_problems,
        report: ConversionReport::default(),
        notes: Vec::new(),
        comments: Vec::new(),
        memories: Vec::new(),
        gate_records: Vec::new(),
        candidates: Vec::new(),
        seen_issue_ids: BTreeSet::new(),
        prefixes: BTreeSet::new(),
        planned_issue_ids: BTreeSet::new(),
        planned_wisp_ids: BTreeSet::new(),
        wisp_bd_ids: BTreeSet::new(),
        planned_wisp_bd_labels: BTreeSet::new(),
        planned_comment_ids: BTreeSet::new(),
        planned_memory_texts: BTreeMap::new(),
        molecule_root_ids: BTreeSet::new(),
    };
    planner.report.source.records = records.len();
    for record in records {
        planner.record(record);
    }
    let mut plan = planner.finish();
    plan.blocked = !plan.report.problems.is_empty() && !skip_invalid;
    plan
}

/// The inputs [`plan_ids`] reads from the export records, gathered in one
/// pass: the Issue-classified records in export order, the bd ids of the
/// molecule roots, the parent edge rule 3 keeps for each child, and each
/// record's blocking `needs`.
struct IdInputs<'a> {
    /// The `Class::Issue` and `Class::Molecule` records, in export order.
    records: Vec<&'a BdIssue>,
    /// The bd ids of the molecule roots among them.
    molecule_roots: BTreeSet<String>,
    /// bd child id -> the bd parent rule 3 keeps.
    parent: BTreeMap<String, String>,
    /// bd id -> the bd blockers of its `blocks` dependencies.
    needs: BTreeMap<String, BTreeSet<String>>,
}

/// One bd record's dependencies as [`DependencyCandidate`]s, before the edge
/// rules: every dependency with a `depends_on_id` and a `dep_type`, its
/// `issue_id` falling back to the owning record's id and its `created_at` to
/// the owning record's normalised `created_at`. The id pass and
/// [`Planner::gather_candidates`] both read this, so the two cannot drift.
fn dependency_candidates(issue: &BdIssue) -> Vec<DependencyCandidate> {
    let owner_created_at = issue.str("created_at").as_deref().and_then(normalise_ts);
    issue
        .dependencies()
        .into_iter()
        .filter_map(|dependency| {
            let created_at = dependency
                .created_at
                .as_deref()
                .and_then(normalise_ts)
                .or_else(|| owner_created_at.clone())
                .unwrap_or_default();
            Some(DependencyCandidate {
                issue_id: dependency.issue_id.unwrap_or_else(|| issue.id.clone()),
                depends_on_id: dependency.depends_on_id?,
                dep_type: dependency.dep_type?,
                created_at,
                created_by: dependency.created_by,
                metadata: dependency.metadata,
            })
        })
        .collect()
}

/// Gather the [`IdInputs`] of `records` for [`plan_ids`].
fn id_inputs(records: &[Record]) -> IdInputs<'_> {
    let mut inputs = IdInputs {
        records: Vec::new(),
        molecule_roots: BTreeSet::new(),
        parent: BTreeMap::new(),
        needs: BTreeMap::new(),
    };
    let mut issue_ids: BTreeSet<String> = BTreeSet::new();
    for record in records {
        if let Record::Issue(issue) = record {
            match classify(issue) {
                Class::Issue => {
                    issue_ids.insert(issue.id.clone());
                    inputs.records.push(issue);
                }
                Class::Molecule => {
                    issue_ids.insert(issue.id.clone());
                    inputs.molecule_roots.insert(issue.id.clone());
                    inputs.records.push(issue);
                }
                _ => {}
            }
        }
    }
    // The parent-child candidates and the blocking needs of the records that
    // convert, read through the same `dependency_candidates` pass the edge
    // planner uses, so the id map and the edge rules see the same edges.
    let mut parents: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for record in records {
        let Record::Issue(issue) = record else {
            continue;
        };
        for candidate in dependency_candidates(issue) {
            if !issue_ids.contains(&candidate.issue_id) {
                continue;
            }
            if candidate.dep_type == "parent-child" {
                parents
                    .entry(candidate.issue_id)
                    .or_default()
                    .push((candidate.created_at, candidate.depends_on_id));
            } else if candidate.dep_type == "blocks" && issue_ids.contains(&candidate.depends_on_id)
            {
                inputs
                    .needs
                    .entry(candidate.issue_id)
                    .or_default()
                    .insert(candidate.depends_on_id);
            }
        }
    }
    for (child, candidates) in parents {
        let named = child.rsplit_once('.').map(|(parent, _)| parent);
        let chosen = candidates
            .iter()
            .find(|(_, parent)| Some(parent.as_str()) == named)
            .map(|(_, parent)| parent.clone())
            .or_else(|| {
                candidates
                    .iter()
                    .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
                    .map(|(_, parent)| parent.clone())
            });
        if let Some(parent) = chosen {
            inputs.parent.insert(child, parent);
        }
    }
    inputs
}

/// The bd id -> existing note name map [`plan_ids`] reads (`existing_minted`),
/// built from the store's `bd-id:` labels: [`StoreState::issue_bd_ids`] is
/// keyed by the whole label, as `wisp_bd_ids` is.
fn inverse(issue_bd_ids: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    issue_bd_ids
        .iter()
        .filter_map(|(label, name)| {
            label
                .strip_prefix("bd-id:")
                .map(|bd_id| (bd_id.to_string(), name.clone()))
        })
        .collect()
}

/// Whether an Issue-classified record is a plain issue or a molecule root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssueKind {
    /// An ordinary Issue note.
    Plain,
    /// A molecule root: its note carries type `molecule` and counts under
    /// `created.molecules`.
    MoleculeRoot,
}

impl Planner<'_> {
    /// Walk one record, in export order.
    fn record(&mut self, record: &Record) {
        match record {
            Record::Unknown(_) => self.report.skipped.unknown_type += 1,
            Record::Memory { key, value } => self.memory(key, value),
            Record::Issue(issue) => match classify(issue) {
                Class::Gate => self.gate(issue),
                Class::Infra(kind) => self.infra(issue, &kind),
                Class::Wisp => self.wisp(issue),
                Class::Molecule => self.molecule(issue),
                Class::Issue => self.issue(issue),
            },
        }
    }

    /// An infra bead: skipped and counted by kind; its comments are dropped
    /// and its dependencies still become candidates (they dangle).
    fn infra(&mut self, issue: &BdIssue, kind: &str) {
        self.report.skipped.infra.total += 1;
        *self
            .report
            .skipped
            .infra
            .by_type
            .entry(kind.to_string())
            .or_insert(0) += 1;
        self.report.dropped.comments += issue.comments().len();
        self.drop_metadata(issue, issue.source_formula().as_deref());
        self.gather_candidates(issue);
    }

    /// Gather the dependency candidates of one issue record.
    fn gather_candidates(&mut self, issue: &BdIssue) {
        self.candidates.extend(dependency_candidates(issue));
    }

    /// Check and map a bd priority; an invalid one is a `bad_priority`
    /// problem.
    fn checked_priority(&self, issue: &BdIssue, problems: &mut Vec<Problem>) -> Option<i64> {
        match parse_priority(issue.raw("priority")) {
            Ok(priority) => Some(priority),
            Err(()) => {
                let raw = issue
                    .raw("priority")
                    .map(Value::to_string)
                    .unwrap_or_else(|| "null".to_string());
                problems.push(Problem {
                    code: "bad_priority",
                    id: issue.id.clone(),
                    detail: format!("priority must be 0 to 4, got {raw}"),
                });
                None
            }
        }
    }

    /// Check and normalise a bd `created_at`; a missing or unparsable one is
    /// a `bad_timestamp` problem.
    fn checked_created_at(&self, issue: &BdIssue, problems: &mut Vec<Problem>) -> Option<String> {
        let created_at = issue.str("created_at").as_deref().and_then(normalise_ts);
        if created_at.is_none() {
            let detail = match issue.raw("created_at") {
                None | Some(Value::Null) => "created_at is missing".to_string(),
                Some(Value::String(raw)) => {
                    format!("created_at {raw:?} is not an RFC 3339 timestamp")
                }
                Some(other) => format!("created_at is not a timestamp string: {other}"),
            };
            problems.push(Problem {
                code: "bad_timestamp",
                id: issue.id.clone(),
                detail,
            });
        }
        created_at
    }

    /// An Issue-classified record: preflight, then a planned note unless the
    /// store already holds the id. Its comments are planned either way.
    fn issue(&mut self, issue: &BdIssue) {
        self.issue_record(issue, IssueKind::Plain);
    }

    /// A molecule root: an Issue-classified record whose note has type
    /// `molecule`, counted under `created.molecules`.
    fn molecule(&mut self, issue: &BdIssue) {
        self.issue_record(issue, IssueKind::MoleculeRoot);
    }

    fn issue_record(&mut self, issue: &BdIssue, kind: IssueKind) {
        self.prefixes.insert(report_prefix(&issue.id).to_string());
        let mut problems = Vec::new();
        // Every `bad_id` problem the id rules raised for this record: a
        // duplicated foreign-prefix id carries one from each occurrence.
        problems.extend(
            self.id_problems
                .iter()
                .filter(|problem| problem.id == issue.id)
                .cloned(),
        );
        if !self.seen_issue_ids.insert(issue.id.clone()) {
            problems.push(Problem {
                code: "duplicate_id",
                id: issue.id.clone(),
                detail: format!(
                    "id {:?} appears more than once in the export; the first occurrence is kept",
                    issue.id
                ),
            });
        }
        let priority = self.checked_priority(issue, &mut problems);
        let created_at = self.checked_created_at(issue, &mut problems);
        if !problems.is_empty() {
            self.report.problems.extend(problems);
            self.report.dropped.comments += issue.comments().len();
            self.drop_metadata(issue, issue.source_formula().as_deref());
            self.gather_candidates(issue);
            return;
        }
        self.gather_candidates(issue);
        let priority = priority.unwrap_or(DEFAULT_PRIORITY);
        let created_at = created_at.unwrap_or_default();
        let mapped_id = self
            .id_map
            .get(&issue.id)
            .cloned()
            .unwrap_or_else(|| issue.id.clone());
        if self.state.issue_ids.contains(&mapped_id)
            || self
                .state
                .issue_bd_ids
                .contains_key(&format!("bd-id:{}", issue.id))
        {
            self.report.existing_skipped.issues += 1;
            if self.comments_for(issue, &mapped_id, &created_at) {
                self.report.notes.heading_escaped += 1;
            }
            return;
        }
        let mut extra_labels = Vec::new();
        if mapped_id != issue.id {
            extra_labels.push(format!("bd-id:{}", issue.id));
            if let Some(reason) = self.id_minted.get(&issue.id) {
                *self
                    .report
                    .minted
                    .by_reason
                    .entry((*reason).to_string())
                    .or_insert(0) += 1;
            }
        }
        let (note, mut escaped) = self.build_note(
            issue,
            mapped_id.clone(),
            ISSUE_LABEL,
            extra_labels,
            priority,
            created_at.clone(),
        );
        self.notes.push(note);
        self.planned_issue_ids.insert(mapped_id.clone());
        if kind == IssueKind::MoleculeRoot {
            self.molecule_root_ids.insert(mapped_id.clone());
            self.report.created.molecules += 1;
        }
        self.report.created.issues += 1;
        escaped |= self.comments_for(issue, &mapped_id, &created_at);
        if escaped {
            self.report.notes.heading_escaped += 1;
        }
    }

    /// An ephemeral record: a Wisp with a minted id, unless the store already
    /// holds a wisp labelled with this bd id. Wisps carry no edges or
    /// comments, so those are dropped and counted.
    fn wisp(&mut self, issue: &BdIssue) {
        self.wisp_bd_ids.insert(issue.id.clone());
        let mut problems = Vec::new();
        let priority = self.checked_priority(issue, &mut problems);
        let created_at = self.checked_created_at(issue, &mut problems);
        if !problems.is_empty() {
            self.report.problems.extend(problems);
            self.report.dropped.comments += issue.comments().len();
            self.drop_metadata(issue, issue.source_formula().as_deref());
            self.gather_candidates(issue);
            return;
        }
        self.gather_candidates(issue);
        self.report.dropped.comments += issue.comments().len();
        let bd_label = format!("bd-id:{}", issue.id);
        if self.state.wisp_bd_ids.contains_key(&bd_label)
            || self.planned_wisp_bd_labels.contains(&bd_label)
        {
            self.report.existing_skipped.wisps += 1;
            return;
        }
        self.planned_wisp_bd_labels.insert(bd_label.clone());
        let mut length =
            hash_length((self.state.wisp_ids.len() + self.planned_wisp_ids.len()) as u64);
        let max_length = max_wisp_hash_len(self.prefix);
        let id = loop {
            let candidate = wisp_id(self.prefix, &issue.id, length);
            if !self.state.wisp_ids.contains(&candidate)
                && !self.planned_wisp_ids.contains(&candidate)
            {
                break Some(candidate);
            }
            length += 1;
            if length > max_length {
                break None;
            }
        };
        let Some(id) = id else {
            // No note is created, so the wisp's metadata keys are dropped and
            // counted like any other record that writes nothing.
            self.drop_metadata(issue, issue.source_formula().as_deref());
            self.report.problems.push(Problem {
                code: "bad_id",
                id: issue.id.clone(),
                detail: format!(
                    "no unused wisp id is available for the store prefix {:?}: every hash length up to {max_length} characters is taken",
                    self.prefix
                ),
            });
            return;
        };
        self.planned_wisp_ids.insert(id.clone());
        let (note, escaped) = self.build_note(
            issue,
            id,
            WISP_LABEL,
            vec![bd_label],
            priority.unwrap_or(DEFAULT_PRIORITY),
            created_at.unwrap_or_default(),
        );
        self.notes.push(note);
        self.report.created.wisps += 1;
        if escaped {
            self.report.notes.heading_escaped += 1;
        }
    }

    /// A gate record: preflight, then handed to [`plan_gates`]. Its comments,
    /// labels and metadata are counted there (or dropped here when the record
    /// cannot convert), and an empty title counts under `notes.empty_title`.
    fn gate(&mut self, issue: &BdIssue) {
        let mut problems = Vec::new();
        let _ = self.checked_created_at(issue, &mut problems);
        if !problems.is_empty() {
            self.report.problems.extend(problems);
            self.report.dropped.comments += issue.comments().len();
            self.drop_metadata(issue, None);
            self.gather_candidates(issue);
            return;
        }
        self.gather_candidates(issue);
        if title_of(issue).1 {
            self.report.notes.empty_title += 1;
        }
        self.gate_records.push(issue.clone());
    }

    /// Plan the comments of one converted Issue (new or already in the store):
    /// a blank text is dropped and counted, an id the store or this plan
    /// already holds is skipped as existing, and the rest become
    /// [`PlannedComment`]s. A bd comment with no id is hashed with its
    /// 0-based index on the issue (`#idx-<index>`, which no bd comment id
    /// can be) so two id-less comments on one issue get distinct ids.
    /// Returns true when a planned comment's text had a body marker line
    /// escaped (the caller counts the issue record once).
    fn comments_for(&mut self, issue: &BdIssue, issue_id: &str, issue_created_at: &str) -> bool {
        let mut escaped = false;
        for (index, comment) in issue.comments().into_iter().enumerate() {
            if comment.text.trim().is_empty() {
                self.report.dropped.comments += 1;
                continue;
            }
            let bd_comment_id = match &comment.id {
                Some(id) => id.clone(),
                None => format!("#idx-{index}"),
            };
            let id = comment_id(issue_id, &bd_comment_id, 0);
            if self.state.comment_ids.contains(&id) || self.planned_comment_ids.contains(&id) {
                self.report.existing_skipped.comments += 1;
                continue;
            }
            let author = comment
                .author
                .clone()
                .unwrap_or_else(|| "unknown".to_string());
            let created_at = comment
                .created_at
                .as_deref()
                .and_then(normalise_ts)
                .unwrap_or_else(|| issue_created_at.to_string());
            let text = escape_body_text(&comment.text);
            let changed = text.as_str() != comment.text.as_str();
            escaped |= changed;
            self.planned_comment_ids.insert(id.clone());
            self.comments.push(PlannedComment {
                id,
                issue: issue_id.to_string(),
                author,
                created_at,
                text,
            });
            self.report.created.comments += 1;
        }
        escaped
    }

    /// Build one Issue or Wisp note from a validated bd record, applying the
    /// Task 4 tables: status (and its notes counters), type with a `bd-type:`
    /// label, labels with `pinned`, `template` and `extra_labels`, the claim
    /// fields for `in_progress`, the timestamp fallbacks and the dropped
    /// fields.
    fn build_note(
        &mut self,
        issue: &BdIssue,
        id: String,
        label: &'static str,
        extra_labels: Vec<String>,
        priority: i64,
        created_at: String,
    ) -> (PlannedNote, bool) {
        let (title, untitled) = title_of(issue);
        if untitled {
            self.report.notes.empty_title += 1;
        }
        let assignee = issue.str("assignee");
        let mapping = map_status(issue.str("status").as_deref(), assignee.is_some());
        if mapping.blocked_to_open {
            self.report.notes.blocked_to_open += 1;
        }
        if mapping.in_progress_unclaimed {
            self.report.notes.in_progress_unclaimed += 1;
        }
        if let Some(unknown) = &mapping.unknown_status {
            *self
                .report
                .notes
                .unknown_status
                .entry(unknown.clone())
                .or_insert(0) += 1;
        }
        let template = issue.bool("is_template");
        let mut status = mapping.status.to_string();
        if template {
            self.report.templates += 1;
            if status != "closed" {
                status = "deferred".to_string();
            }
        }
        let (type_, bd_type_label) = if is_template_molecule(issue) {
            ("epic".to_string(), Some("bd-type:molecule".to_string()))
        } else {
            map_type(issue.str("issue_type").as_deref())
        };
        let updated_at = issue
            .str("updated_at")
            .as_deref()
            .and_then(normalise_ts)
            .unwrap_or_else(|| created_at.clone());
        let closed = status == "closed";
        let closed_at = if closed {
            issue
                .str("closed_at")
                .as_deref()
                .and_then(normalise_ts)
                .or_else(|| Some(updated_at.clone()))
        } else {
            None
        };
        let close_reason = if closed {
            issue.str("close_reason")
        } else {
            None
        };
        let claimed = mapping.claim && status == "in_progress";
        let claimed_by = if claimed { assignee.clone() } else { None };
        let claimed_at = if claimed {
            Some(
                issue
                    .str("started_at")
                    .as_deref()
                    .and_then(normalise_ts)
                    .unwrap_or_else(|| updated_at.clone()),
            )
        } else {
            None
        };
        let mut added: Vec<String> = Vec::new();
        if let Some(label) = bd_type_label {
            added.push(label);
        }
        if mapping.pinned_label || issue.bool("pinned") {
            added.push("pinned".to_string());
        }
        if template {
            added.push("template".to_string());
        }
        added.extend(extra_labels);
        let (labels, dropped) = normalise_labels(&issue.labels(), &added);
        self.report.dropped.labels += dropped;
        for field in dropped_fields(issue) {
            *self.report.dropped.fields.entry(field).or_insert(0) += 1;
        }
        let metadata = if label == WISP_LABEL {
            self.drop_metadata(issue, issue.source_formula().as_deref());
            BTreeMap::new()
        } else {
            convert_metadata(
                issue.metadata(),
                issue.source_formula().as_deref(),
                &mut self.report.dropped.metadata_keys,
            )
        };
        // Every body text the note carries goes through the body-section
        // marker rule (contract section 4): a line the markdown codec would
        // read as a `## <property>` section heading gets one leading space.
        let (description, description_changed) = escape_body(issue.str("description"));
        let (design, design_changed) = escape_body(issue.str("design"));
        let (acceptance, acceptance_changed) = escape_body(issue.str("acceptance_criteria"));
        let (notes, notes_changed) = escape_body(issue.str("notes"));
        let escaped = description_changed || design_changed || acceptance_changed || notes_changed;
        (
            PlannedNote {
                label,
                id,
                title,
                status,
                priority,
                type_,
                assignee,
                labels,
                created_at,
                updated_at,
                created_by: issue.str("created_by"),
                closed_at,
                close_reason,
                claimed_by,
                claimed_at,
                external_ref: issue.str("external_ref"),
                description,
                design,
                acceptance,
                notes,
                metadata,
            },
            escaped,
        )
    }

    /// A Wisp carries no metadata (rbd has none on a wisp), and a record that
    /// creates no note carries none either, so its converted metadata keys are
    /// dropped and counted under `dropped.metadata_keys`. `source_formula` is
    /// the formula the conversion would have applied (the record's own for an
    /// Issue or wisp record) and `None` for a gate record, whose metadata
    /// `plan_gates` converts without one.
    fn drop_metadata(&mut self, issue: &BdIssue, source_formula: Option<&str>) {
        let converted = convert_metadata(
            issue.metadata(),
            source_formula,
            &mut self.report.dropped.metadata_keys,
        );
        for key in converted.keys() {
            *self
                .report
                .dropped
                .metadata_keys
                .entry(key.clone())
                .or_insert(0) += 1;
        }
    }

    /// Plan one memory line: keep a valid key, else derive one with the
    /// `-2`..`-9` suffix search; skip an existing memory with the same text,
    /// report a different text as a conflict, and record a derived key under
    /// `notes.memory_key_changed`.
    fn memory(&mut self, key: &str, value: &str) {
        // The text the memory is stored with is compared with the store's
        // memory text and derived from, so a re-run finds the escaped memory
        // it wrote; the escape is applied before the length limit, which the
        // stored text must obey.
        let escaped_text = escape_body_text(value);
        let escaped = escaped_text.as_str() != value;
        let value = escaped_text.as_str();
        if value.len() > MAX_MEMORY_BYTES {
            self.report.problems.push(Problem {
                code: "bad_text",
                id: key.to_string(),
                detail: format!(
                    "the memory text is {} bytes; the limit is {MAX_MEMORY_BYTES}",
                    value.len()
                ),
            });
            return;
        }
        let resolved = if is_valid_key(key) {
            key.to_string()
        } else {
            match derive_key(value) {
                Ok(base) => self.free_memory_key(base, value),
                Err(_) => {
                    self.report.problems.push(Problem {
                        code: "bad_id",
                        id: key.to_string(),
                        detail: format!(
                            "memory key {key:?} is not valid and its text has no word to derive a key from"
                        ),
                    });
                    return;
                }
            }
        };
        if resolved != key {
            self.report.notes.memory_key_changed.push(MemoryKeyChange {
                old: key.to_string(),
                new: resolved.clone(),
            });
        }
        match self.memory_text(&resolved).map(str::to_string) {
            Some(existing) if existing == value => {
                self.report.existing_skipped.memories += 1;
            }
            Some(_) => {
                self.report.conflicts.push(MemoryConflict {
                    key: resolved.clone(),
                    detail: format!(
                        "a memory with key {resolved:?} already exists with different text"
                    ),
                });
            }
            None => {
                self.planned_memory_texts
                    .insert(resolved.clone(), value.to_string());
                self.memories.push(PlannedMemory {
                    key: resolved,
                    text: value.to_string(),
                });
                self.report.created.memories += 1;
                if escaped {
                    self.report.notes.heading_escaped += 1;
                }
            }
        }
    }

    /// The key a memory is stored under when bd's key is not a valid rbd key:
    /// `derive_key`'s base, then the `-2`..`-9` suffixes on the base cut to
    /// [`SUFFIX_BASE_LEN`] the way `remember` cuts it ([`truncate_key`]),
    /// looking at the store's memories and the ones this plan already holds.
    /// When every suffix is taken by different text the base comes back and
    /// the caller reports the conflict on it.
    fn free_memory_key(&self, base: String, value: &str) -> String {
        match self.memory_text(&base) {
            None => base,
            Some(existing) if existing == value => base,
            Some(_) => {
                let suffix_base = truncate_key(&base, SUFFIX_BASE_LEN);
                for suffix in 2..=9 {
                    let candidate = format!("{suffix_base}-{suffix}");
                    match self.memory_text(&candidate) {
                        None => return candidate,
                        Some(existing) if existing == value => return candidate,
                        Some(_) => continue,
                    }
                }
                base
            }
        }
    }

    /// The text of a memory this plan or the store already holds under `key`.
    fn memory_text(&self, key: &str) -> Option<&str> {
        self.planned_memory_texts
            .get(key)
            .or_else(|| self.state.memory_texts.get(key))
            .map(String::as_str)
    }

    /// Fold the gathered records into the plan: the edge rules, the gates,
    /// the sorted arrays and the report.
    fn finish(mut self) -> Plan {
        self.report.source.prefixes = std::mem::take(&mut self.prefixes).into_iter().collect();
        let mut converted_issues = self.state.issue_ids.clone();
        converted_issues.extend(self.planned_issue_ids.iter().cloned());
        let converted_gates: BTreeSet<String> = self
            .gate_records
            .iter()
            .map(|gate| gate.id.clone())
            .collect();
        let mut wisp_endpoints = self.wisp_bd_ids.clone();
        wisp_endpoints.extend(self.state.wisp_ids.iter().cloned());
        for label in self.state.wisp_bd_ids.keys() {
            if let Some(bd_id) = label.strip_prefix("bd-id:") {
                wisp_endpoints.insert(bd_id.to_string());
            }
        }
        self.report.minted.count = self.report.minted.by_reason.values().sum();
        let candidates: Vec<DependencyCandidate> = self
            .candidates
            .iter()
            .map(|candidate| DependencyCandidate {
                issue_id: self
                    .id_map
                    .get(&candidate.issue_id)
                    .cloned()
                    .unwrap_or_else(|| candidate.issue_id.clone()),
                depends_on_id: self
                    .id_map
                    .get(&candidate.depends_on_id)
                    .cloned()
                    .unwrap_or_else(|| candidate.depends_on_id.clone()),
                ..candidate.clone()
            })
            .collect();
        let EdgeOutcome {
            edges: planned_edges,
            created: edge_counts,
            existing_skipped: edges_existing_skipped,
            dangling,
            wisp,
            identity,
            self_edge,
            duplicate,
            extra_parent,
            cycle_downgraded,
            unknown_dep_type,
        } = plan_edges(
            &candidates,
            self.state,
            &converted_issues,
            &converted_gates,
            &wisp_endpoints,
        );
        self.report.created.edges = edge_counts;
        let molecule_steps: BTreeSet<&str> = planned_edges
            .iter()
            .filter(|edge| {
                edge.type_ == "PARENT_OF"
                    && self.molecule_root_ids.contains(&edge.from)
                    && self.planned_issue_ids.contains(&edge.to)
            })
            .map(|edge| edge.to.as_str())
            .collect();
        self.report.created.molecule_steps = molecule_steps.len();
        self.report.existing_skipped.edges = edges_existing_skipped;
        self.report.dropped.edges.dangling = dangling;
        self.report.dropped.edges.wisp = wisp;
        self.report.dropped.edges.identity = identity;
        self.report.dropped.edges.self_edge = self_edge;
        self.report.dropped.edges.duplicate = duplicate;
        self.report.notes.extra_parent = extra_parent;
        let mut cycle_downgraded = cycle_downgraded;
        cycle_downgraded.sort();
        self.report.notes.cycle_downgraded = cycle_downgraded;
        self.report.notes.unknown_dep_type = unknown_dep_type;

        let GateOutcome {
            gates: planned_gates,
            created: gates_created,
            existing_skipped: gates_existing_skipped,
            orphans,
            by_await_type,
            by_rbd_type,
            degraded,
            dropped_labels,
            dropped_comments,
            dropped_metadata_keys,
        } = plan_gates(
            &self.gate_records,
            &candidates,
            &converted_issues,
            self.state,
        );
        self.report.created.gates = gates_created;
        self.report.existing_skipped.gates = gates_existing_skipped;
        let mut orphans = orphans;
        orphans.sort();
        self.report.skipped.orphan_gates = orphans;
        self.report.gates.by_await_type = by_await_type;
        self.report.gates.by_rbd_type = by_rbd_type;
        self.report.gates.degraded = degraded;
        self.report.dropped.labels += dropped_labels;
        self.report.dropped.comments += dropped_comments;
        for (key, count) in dropped_metadata_keys {
            *self.report.dropped.metadata_keys.entry(key).or_insert(0) += count;
        }

        self.report
            .problems
            .sort_by(|a, b| a.code.cmp(b.code).then_with(|| a.id.cmp(&b.id)));
        self.report
            .conflicts
            .sort_by(|a, b| a.key.cmp(&b.key).then_with(|| a.detail.cmp(&b.detail)));
        self.report
            .notes
            .memory_key_changed
            .sort_by(|a, b| a.old.cmp(&b.old).then_with(|| a.new.cmp(&b.new)));

        Plan {
            notes: self.notes,
            gates: planned_gates,
            comments: self.comments,
            edges: planned_edges,
            memories: self.memories,
            report: self.report,
            blocked: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;

    use serde_json::json;

    use crate::convert::reader::parse_export;
    use crate::convert::store::convert_from_bd;
    use crate::convert::store::fail_after_issues;
    use crate::convert::store::ConvertInput;
    use crate::convert::store::ConvertRequest;
    use crate::convert::test_support::*;
    use crate::error::Error;
    use crate::ids::label_shape_reason;

    // --- comments, wisps, memories and the plan -------------------------

    const RAW_T1: &str = "2026-12-28T18:00:00Z";

    /// An issue record with a fixed id; `created_at` defaults to [`RAW_T1`]
    /// when the fields do not set it.
    fn record(id: &str, fields: &[(&str, serde_json::Value)]) -> Record {
        let mut fields: Vec<(&str, serde_json::Value)> = fields.to_vec();
        if !fields.iter().any(|(key, _)| *key == "created_at") {
            fields.push(("created_at", s(RAW_T1)));
        }
        Record::Issue(with_id(id, &fields))
    }

    fn with_id(id: &str, fields: &[(&str, serde_json::Value)]) -> BdIssue {
        let mut issue = issue(fields);
        issue.id = id.to_string();
        issue
    }

    fn plan_of(records: &[Record], state: &StoreState, skip_invalid: bool) -> Plan {
        plan(records, state, "bd", skip_invalid)
    }

    fn memory(key: &str, value: &str) -> Record {
        Record::Memory {
            key: key.to_string(),
            value: value.to_string(),
        }
    }

    #[test]
    fn comment_id_is_deterministic_and_shaped() {
        let id = comment_id("bd-a", "c-1", 0);
        assert_eq!(
            id,
            format!(
                "cmt-{}",
                domain_digest_suffix(&["convert-from-bd", "bd-a", "c-1"], 0, 8)
            )
        );
        assert_eq!(id.len(), 12);
        assert_ne!(id, comment_id("bd-a", "c-1", 1));
        assert_eq!(label_shape_reason("Comment", &id, "rbd"), None);
    }

    #[test]
    fn a_comment_is_planned_with_its_derived_id() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                (
                    "comments",
                    json!([{
                        "id": "c-1",
                        "author": "ada",
                        "text": "hi",
                        "created_at": "2026-12-28T18:56:06Z"
                    }]),
                ),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.report.problems.is_empty());
        assert_eq!(
            outcome.comments,
            vec![PlannedComment {
                id: comment_id("bd-aaa", "c-1", 0),
                issue: "bd-aaa".to_string(),
                author: "ada".to_string(),
                created_at: "2026-12-28T18:56:06.000Z".to_string(),
                text: "hi".to_string(),
            }]
        );
        assert_eq!(outcome.report.created.comments, 1);
    }

    #[test]
    fn id_less_comments_get_distinct_ids() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                (
                    "comments",
                    json!([
                        {"author": "ada", "text": "first"},
                        {"author": "ada", "text": "second"}
                    ]),
                ),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.comments.len(), 2);
        assert_eq!(outcome.comments[0].id, comment_id("bd-aaa", "#idx-0", 0));
        assert_eq!(outcome.comments[1].id, comment_id("bd-aaa", "#idx-1", 0));
        assert_ne!(outcome.comments[0].id, outcome.comments[1].id);
        assert_eq!(outcome.report.created.comments, 2);
        assert_eq!(outcome.report.existing_skipped.comments, 0);
    }

    #[test]
    fn an_empty_comment_text_is_dropped() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                (
                    "comments",
                    json!([{
                        "id": "c-1",
                        "author": "ada",
                        "text": "  ",
                        "created_at": RAW_T1
                    }]),
                ),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.dropped.comments, 1);
        assert_eq!(outcome.report.created.comments, 0);
    }

    #[test]
    fn comments_on_a_wisp_gate_or_skipped_issue_are_dropped() {
        let comments = json!([{
            "id": "c-1",
            "author": "ada",
            "text": "hi",
            "created_at": RAW_T1
        }]);
        let records = [
            record(
                "bd-wisp-ddt",
                &[
                    ("title", s("W")),
                    ("ephemeral", json!(true)),
                    ("comments", comments.clone()),
                ],
            ),
            record(
                "bd-gate1",
                &[
                    ("title", s("G")),
                    ("issue_type", s("gate")),
                    ("await_type", s("human")),
                    ("comments", comments.clone()),
                ],
            ),
            record(
                "bd-msg01",
                &[
                    ("title", s("M")),
                    ("issue_type", s("message")),
                    ("comments", comments),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.created.comments, 0);
        assert_eq!(outcome.report.dropped.comments, 3);
    }

    #[test]
    fn an_existing_comment_id_is_skipped() {
        let mut state = StoreState::default();
        state.comment_ids.insert(comment_id("bd-aaa", "c-1", 0));
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                (
                    "comments",
                    json!([{
                        "id": "c-1",
                        "author": "ada",
                        "text": "hi",
                        "created_at": RAW_T1
                    }]),
                ),
            ],
        )];
        let outcome = plan_of(&records, &state, false);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.existing_skipped.comments, 1);
        assert_eq!(outcome.report.created.comments, 0);
    }

    #[test]
    fn a_comment_without_author_or_timestamp_borrows_defaults() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                ("created_at", s("2026-12-28T18:56:00Z")),
                ("comments", json!([{"id": "c-1", "text": "hi"}])),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.comments.len(), 1);
        assert_eq!(outcome.comments[0].author, "unknown");
        assert_eq!(outcome.comments[0].created_at, "2026-12-28T18:56:00.000Z");
    }

    #[test]
    fn comments_with_bad_entries_are_ignored() {
        let null_comments = [record(
            "bd-aaa",
            &[("title", s("T")), ("comments", serde_json::Value::Null)],
        )];
        let outcome = plan_of(&null_comments, &StoreState::default(), false);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.dropped.comments, 0);
        assert!(outcome.report.problems.is_empty());

        let bad_text = [record(
            "bd-aaa",
            &[
                ("title", s("T")),
                (
                    "comments",
                    json!([{
                        "id": "c-1",
                        "author": "ada",
                        "text": 5,
                        "created_at": RAW_T1
                    }]),
                ),
            ],
        )];
        let outcome = plan_of(&bad_text, &StoreState::default(), false);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.dropped.comments, 1);
    }

    #[test]
    fn comments_on_an_existing_issue_are_skipped_or_planned() {
        let mut state = StoreState::default();
        state.issue_ids.insert("bd-old".to_string());
        state.comment_ids.insert(comment_id("bd-old", "c-1", 0));
        let records = [record(
            "bd-old",
            &[
                ("title", s("Old")),
                (
                    "comments",
                    json!([
                        {"id": "c-1", "author": "ada", "text": "already there", "created_at": RAW_T1},
                        {"id": "c-2", "author": "ada", "text": "new", "created_at": RAW_T1}
                    ]),
                ),
            ],
        )];
        let outcome = plan_of(&records, &state, false);
        assert_eq!(outcome.report.existing_skipped.issues, 1);
        assert_eq!(outcome.report.existing_skipped.comments, 1);
        assert_eq!(outcome.report.created.comments, 1);
        assert_eq!(outcome.comments.len(), 1);
        assert_eq!(outcome.comments[0].id, comment_id("bd-old", "c-2", 0));
    }

    #[test]
    fn a_wisp_gets_a_minted_id_and_a_bd_id_label() {
        let records = [record(
            "bd-wisp-ddt",
            &[("title", s("eph")), ("ephemeral", json!(true))],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.notes.len(), 1);
        let note = &outcome.notes[0];
        let expected = wisp_id("bd", "bd-wisp-ddt", hash_length(0));
        assert_eq!(note.label, "Wisp");
        assert_eq!(note.id, expected);
        assert!(note.id.starts_with("bd-w-"));
        assert_eq!(label_shape_reason("Wisp", &note.id, "bd"), None);
        assert!(note.labels.contains(&"bd-id:bd-wisp-ddt".to_string()));
        assert_eq!(outcome.report.created.wisps, 1);
    }

    #[test]
    fn a_repeated_wisp_record_is_skipped_once() {
        let wisp = record(
            "bd-wisp-ddt",
            &[("title", s("eph")), ("ephemeral", json!(true))],
        );
        let outcome = plan_of(&[wisp.clone(), wisp], &StoreState::default(), false);
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.report.created.wisps, 1);
        assert_eq!(outcome.report.existing_skipped.wisps, 1);
        assert!(outcome.notes[0]
            .labels
            .contains(&"bd-id:bd-wisp-ddt".to_string()));
    }

    #[test]
    fn a_wisp_dependency_on_a_gate_counts_as_wisp_and_leaves_the_gate_orphan() {
        let records = [
            record("bd-g", &[("title", s("Gate")), ("await_type", s("human"))]),
            record(
                "bd-wisp-ddt",
                &[
                    ("title", s("Wisp")),
                    ("ephemeral", json!(true)),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-wisp-ddt",
                            "depends_on_id": "bd-g",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.dropped.edges.wisp, 1);
        assert_eq!(
            outcome.report.skipped.orphan_gates,
            vec!["bd-g".to_string()]
        );
        assert_eq!(outcome.report.created.gates, 0);
        assert_eq!(outcome.report.created.edges.blocks, 0);
        assert!(outcome.edges.is_empty());
        assert!(outcome.gates.is_empty());
    }

    #[test]
    fn a_rerun_finds_the_wisp_by_its_bd_id_label() {
        let mut state = StoreState::default();
        state
            .wisp_bd_ids
            .insert("bd-id:bd-wisp-ddt".to_string(), "bd-w-abcd".to_string());
        let records = [record(
            "bd-wisp-ddt",
            &[("title", s("eph")), ("ephemeral", json!(true))],
        )];
        let outcome = plan_of(&records, &state, false);
        assert!(outcome.notes.is_empty());
        assert_eq!(outcome.report.existing_skipped.wisps, 1);
        assert_eq!(outcome.report.created.wisps, 0);
    }

    #[test]
    fn a_wisp_collision_grows_the_hash() {
        let mut state = StoreState::default();
        let base = wisp_id("bd", "bd-wisp-ddt", hash_length(0));
        state.wisp_ids.insert(base.clone());
        let records = [record(
            "bd-wisp-ddt",
            &[("title", s("eph")), ("ephemeral", json!(true))],
        )];
        let outcome = plan_of(&records, &state, false);
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(
            outcome.notes[0].id,
            wisp_id("bd", "bd-wisp-ddt", hash_length(0) + 1)
        );
        assert_eq!(outcome.notes[0].id.len(), base.len() + 1);
        assert_eq!(label_shape_reason("Wisp", &outcome.notes[0].id, "bd"), None);
    }

    #[test]
    fn a_wisp_whose_hash_length_is_exhausted_is_a_problem_not_a_hang() {
        // Every candidate hash length the id shape allows is taken: the search
        // stops at the limit and the record becomes a `bad_id` problem instead
        // of looping on the same digest forever.
        let mut state = StoreState::default();
        for length in hash_length(0)..=max_wisp_hash_len("bd") {
            state.wisp_ids.insert(wisp_id("bd", "bd-wisp-ddt", length));
        }
        let records = [record(
            "bd-wisp-ddt",
            &[
                ("title", s("eph")),
                ("ephemeral", json!(true)),
                ("metadata", json!({"k": "v"})),
            ],
        )];
        let outcome = plan_of(&records, &state, false);
        assert!(outcome.notes.is_empty());
        assert_eq!(outcome.report.created.wisps, 0);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_id");
        assert_eq!(outcome.report.problems[0].id, "bd-wisp-ddt");
        // No wisp note is written, so its metadata key is dropped and counted
        // like any other record that writes nothing.
        assert_eq!(
            outcome.report.dropped.metadata_keys,
            BTreeMap::from([("k".to_string(), 1)]),
            "the exhausted wisp's metadata key is counted as dropped"
        );
    }

    #[test]
    fn wisps_carry_no_edges_comments_or_gates() {
        let records = [
            record("bd-aaa", &[("title", s("Issue"))]),
            record(
                "bd-wisp-ddt",
                &[
                    ("title", s("Wisp")),
                    ("ephemeral", json!(true)),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-wisp-ddt",
                            "depends_on_id": "bd-aaa",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                    (
                        "comments",
                        json!([{
                            "id": "c-1",
                            "author": "ada",
                            "text": "hi",
                            "created_at": RAW_T1
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.edges.is_empty());
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.dropped.edges.wisp, 1);
        assert_eq!(outcome.report.dropped.comments, 1);
    }

    #[test]
    fn a_valid_memory_key_is_kept() {
        let records = [memory("release-plan", "Ship it")];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(
            outcome.memories,
            vec![PlannedMemory {
                key: "release-plan".to_string(),
                text: "Ship it".to_string(),
            }]
        );
        assert_eq!(outcome.report.created.memories, 1);
        assert!(outcome.report.notes.memory_key_changed.is_empty());
    }

    #[test]
    fn an_invalid_key_is_derived_and_reported() {
        let records = [memory("Release Plan", "Release plan")];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.memories.len(), 1);
        assert_eq!(outcome.memories[0].key, "release-plan");
        assert_eq!(
            outcome.report.notes.memory_key_changed,
            vec![MemoryKeyChange {
                old: "Release Plan".to_string(),
                new: "release-plan".to_string(),
            }]
        );
    }

    #[test]
    fn a_derived_key_collision_takes_the_next_suffix() {
        let mut state = StoreState::default();
        state
            .memory_texts
            .insert("release-plan".to_string(), "other text".to_string());
        let records = [memory("Release Plan", "Release plan")];
        let outcome = plan_of(&records, &state, false);
        assert_eq!(outcome.memories.len(), 1);
        assert_eq!(outcome.memories[0].key, "release-plan-2");
        assert_eq!(
            outcome.report.notes.memory_key_changed,
            vec![MemoryKeyChange {
                old: "Release Plan".to_string(),
                new: "release-plan-2".to_string(),
            }]
        );
    }

    #[test]
    fn an_existing_memory_with_the_same_text_is_skipped() {
        let mut state = StoreState::default();
        state
            .memory_texts
            .insert("release-plan".to_string(), "Ship it".to_string());
        let records = [memory("release-plan", "Ship it")];
        let outcome = plan_of(&records, &state, false);
        assert!(outcome.memories.is_empty());
        assert_eq!(outcome.report.existing_skipped.memories, 1);
        assert_eq!(outcome.report.created.memories, 0);
    }

    #[test]
    fn an_existing_memory_with_different_text_is_a_conflict() {
        let mut state = StoreState::default();
        state
            .memory_texts
            .insert("release-plan".to_string(), "old text".to_string());
        state
            .memory_texts
            .insert("alpha-plan".to_string(), "old text".to_string());
        let records = [
            memory("release-plan", "Ship it"),
            memory("alpha-plan", "Ship it"),
            memory("unrelated", "Fresh"),
        ];
        let outcome = plan_of(&records, &state, false);
        let conflicts = &outcome.report.conflicts;
        assert_eq!(conflicts.len(), 2);
        assert_eq!(conflicts[0].key, "alpha-plan");
        assert_eq!(conflicts[1].key, "release-plan");
        assert!(conflicts.iter().all(|conflict| !conflict.detail.is_empty()));
        assert_eq!(
            outcome.memories,
            vec![PlannedMemory {
                key: "unrelated".to_string(),
                text: "Fresh".to_string(),
            }]
        );
        assert_eq!(outcome.report.created.memories, 1);
    }

    #[test]
    fn a_memory_over_2048_bytes_is_a_bad_text_problem() {
        let value = "a".repeat(2049);
        let records = [memory("overflowing-memory", &value)];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.memories.is_empty());
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_text");
        assert_eq!(outcome.report.problems[0].id, "overflowing-memory");

        let exact = "a".repeat(2048);
        let records = [memory("exact-memory", &exact)];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.report.problems.is_empty());
        assert_eq!(outcome.report.created.memories, 1);
    }

    #[test]
    fn a_memory_that_derives_no_key_is_a_bad_id_problem() {
        let records = [memory("Release Plan", "!!!")];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.memories.is_empty());
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_id");
        assert_eq!(outcome.report.problems[0].id, "Release Plan");
    }

    #[test]
    fn bad_id_names_both_prefixes() {
        let records = [record("bd-aaaa", &[("title", s("Foreign"))])];
        let outcome = plan(&records, &StoreState::default(), "rbd", false);
        assert_eq!(outcome.report.problems.len(), 1);
        let problem = &outcome.report.problems[0];
        assert_eq!(problem.code, "bad_id");
        assert_eq!(problem.id, "bd-aaaa");
        assert!(problem.detail.contains("bd"), "{}", problem.detail);
        assert!(problem.detail.contains("rbd"), "{}", problem.detail);
        assert!(
            problem.detail.contains("rbd init --prefix"),
            "{}",
            problem.detail
        );
        assert!(outcome.notes.is_empty());

        // An in-namespace id whose hash is too short is minted with a
        // `bd-id:` label; a 3-character hash is kept as it is.
        let short = [record("bd-ab", &[("title", s("Short"))])];
        let outcome = plan_of(&short, &StoreState::default(), false);
        assert!(
            outcome.report.problems.is_empty(),
            "{:?}",
            outcome.report.problems
        );
        assert_eq!(outcome.notes.len(), 1);
        assert_ne!(outcome.notes[0].id, "bd-ab");
        assert!(outcome.notes[0].labels.contains(&"bd-id:bd-ab".to_string()));
        assert_eq!(
            outcome.report.minted.by_reason,
            BTreeMap::from([("issue".to_string(), 1)])
        );
        let ok = [record("bd-abc", &[("title", s("Bd lci"))])];
        let outcome = plan_of(&ok, &StoreState::default(), false);
        assert!(outcome.report.problems.is_empty());
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.notes[0].id, "bd-abc");
        assert_eq!(outcome.report.minted.count, 0);
    }

    #[test]
    fn a_duplicate_id_keeps_the_first_occurrence() {
        let records = [
            record("bd-aaa", &[("title", s("First"))]),
            record("bd-aaa", &[("title", s("Second"))]),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "duplicate_id");
        assert_eq!(outcome.report.problems[0].id, "bd-aaa");
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.notes[0].title, "First");
        assert_eq!(outcome.report.created.issues, 1);
    }

    #[test]
    fn bad_priority_outside_zero_to_four() {
        let records = [
            record("bd-aaa", &[("title", s("High")), ("priority", json!(5))]),
            record("bd-bbb", &[("title", s("Low")), ("priority", json!(-1))]),
            record("bd-ccc", &[("title", s("Text")), ("priority", s("high"))]),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(outcome.notes.is_empty());
        let listed: Vec<(&str, &str)> = outcome
            .report
            .problems
            .iter()
            .map(|problem| (problem.code, problem.id.as_str()))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("bad_priority", "bd-aaa"),
                ("bad_priority", "bd-bbb"),
                ("bad_priority", "bd-ccc"),
            ]
        );
    }

    #[test]
    fn a_gate_priority_is_not_checked() {
        // A gate's priority is never written to the Gate note, so an invalid
        // one is not a preflight problem.
        let records = [
            record(
                "bd-gate1",
                &[
                    ("title", s("Gate")),
                    ("issue_type", s("gate")),
                    ("priority", json!(9)),
                ],
            ),
            record(
                "bd-gat1",
                &[
                    ("title", s("Gated")),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-gat1",
                            "depends_on_id": "bd-gate1",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(
            outcome.report.problems.is_empty(),
            "{:?}",
            outcome.report.problems
        );
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(outcome.notes.len(), 1);
    }

    #[test]
    fn bad_timestamp_on_a_missing_or_unparsable_created_at() {
        let missing = [Record::Issue(with_id("bd-aaa", &[("title", s("T"))]))];
        let outcome = plan_of(&missing, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");
        assert_eq!(outcome.report.problems[0].id, "bd-aaa");
        assert!(outcome.notes.is_empty());

        let garbage = [record(
            "bd-bbb",
            &[("title", s("T")), ("created_at", s("yesterday"))],
        )];
        let outcome = plan_of(&garbage, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");

        let zero_time = [record(
            "bd-ccc",
            &[("title", s("T")), ("created_at", s("0001-01-01T00:00:00Z"))],
        )];
        let outcome = plan_of(&zero_time, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");

        let wisp = [record(
            "bd-wisp-ddt",
            &[
                ("title", s("W")),
                ("ephemeral", json!(true)),
                ("created_at", s("nope")),
            ],
        )];
        let outcome = plan_of(&wisp, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");

        let gate = [record(
            "bd-gate1",
            &[
                ("title", s("G")),
                ("issue_type", s("gate")),
                ("created_at", s("nope")),
            ],
        )];
        let outcome = plan_of(&gate, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");
    }

    #[test]
    fn without_skip_invalid_problems_block() {
        let records = [
            record("bd-aaa", &[("title", s("Good"))]),
            record("bd-bbb", &[("title", s("Bad")), ("priority", json!(9))]),
        ];
        let state = StoreState::default();

        let blocked_plan = plan_of(&records, &state, false);
        assert_eq!(blocked_plan.report.problems.len(), 1);
        assert!(blocked_plan.blocked);
        assert_eq!(blocked_plan.notes.len(), 1);
        assert_eq!(blocked_plan.notes[0].id, "bd-aaa");
        assert!(blocked_plan.notes.iter().all(|note| note.id != "bd-bbb"));

        let skipped_plan = plan_of(&records, &state, true);
        assert_eq!(skipped_plan.report.problems.len(), 1);
        assert!(!skipped_plan.blocked);
        assert_eq!(skipped_plan.notes.len(), 1);
        assert_eq!(skipped_plan.notes[0].id, "bd-aaa");

        // No problems: neither mode is blocked.
        let clean = [record("bd-aaa", &[("title", s("Good"))])];
        assert!(!plan_of(&clean, &state, false).blocked);
        assert!(!plan_of(&clean, &state, true).blocked);
    }

    #[test]
    fn skip_invalid_drops_the_problem_records_and_their_dependents() {
        let records = [
            record(
                "bd-bad",
                &[
                    ("title", s("Bad")),
                    ("priority", json!(9)),
                    (
                        "comments",
                        json!([{
                            "id": "c-1",
                            "author": "ada",
                            "text": "hi",
                            "created_at": RAW_T1
                        }]),
                    ),
                ],
            ),
            record(
                "bd-okay",
                &[
                    ("title", s("Good")),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-okay",
                            "depends_on_id": "bd-bad",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), true);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_priority");
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.notes[0].id, "bd-okay");
        assert!(outcome.edges.is_empty());
        assert_eq!(outcome.report.dropped.edges.dangling, 1);
        assert!(outcome.comments.is_empty());
        assert_eq!(outcome.report.dropped.comments, 1);
    }

    #[test]
    fn problems_are_sorted_by_code_then_id() {
        let records = [
            record("bd-ccc", &[("title", s("C")), ("priority", json!(9))]),
            record("bd-aaa", &[("title", s("A")), ("priority", json!(9))]),
            record("bd-bbb", &[("title", s("B")), ("created_at", s("nope"))]),
            record("zz-x", &[("title", s("X"))]),
            record("bd-eee", &[("title", s("E"))]),
            record("bd-eee", &[("title", s("E again"))]),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        let listed: Vec<(&str, &str)> = outcome
            .report
            .problems
            .iter()
            .map(|problem| (problem.code, problem.id.as_str()))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("bad_id", "zz-x"),
                ("bad_priority", "bd-aaa"),
                ("bad_priority", "bd-ccc"),
                ("bad_timestamp", "bd-bbb"),
                ("duplicate_id", "bd-eee"),
            ]
        );
    }

    #[test]
    fn empty_title_is_counted() {
        let records = [
            record("bd-aaa", &[("title", s(""))]),
            record("bd-bbb", &[("title", s("   "))]),
            record(
                "bd-wisp-ddt",
                &[("title", s("  ")), ("ephemeral", json!(true))],
            ),
            record("bd-gate1", &[("title", s(" ")), ("issue_type", s("gate"))]),
            record(
                "bd-gat1",
                &[
                    ("title", s("Gated")),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-gat1",
                            "depends_on_id": "bd-gate1",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
            record("bd-ccc", &[("title", s("Titled"))]),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.notes.empty_title, 4);
        let note = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-aaa")
            .expect("bd-aaa planned");
        assert_eq!(note.title, "(untitled)");
        let gate = outcome.gates.first().expect("a gate is planned");
        assert_eq!(gate.reason, "(untitled)\n\nbd gate bd-gate1:");
    }

    #[test]
    fn dropped_fields_are_counted_by_name() {
        let records = [
            record(
                "bd-aaa",
                &[
                    ("title", s("T")),
                    ("owner", s("ada")),
                    ("started_at", s(RAW_T1)),
                    ("spec_id", s("spec-1")),
                    ("metadata", json!({"key": 1})),
                    ("compaction_level", json!(2)),
                ],
            ),
            record(
                "bd-wisp-ddt",
                &[
                    ("title", s("W")),
                    ("ephemeral", json!(true)),
                    ("owner", s("ada")),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(
            outcome.report.dropped.fields,
            BTreeMap::from([
                ("compaction_level".to_string(), 1),
                ("owner".to_string(), 2),
                ("spec_id".to_string(), 1),
                ("started_at".to_string(), 1),
            ])
        );
    }

    #[test]
    fn source_prefixes_come_from_issue_records_only() {
        let records = [
            record("bd-aaa", &[("title", s("Issue"))]),
            record(
                "zz-wisp-1",
                &[("title", s("Wisp")), ("ephemeral", json!(true))],
            ),
            record(
                "qq-gate-1",
                &[("title", s("Gate")), ("issue_type", s("gate"))],
            ),
            record(
                "mm-msg-01",
                &[("title", s("Message")), ("issue_type", s("message"))],
            ),
            memory("note-key", "Some text"),
            Record::Unknown("widget".to_string()),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.source.prefixes, vec!["bd".to_string()]);
        assert_eq!(outcome.report.source.records, 6);
        assert_eq!(outcome.report.source.kind, "");
    }

    #[test]
    fn a_dashed_store_prefix_keeps_matching_bd_ids() {
        let records = [record("pi-rex-8qpl", &[("title", s("T"))])];
        let outcome = plan(&records, &StoreState::default(), "pi-rex", false);
        assert!(
            outcome.report.problems.is_empty(),
            "{:?}",
            outcome.report.problems
        );
        assert_eq!(outcome.report.source.prefixes, vec!["pi-rex".to_string()]);
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.notes[0].id, "pi-rex-8qpl");
    }

    #[test]
    fn a_dashed_bd_prefix_against_another_store_prefix_reports_that_prefix() {
        let records = [record("pi-rex-8qpl", &[("title", s("T"))])];
        let outcome = plan(&records, &StoreState::default(), "rbd", false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_id");
        assert!(
            outcome.report.problems[0].detail.contains("\"pi-rex\""),
            "{}",
            outcome.report.problems[0].detail
        );
        assert_eq!(outcome.report.source.prefixes, vec!["pi-rex".to_string()]);
    }

    #[test]
    fn an_unparseable_bd_id_keeps_the_textual_prefix_for_the_report() {
        let records = [record("x_y-1", &[("title", s("T"))])];
        let outcome = plan(&records, &StoreState::default(), "bd", false);
        assert_eq!(outcome.report.source.prefixes, vec!["x_y".to_string()]);
        assert_eq!(outcome.report.problems[0].code, "bad_id");
    }

    #[test]
    fn an_existing_issue_is_skipped_but_stays_an_edge_endpoint() {
        let mut state = StoreState::default();
        state.issue_ids.insert("bd-old".to_string());
        let records = [
            record("bd-old", &[("title", s("Old"))]),
            record(
                "bd-new",
                &[
                    ("title", s("New")),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-new",
                            "depends_on_id": "bd-old",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &state, false);
        assert_eq!(outcome.report.existing_skipped.issues, 1);
        assert_eq!(outcome.report.created.issues, 1);
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.notes[0].id, "bd-new");
        assert_eq!(outcome.edges.len(), 1);
        assert_eq!(outcome.edges[0].type_, "BLOCKS");
        assert_eq!(outcome.edges[0].from, "bd-old");
        assert_eq!(outcome.edges[0].to, "bd-new");
        assert_eq!(outcome.report.created.edges.blocks, 1);
    }

    #[test]
    fn the_report_serialises_with_the_contract_field_order() {
        let json = serde_json::to_string(&ConversionReport::default()).expect("serialise");
        assert_eq!(
            json,
            concat!(
                r#"{"mode":"","source":{"kind":"","records":0,"prefixes":[]},"#,
                r#""created":{"issues":0,"wisps":0,"gates":0,"comments":0,"memories":0,"#,
                r#""molecules":0,"molecule_steps":0,"#,
                r#""edges":{"BLOCKS":0,"WAITS_FOR":0,"PARENT_OF":0,"RELATED":0,"DISCOVERED_FROM":0}},"#,
                r#""existing_skipped":{"issues":0,"wisps":0,"gates":0,"comments":0,"memories":0,"edges":0},"#,
                r#""skipped":{"infra":{"total":0,"by_type":{}},"orphan_gates":[],"unknown_type":0},"#,
                r#""gates":{"by_await_type":{},"by_rbd_type":{},"degraded":0},"#,
                r#""dropped":{"edges":{"dangling":0,"wisp":0,"identity":0,"self":0,"duplicate":0},"#,
                r#""fields":{},"labels":0,"comments":0,"metadata_keys":{}},"#,
                r#""notes":{"blocked_to_open":0,"in_progress_unclaimed":0,"extra_parent":0,"#,
                r#""cycle_downgraded":[],"unknown_status":{},"unknown_dep_type":{},"#,
                r#""memory_key_changed":[],"empty_title":0,"heading_escaped":0},"#,
                r#""minted":{"count":0,"by_reason":{}},"#,
                r#""templates":0,"problems":[],"conflicts":[]}"#
            )
        );

        let report = ConversionReport {
            problems: vec![Problem {
                code: "bad_id",
                id: "bd-x".to_string(),
                detail: "why".to_string(),
            }],
            conflicts: vec![MemoryConflict {
                key: "k".to_string(),
                detail: "d".to_string(),
            }],
            notes: NotesReport {
                memory_key_changed: vec![MemoryKeyChange {
                    old: "o".to_string(),
                    new: "n".to_string(),
                }],
                ..NotesReport::default()
            },
            ..ConversionReport::default()
        };
        let json = serde_json::to_string(&report).expect("serialise");
        assert!(json.contains(r#""problems":[{"code":"bad_id","id":"bd-x","detail":"why"}]"#));
        assert!(json.contains(r#""conflicts":[{"key":"k","detail":"d"}]"#));
        assert!(json.contains(r#""memory_key_changed":[{"old":"o","new":"n"}]"#));
    }

    #[test]
    fn planning_the_fixture_produces_the_expected_counts() {
        let records = parse_export(FIXTURE).expect("fixture parses");
        let outcome = plan(&records, &StoreState::default(), "bd", false);

        assert_eq!(outcome.report.source.records, 46);
        assert_eq!(outcome.report.source.prefixes, vec!["bd".to_string()]);
        assert!(outcome.report.problems.is_empty());
        assert!(outcome.report.conflicts.is_empty());
        assert_eq!(outcome.notes.len(), 32);
        assert_eq!(outcome.comments.len(), 1);
        assert_eq!(outcome.memories.len(), 2);
        assert_eq!(outcome.gates.len(), 7);
        assert_eq!(outcome.edges.len(), 22);

        assert_eq!(outcome.report.created.issues, 31);
        assert_eq!(outcome.report.created.wisps, 1);
        assert_eq!(outcome.report.created.gates, 7);
        assert_eq!(outcome.report.created.comments, 1);
        assert_eq!(outcome.report.created.memories, 2);
        assert_eq!(
            outcome.report.created.edges,
            EdgeCounts {
                blocks: 2,
                waits_for: 0,
                parent_of: 4,
                related: 15,
                discovered_from: 1,
            }
        );
        assert_eq!(
            outcome.report.existing_skipped,
            ExistingSkippedReport::default()
        );

        assert_eq!(outcome.report.skipped.infra.total, 4);
        assert_eq!(
            outcome.report.skipped.infra.by_type,
            BTreeMap::from([
                ("agent".to_string(), 1),
                ("event".to_string(), 1),
                ("message".to_string(), 1),
                ("molecule".to_string(), 1),
            ])
        );
        assert_eq!(
            outcome.report.skipped.orphan_gates,
            vec!["bd-gateur".to_string()]
        );
        assert_eq!(outcome.report.skipped.unknown_type, 1);

        assert_eq!(
            outcome.report.gates.by_await_type,
            BTreeMap::from([
                ("gh:pr".to_string(), 2),
                ("gh:run".to_string(), 1),
                ("human".to_string(), 2),
                ("mail".to_string(), 1),
                ("timer".to_string(), 1),
            ])
        );

        assert_eq!(
            outcome.report.gates.by_rbd_type,
            BTreeMap::from([
                ("gh:pr".to_string(), 2),
                ("gh:run".to_string(), 1),
                ("human".to_string(), 3),
                ("timer".to_string(), 1),
            ])
        );
        assert_eq!(outcome.report.gates.degraded, 1);

        assert_eq!(outcome.report.dropped.edges.dangling, 1);
        assert_eq!(outcome.report.dropped.edges.wisp, 0);
        assert_eq!(outcome.report.dropped.edges.identity, 4);
        assert_eq!(outcome.report.dropped.edges.self_edge, 0);
        assert_eq!(outcome.report.dropped.edges.duplicate, 0);
        assert_eq!(
            outcome.report.dropped.fields,
            BTreeMap::from([("started_at".to_string(), 1)])
        );
        assert_eq!(outcome.report.dropped.labels, 1);
        assert_eq!(outcome.report.dropped.comments, 1);

        assert_eq!(outcome.report.notes.blocked_to_open, 1);
        assert_eq!(outcome.report.notes.in_progress_unclaimed, 1);
        assert_eq!(outcome.report.notes.extra_parent, 2);
        assert_eq!(
            outcome.report.notes.cycle_downgraded,
            vec!["BLOCKS bd-cyc1 -> bd-cyc3".to_string()]
        );
        assert_eq!(
            outcome.report.notes.unknown_status,
            BTreeMap::from([("mystery".to_string(), 1)])
        );
        assert_eq!(
            outcome.report.notes.unknown_dep_type,
            BTreeMap::from([("teleports".to_string(), 1)])
        );
        assert_eq!(
            outcome.report.notes.memory_key_changed,
            vec![MemoryKeyChange {
                old: "a-very-long-memory-key-about-the-conversion-from-bd-that-needs-a-shorter-derivation".to_string(),
                new: "a-fact-with-a-key-longer-than-sixty".to_string(),
            }]
        );
        assert_eq!(outcome.report.notes.empty_title, 1);
        assert_eq!(outcome.report.templates, 1);

        let template = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-tmpl")
            .expect("template note");
        assert_eq!(template.status, "deferred");
        assert!(template.labels.contains(&"template".to_string()));
        let cycle_edge = outcome
            .edges
            .iter()
            .find(|edge| edge.type_ == "RELATED" && edge.from == "bd-cyc1" && edge.to == "bd-cyc3")
            .expect("downgraded cycle edge");
        assert!(
            cycle_edge
                .metadata
                .as_deref()
                .is_some_and(|metadata| metadata.contains(r#""bd_type":"blocks""#)),
            "{:?}",
            cycle_edge.metadata
        );
    }

    #[test]
    fn a_planned_issue_maps_status_claim_labels_and_timestamps() {
        let records = [record(
            "bd-bbbb",
            &[
                ("title", s("In progress")),
                ("status", s("in_progress")),
                ("issue_type", s("decision")),
                ("priority", json!(1)),
                ("assignee", s("dev")),
                ("started_at", s("2026-12-28T18:56:05Z")),
                ("created_at", s("2026-12-28T18:56:00Z")),
                ("updated_at", s("2026-12-28T18:56:05Z")),
                ("created_by", s("ada")),
                ("labels", json!(["beta", "alpha", ""])),
                ("pinned", json!(true)),
                ("external_ref", s("https://example.com/x")),
                ("description", s("body description")),
                ("design", s("design body")),
                ("acceptance_criteria", s("acceptance body")),
                ("notes", s("notes body")),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.notes.len(), 1);
        let note = &outcome.notes[0];
        assert_eq!(note.label, "Issue");
        assert_eq!(note.status, "in_progress");
        assert_eq!(note.type_, "decision");
        assert_eq!(note.priority, 1);
        assert_eq!(note.assignee.as_deref(), Some("dev"));
        assert_eq!(note.claimed_by.as_deref(), Some("dev"));
        assert_eq!(note.claimed_at.as_deref(), Some("2026-12-28T18:56:05.000Z"));
        assert_eq!(note.created_at, "2026-12-28T18:56:00.000Z");
        assert_eq!(note.updated_at, "2026-12-28T18:56:05.000Z");
        assert_eq!(note.created_by.as_deref(), Some("ada"));
        assert_eq!(note.closed_at, None);
        assert_eq!(note.close_reason, None);
        assert_eq!(note.external_ref.as_deref(), Some("https://example.com/x"));
        assert_eq!(note.description.as_deref(), Some("body description"));
        assert_eq!(note.design.as_deref(), Some("design body"));
        assert_eq!(note.acceptance.as_deref(), Some("acceptance body"));
        assert_eq!(note.notes.as_deref(), Some("notes body"));
        assert_eq!(
            note.labels,
            vec![
                "alpha".to_string(),
                "beta".to_string(),
                "pinned".to_string(),
            ]
        );
        assert_eq!(outcome.report.dropped.labels, 1);
    }

    #[test]
    fn a_closed_issue_without_closed_at_uses_updated_at() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("Closed")),
                ("status", s("closed")),
                ("created_at", s("2026-12-28T18:56:10Z")),
                ("updated_at", s("2026-12-28T18:56:21Z")),
                ("close_reason", s("done")),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        let note = &outcome.notes[0];
        assert_eq!(note.status, "closed");
        assert_eq!(note.closed_at.as_deref(), Some("2026-12-28T18:56:21.000Z"));
        assert_eq!(note.close_reason.as_deref(), Some("done"));
        assert_eq!(note.claimed_by, None);
    }

    #[test]
    fn non_closed_issues_drop_stale_closed_fields() {
        let records = [
            record(
                "bd-aaa",
                &[
                    ("title", s("Open")),
                    ("status", s("open")),
                    ("created_at", s("2026-12-28T18:56:10Z")),
                    ("updated_at", s("2026-12-28T18:56:21Z")),
                    ("closed_at", s("2026-12-28T18:00:00Z")),
                    ("close_reason", s("done")),
                ],
            ),
            record(
                "bd-bbb",
                &[
                    ("title", s("Template")),
                    ("status", s("open")),
                    ("is_template", json!(true)),
                    ("created_at", s("2026-12-28T18:56:10Z")),
                    ("updated_at", s("2026-12-28T18:56:21Z")),
                    ("closed_at", s("2026-12-28T18:00:00Z")),
                    ("close_reason", s("done")),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        let open = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-aaa")
            .expect("the open note is planned");
        assert_eq!(open.status, "open");
        assert_eq!(open.closed_at, None);
        assert_eq!(open.close_reason, None);
        let template = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-bbb")
            .expect("the template note is planned");
        assert_eq!(template.status, "deferred");
        assert_eq!(template.closed_at, None);
        assert_eq!(template.close_reason, None);
    }

    #[test]
    fn a_hooked_issue_without_started_at_claims_at_updated_at() {
        let records = [record(
            "bd-aaa",
            &[
                ("title", s("Hooked")),
                ("status", s("hooked")),
                ("assignee", s("dev")),
                ("created_at", s("2026-12-28T18:56:03Z")),
                ("updated_at", s("2026-12-28T18:56:04Z")),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        let note = &outcome.notes[0];
        assert_eq!(note.status, "in_progress");
        assert_eq!(note.claimed_by.as_deref(), Some("dev"));
        assert_eq!(note.claimed_at.as_deref(), Some("2026-12-28T18:56:04.000Z"));
    }

    #[test]
    fn a_template_becomes_deferred_with_the_template_label() {
        let records = [
            record(
                "bd-aaa",
                &[("title", s("Tmpl")), ("is_template", json!(true))],
            ),
            record(
                "bd-bbb",
                &[
                    ("title", s("Closed tmpl")),
                    ("is_template", json!(true)),
                    ("status", s("closed")),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.templates, 2);
        let open = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-aaa")
            .expect("open template");
        assert_eq!(open.status, "deferred");
        assert!(open.labels.contains(&"template".to_string()));
        let closed = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-bbb")
            .expect("closed template");
        assert_eq!(closed.status, "closed");
        assert!(closed.labels.contains(&"template".to_string()));
    }

    #[test]
    fn status_notes_and_pinned_labels_are_recorded() {
        let records = [
            record(
                "bd-aaa",
                &[("title", s("Blocked")), ("status", s("blocked"))],
            ),
            record(
                "bd-bbb",
                &[("title", s("Unclaimed")), ("status", s("in_progress"))],
            ),
            record(
                "bd-ccc",
                &[("title", s("Mystery")), ("status", s("mystery"))],
            ),
            record(
                "bd-ddd",
                &[
                    ("title", s("Pinned")),
                    ("status", s("open")),
                    ("pinned", json!(true)),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.notes.blocked_to_open, 1);
        assert_eq!(outcome.report.notes.in_progress_unclaimed, 1);
        assert_eq!(
            outcome.report.notes.unknown_status,
            BTreeMap::from([("mystery".to_string(), 1)])
        );
        let status = |id: &str| {
            outcome
                .notes
                .iter()
                .find(|note| note.id == id)
                .unwrap()
                .status
                .clone()
        };
        assert_eq!(status("bd-aaa"), "open");
        assert_eq!(status("bd-bbb"), "open");
        assert_eq!(status("bd-ccc"), "open");
        let pinned = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-ddd")
            .unwrap();
        assert!(pinned.labels.contains(&"pinned".to_string()));
    }

    #[test]
    fn the_atomicity_seam_rolls_the_whole_conversion_back() {
        let root = std::env::temp_dir().join(format!("rbd-convert-seam-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("create the temp store");
        std::fs::write(
            data.join(crate::init::ONTOLOGY_FILE),
            crate::init::DATA_ONTOLOGY,
        )
        .expect("write the ontology");
        let request = ConvertRequest {
            data: data.clone(),
            prefix: "bd".to_string(),
            input: ConvertInput::File(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tests/fixtures/convert-from-bd/bd-export.jsonl"),
            ),
            dry_run: false,
            skip_invalid: false,
            actor: "tester".to_string(),
        };

        fail_after_issues(Some("boom"));
        let err = convert_from_bd(&request).expect_err("the seam fails the conversion");
        fail_after_issues(None);
        assert_eq!(err.exit_code(), 1, "{err:?}");
        assert_eq!(err.message(), "boom");

        // No converted note was written...
        for label in ["Issue", "Wisp", "Gate", "Comment", "Memory"] {
            assert!(
                !data.join(label).exists(),
                "no {label} note after the rollback"
            );
        }
        // ...and no converted node exists.
        let counts = crate::store::with_store_read(&data, |conn| {
            let mut counts = Vec::new();
            for label in ["Issue", "Wisp", "Gate", "Comment", "Memory"] {
                let rows = conn
                    .query(&format!("MATCH (n:{label}) RETURN count(n)"))
                    .map_err(|err| Error::Unexpected(err.to_string()))?;
                counts.push(match rows.rows.first().and_then(|row| row.first()) {
                    Some(relate::Value::Int(count)) => *count,
                    _ => 0,
                });
            }
            Ok(counts)
        })
        .expect("query the rolled-back store");
        assert_eq!(counts, vec![0, 0, 0, 0, 0]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_molecule_root_converts_to_type_molecule_and_counts_its_steps() {
        let records = [
            record(
                "bd-molr",
                &[
                    ("title", s("superpowers-workflow")),
                    ("issue_type", s("molecule")),
                    ("status", s("open")),
                    ("labels", json!(["ws:aa"])),
                ],
            ),
            record(
                "bd-step1",
                &[
                    ("title", s("Step one")),
                    ("issue_type", s("task")),
                    (
                        "dependencies",
                        json!([
                            {
                                "issue_id": "bd-step1",
                                "depends_on_id": "bd-molr",
                                "type": "parent-child",
                                "created_at": RAW_T1,
                                "created_by": "ada",
                                "metadata": "{}"
                            },
                            {
                                "issue_id": "bd-step1",
                                "depends_on_id": "bd-gate1",
                                "type": "blocks",
                                "created_at": RAW_T1,
                                "created_by": "ada",
                                "metadata": "{}"
                            }
                        ]),
                    ),
                ],
            ),
            record(
                "bd-deep1",
                &[
                    ("title", s("Deep step")),
                    ("issue_type", s("task")),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-deep1",
                            "depends_on_id": "bd-step1",
                            "type": "parent-child",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
            record(
                "bd-gate1",
                &[
                    ("title", s("Gate")),
                    ("issue_type", s("gate")),
                    ("await_type", s("human")),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(
            outcome.report.problems.is_empty(),
            "{:?}",
            outcome.report.problems
        );
        let root = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-molr")
            .expect("molecule root note");
        assert_eq!(root.type_, "molecule");
        assert_eq!(root.label, "Issue");
        assert!(
            root.labels.contains(&"ws:aa".to_string()),
            "{:?}",
            root.labels
        );
        // The grandchild is an ordinary issue (its id is kept, being valid):
        // only the direct children of the root are steps.
        let grandchild = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-deep1")
            .expect("the grandchild is planned");
        assert_eq!(grandchild.type_, "task");
        assert_eq!(outcome.report.created.issues, 3);
        assert_eq!(outcome.report.created.molecules, 1);
        assert_eq!(outcome.report.created.molecule_steps, 1);
        assert_eq!(outcome.report.created.gates, 1);
    }

    #[test]
    fn a_template_molecule_becomes_an_epic_with_bd_type_molecule() {
        let records = [record(
            "bd-proto",
            &[
                ("title", s("proto")),
                ("issue_type", s("molecule")),
                ("is_template", json!(true)),
                ("status", s("open")),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        let note = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-proto")
            .expect("template molecule note");
        assert_eq!(note.type_, "epic");
        assert!(
            note.labels.contains(&"template".to_string()),
            "{:?}",
            note.labels
        );
        assert!(
            note.labels.contains(&"bd-type:molecule".to_string()),
            "{:?}",
            note.labels
        );
        assert_eq!(note.status, "deferred");
        assert_eq!(outcome.report.templates, 1);
        assert_eq!(outcome.report.created.molecules, 0);
    }

    #[test]
    fn metadata_maps_onto_the_planned_note_and_dropped_keys_are_counted() {
        let records = [record(
            "bd-meta1",
            &[
                ("title", s("T")),
                ("metadata", json!({"review.verdict": "done", "bad key": 1})),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        let note = outcome
            .notes
            .iter()
            .find(|note| note.id == "bd-meta1")
            .expect("note");
        assert_eq!(
            note.metadata,
            BTreeMap::from([("review.verdict".to_string(), "done".to_string())])
        );
        assert_eq!(
            outcome.report.dropped.metadata_keys,
            BTreeMap::from([("bad key".to_string(), 1)])
        );
        assert!(!outcome.report.dropped.fields.contains_key("metadata"));
        assert!(!outcome.report.dropped.fields.contains_key("source_formula"));
    }

    #[test]
    fn a_wisp_drops_its_metadata_keys() {
        let records = [record(
            "bd-wisp-meta",
            &[
                ("title", s("Wisp")),
                ("ephemeral", json!(true)),
                ("metadata", json!({"w.k": "v", "bad key": 1})),
            ],
        )];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(
            outcome.report.problems.is_empty(),
            "{:?}",
            outcome.report.problems
        );
        assert_eq!(outcome.notes.len(), 1);
        assert_eq!(outcome.notes[0].label, "Wisp");
        assert!(outcome.notes[0].metadata.is_empty());
        assert_eq!(
            outcome.report.dropped.metadata_keys,
            BTreeMap::from([("bad key".to_string(), 1), ("w.k".to_string(), 1)])
        );
    }

    #[test]
    fn skipped_infra_and_preflight_problem_metadata_keys_are_counted() {
        let records = [
            record(
                "bd-msg1",
                &[
                    ("title", s("Message")),
                    ("issue_type", s("message")),
                    ("metadata", json!({"m.k": "v"})),
                ],
            ),
            record(
                "bd-badp",
                &[
                    ("title", s("Bad priority")),
                    ("priority", json!(9)),
                    ("metadata", json!({"p.k": "v"})),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_priority");
        assert_eq!(
            outcome.report.dropped.metadata_keys,
            BTreeMap::from([("m.k".to_string(), 1), ("p.k".to_string(), 1)])
        );
    }

    #[test]
    fn a_gate_record_that_fails_preflight_counts_its_metadata_keys_once() {
        let gate = [record(
            "bd-gate1",
            &[
                ("title", s("G")),
                ("issue_type", s("gate")),
                ("await_type", s("human")),
                ("created_at", s("nope")),
                ("metadata", json!({"gm.k": "v"})),
                // A gate record's metadata is converted without its
                // `source_formula` (as `plan_gates` converts a converted
                // gate's), so no `mol.formula` is counted here either.
                ("source_formula", s("superpowers-workflow")),
            ],
        )];
        let outcome = plan_of(&gate, &StoreState::default(), false);
        assert_eq!(outcome.report.problems.len(), 1);
        assert_eq!(outcome.report.problems[0].code, "bad_timestamp");
        assert_eq!(
            outcome.report.dropped.metadata_keys,
            BTreeMap::from([("gm.k".to_string(), 1)])
        );
    }

    #[test]
    fn a_converted_gate_carries_its_typed_fields_and_metadata() {
        let records = [
            record(
                "bd-gt1",
                &[
                    ("title", s("Timer")),
                    ("issue_type", s("gate")),
                    ("await_type", s("timer")),
                    ("timeout", s("30m")),
                    ("metadata", json!({"gm.k": "v", "bad key": "x"})),
                ],
            ),
            record(
                "bd-aaa",
                &[
                    ("title", s("Gated")),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "bd-aaa",
                            "depends_on_id": "bd-gt1",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert_eq!(outcome.report.created.gates, 1);
        assert_eq!(
            outcome.report.gates.by_rbd_type,
            BTreeMap::from([("timer".to_string(), 1)])
        );
        assert_eq!(outcome.report.gates.degraded, 0);
        assert_eq!(
            outcome.report.dropped.metadata_keys,
            BTreeMap::from([("bad key".to_string(), 1)])
        );
        let planned = &outcome.gates[0];
        assert_eq!(planned.fields.type_, "timer");
        assert_eq!(planned.fields.timeout.as_deref(), Some("30m"));
        assert_eq!(
            planned.metadata,
            BTreeMap::from([("gm.k".to_string(), "v".to_string())])
        );
    }

    #[test]
    fn minted_ids_reach_notes_edges_comments_and_gates() {
        let records = [
            record(
                "pi-rex-mol-aa",
                &[("title", s("A molecule")), ("issue_type", s("molecule"))],
            ),
            record(
                "pi-rex-mol-bb",
                &[
                    ("title", s("A step")),
                    ("issue_type", s("task")),
                    (
                        "comments",
                        json!([{
                            "id": "c0",
                            "author": "ada",
                            "text": "hi",
                            "created_at": RAW_T1
                        }]),
                    ),
                    (
                        "dependencies",
                        json!([
                            {
                                "issue_id": "pi-rex-mol-bb",
                                "depends_on_id": "pi-rex-mol-aa",
                                "type": "parent-child",
                                "created_at": RAW_T1,
                                "created_by": "ada",
                                "metadata": "{}"
                            },
                            {
                                "issue_id": "pi-rex-mol-bb",
                                "depends_on_id": "pi-rex-gt",
                                "type": "blocks",
                                "created_at": RAW_T1,
                                "created_by": "ada",
                                "metadata": "{}"
                            }
                        ]),
                    ),
                ],
            ),
            record(
                "pi-rex-gt",
                &[
                    ("title", s("Gate")),
                    ("issue_type", s("gate")),
                    ("await_type", s("human")),
                ],
            ),
        ];
        let outcome = plan(&records, &StoreState::default(), "pi-rex", false);
        assert!(
            outcome.report.problems.is_empty(),
            "{:?}",
            outcome.report.problems
        );
        assert_eq!(outcome.notes.len(), 2);
        let root = outcome
            .notes
            .iter()
            .find(|note| note.labels.contains(&"bd-id:pi-rex-mol-aa".to_string()))
            .expect("the molecule root note");
        let step = outcome
            .notes
            .iter()
            .find(|note| note.labels.contains(&"bd-id:pi-rex-mol-bb".to_string()))
            .expect("the step note");
        assert_ne!(root.id, "pi-rex-mol-aa");
        assert_ne!(step.id, "pi-rex-mol-bb");
        assert_eq!(root.type_, "molecule");
        assert_eq!(
            step.labels
                .iter()
                .filter(|l| *l == "bd-id:pi-rex-mol-bb")
                .count(),
            1
        );

        let parent_of = outcome
            .edges
            .iter()
            .find(|edge| edge.type_ == "PARENT_OF")
            .expect("a PARENT_OF edge");
        assert_eq!(parent_of.from, root.id);
        assert_eq!(parent_of.to, step.id);

        assert_eq!(outcome.comments.len(), 1);
        assert_eq!(outcome.comments[0].id, comment_id(&step.id, "c0", 0));
        assert_eq!(outcome.comments[0].issue, step.id);

        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(
            outcome.gates[0].id,
            crate::convert::gate_id("pi-rex-gt", &step.id, 0)
        );
        assert_eq!(outcome.gates[0].issue, step.id);

        assert_eq!(outcome.report.minted.count, 2);
        assert_eq!(
            outcome.report.minted.by_reason,
            BTreeMap::from([
                ("molecule_root".to_string(), 1),
                ("molecule_step".to_string(), 1),
            ])
        );
        assert_eq!(outcome.report.created.molecules, 1);
        assert_eq!(outcome.report.created.molecule_steps, 1);
    }

    #[test]
    fn a_rerun_finds_minted_records_by_their_bd_id_label() {
        let mut state = StoreState::default();
        state
            .issue_bd_ids
            .insert("bd-id:pi-rex-mol-aa".to_string(), "pi-rex-zz11".to_string());
        let records = [record(
            "pi-rex-mol-aa",
            &[
                ("title", s("A molecule")),
                ("issue_type", s("molecule")),
                (
                    "comments",
                    json!([{
                        "id": "c0",
                        "author": "ada",
                        "text": "hi",
                        "created_at": RAW_T1
                    }]),
                ),
            ],
        )];
        let outcome = plan(&records, &state, "pi-rex", false);
        assert!(outcome.report.problems.is_empty());
        assert!(outcome.notes.is_empty());
        assert_eq!(outcome.report.existing_skipped.issues, 1);
        assert_eq!(outcome.report.minted.count, 0);
        assert_eq!(outcome.comments.len(), 1);
        assert_eq!(outcome.comments[0].issue, "pi-rex-zz11");
        assert_eq!(outcome.comments[0].id, comment_id("pi-rex-zz11", "c0", 0));
    }

    #[test]
    fn a_rerun_into_a_grown_store_mints_the_same_ids() {
        let records = [record(
            "pi-rex-mol-aa",
            &[("title", s("A molecule")), ("issue_type", s("molecule"))],
        )];
        let empty = plan(&records, &StoreState::default(), "pi-rex", false);
        let mut grown = StoreState::default();
        for index in 0..2_000 {
            grown.issue_ids.insert(format!("pi-rex-x{index:04}"));
        }
        let rerun = plan(&records, &grown, "pi-rex", false);
        assert_eq!(empty.notes.len(), 1);
        assert_eq!(rerun.notes.len(), 1);
        assert_eq!(rerun.notes[0].id, empty.notes[0].id);
        assert_ne!(rerun.notes[0].id, "pi-rex-mol-aa");

        // The combined case: the grown store also holds the note the first
        // run minted, found by its `bd-id:` label, so the re-run creates
        // nothing and skips it as existing.
        let minted = empty.notes[0].id.clone();
        grown.issue_ids.insert(minted.clone());
        grown
            .issue_bd_ids
            .insert("bd-id:pi-rex-mol-aa".to_string(), minted);
        let again = plan(&records, &grown, "pi-rex", false);
        assert!(again.notes.is_empty(), "{:?}", again.notes);
        assert_eq!(again.report.existing_skipped.issues, 1);
        assert_eq!(again.report.minted.count, 0);
    }

    #[test]
    fn a_foreign_prefix_is_a_bad_id_problem_and_nothing_is_created() {
        let records = [record("bd-abc", &[("title", s("Foreign"))])];
        let blocked = plan(&records, &StoreState::default(), "pi-rex", false);
        assert_eq!(blocked.report.problems.len(), 1);
        assert_eq!(blocked.report.problems[0].code, "bad_id");
        assert_eq!(blocked.report.problems[0].id, "bd-abc");
        assert!(
            blocked.report.problems[0]
                .detail
                .contains("rbd init --prefix bd"),
            "{}",
            blocked.report.problems[0].detail
        );
        assert!(blocked.blocked);
        assert!(blocked.notes.is_empty());
        assert_eq!(blocked.report.created.issues, 0);
        assert_eq!(blocked.report.minted.count, 0);

        let skipped = plan(&records, &StoreState::default(), "pi-rex", true);
        assert!(!skipped.blocked);
        assert!(skipped.notes.is_empty());
        assert_eq!(skipped.report.problems.len(), 1);
    }

    #[test]
    fn zero_blocked_counts_zeroes_minted() {
        let mut report = ConversionReport {
            created: CreatedReport {
                issues: 3,
                molecules: 1,
                molecule_steps: 1,
                ..CreatedReport::default()
            },
            minted: MintedReport {
                count: 3,
                by_reason: BTreeMap::from([
                    ("issue".to_string(), 1),
                    ("molecule_root".to_string(), 1),
                    ("molecule_step".to_string(), 1),
                ]),
            },
            templates: 1,
            ..ConversionReport::default()
        };
        report.zero_blocked_counts();
        assert_eq!(report.created, CreatedReport::default());
        assert_eq!(report.minted, MintedReport::default());
        assert_eq!(report.minted.count, 0);
        assert!(report.minted.by_reason.is_empty());
        assert_eq!(report.templates, 0);
    }

    #[test]
    fn body_marker_lines_are_escaped_in_every_written_body_text_and_counted_per_record() {
        let records = [
            record(
                "pi-rex-b9y",
                &[
                    ("title", s("Review the flow")),
                    ("description", s("## Acceptance criteria\nbody")),
                    ("acceptance_criteria", s("acc")),
                    (
                        "comments",
                        json!([{
                            "id": "c0",
                            "author": "ada",
                            "text": "## notes\nc",
                            "created_at": "2026-12-28T18:56:06Z"
                        }]),
                    ),
                    (
                        "dependencies",
                        json!([{
                            "issue_id": "pi-rex-b9y",
                            "depends_on_id": "pi-rex-gt1",
                            "type": "blocks",
                            "created_at": RAW_T1,
                            "created_by": "ada",
                            "metadata": "{}"
                        }]),
                    ),
                ],
            ),
            record(
                "pi-rex-ve8",
                &[
                    ("title", s("Second")),
                    ("description", s("## Acceptance\nbody")),
                    ("acceptance_criteria", s("acc")),
                ],
            ),
            record(
                "pi-rex-gt1",
                &[
                    ("title", s("A gate")),
                    ("issue_type", s("gate")),
                    ("await_type", s("human")),
                    ("description", s("Intro\n## notes\ngate notes")),
                ],
            ),
            memory("pi-rex-mem", "## design\nmem"),
        ];
        let outcome = plan(&records, &StoreState::default(), "pi-rex", false);
        assert!(
            outcome.report.problems.is_empty(),
            "{:?}",
            outcome.report.problems
        );
        let note = |id: &str| -> &PlannedNote {
            outcome
                .notes
                .iter()
                .find(|note| note.id == id)
                .unwrap_or_else(|| panic!("note {id} planned: {:?}", outcome.notes))
        };
        let b9y = note("pi-rex-b9y");
        assert_eq!(
            b9y.description.as_deref(),
            Some(" ## Acceptance criteria\nbody")
        );
        assert_eq!(b9y.acceptance.as_deref(), Some("acc"));
        assert_eq!(outcome.comments.len(), 1);
        assert_eq!(outcome.comments[0].text, " ## notes\nc");
        assert_eq!(
            note("pi-rex-ve8").description.as_deref(),
            Some(" ## Acceptance\nbody")
        );
        assert_eq!(outcome.gates.len(), 1);
        assert_eq!(
            outcome.gates[0].reason,
            "A gate\n\nIntro\n## notes\ngate notes\n\nbd gate pi-rex-gt1: await_type=human"
        );
        assert_eq!(outcome.memories.len(), 1);
        assert_eq!(outcome.memories[0].text, " ## design\nmem");
        assert_eq!(
            outcome.report.notes.heading_escaped, 3,
            "two issues and the memory line: {:?}",
            outcome.report.notes
        );
    }

    #[test]
    fn every_body_field_of_a_note_and_a_wisp_is_escaped() {
        let records = [
            record(
                "bd-flds",
                &[
                    ("title", s("All four")),
                    ("description", s("## description\nd")),
                    ("design", s("## design\ng")),
                    ("acceptance_criteria", s("## acceptance\na")),
                    ("notes", s("## NOTES\nn")),
                ],
            ),
            record(
                "bd-wisp-m",
                &[
                    ("title", s("Wisp body")),
                    ("ephemeral", json!(true)),
                    ("description", s("# heading\n## notes\nw")),
                    ("design", s("### Acceptance\nkept")),
                ],
            ),
        ];
        let outcome = plan_of(&records, &StoreState::default(), false);
        assert!(
            outcome.report.problems.is_empty(),
            "{:?}",
            outcome.report.problems
        );
        let issue = &outcome.notes[0];
        assert_eq!(issue.description.as_deref(), Some(" ## description\nd"));
        assert_eq!(issue.design.as_deref(), Some(" ## design\ng"));
        assert_eq!(issue.acceptance.as_deref(), Some(" ## acceptance\na"));
        assert_eq!(issue.notes.as_deref(), Some(" ## NOTES\nn"));
        let wisp = outcome
            .notes
            .iter()
            .find(|note| note.label == "Wisp")
            .expect("the wisp note");
        assert_eq!(wisp.description.as_deref(), Some("# heading\n ## notes\nw"));
        assert_eq!(wisp.design.as_deref(), Some("### Acceptance\nkept"));
        assert_eq!(
            outcome.report.notes.heading_escaped, 2,
            "{:?}",
            outcome.report.notes
        );
    }

    #[test]
    fn records_that_write_nothing_new_count_no_escaped_heading() {
        let state = StoreState {
            issue_ids: id_set(&["bd-old"]),
            wisp_bd_ids: BTreeMap::from([("bd-id:bd-w-old".to_string(), "bd-w-abc".to_string())]),
            memory_texts: BTreeMap::from([("bd-known".to_string(), " ## design\nmem".to_string())]),
            ..StoreState::default()
        };
        let records = [
            // Skipped as existing with no new text to write.
            record(
                "bd-old",
                &[("title", s("Old")), ("description", s("## notes\nbody"))],
            ),
            // A repeated wisp, skipped as existing.
            record(
                "bd-w-old",
                &[
                    ("title", s("Old wisp")),
                    ("ephemeral", json!(true)),
                    ("description", s("## notes\nwisp")),
                ],
            ),
            // An orphan gate: no converted issue depends on it.
            record(
                "bd-orphan-gate",
                &[
                    ("title", s("Orphan")),
                    ("issue_type", s("gate")),
                    ("description", s("Intro\n## notes\nbody")),
                ],
            ),
            // A preflight problem record (bad priority).
            record(
                "bd-badpri",
                &[
                    ("title", s("Bad priority")),
                    ("priority", json!(9)),
                    ("description", s("## notes\nbody")),
                ],
            ),
            // A memory whose escaped text is already in the store.
            memory("bd-known", "## design\nmem"),
        ];
        let outcome = plan_of(&records, &state, false);
        assert_eq!(
            outcome.report.problems.len(),
            1,
            "{:?}",
            outcome.report.problems
        );
        assert!(outcome.notes.is_empty());
        assert!(outcome.gates.is_empty());
        assert!(outcome.memories.is_empty());
        assert_eq!(
            outcome.report.notes.heading_escaped, 0,
            "{:?}",
            outcome.report.notes
        );
    }
}
