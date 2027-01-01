//! rbd-core: model, store access, readiness, claims, sync, merge and
//! validation for rbd. Every operation lives here; `rbd-cli` and `rbd-mcp`
//! are thin front ends.
pub mod body;
pub mod claims;
pub mod comments;
pub mod config;
pub mod conflicts;
pub mod convert;
pub mod deps;
pub mod doctor;
pub mod driver;
pub mod envelope;
pub mod error;
pub mod export;
pub mod formula;
pub mod gates;
mod git;
pub mod ids;
pub mod init;
pub mod issues;
pub mod lint;
pub mod lock;
pub mod memories;
pub mod merge;
pub mod metadata;
pub mod mol;
pub mod prime;
pub mod readiness;
pub mod resolve;
pub mod stale;
pub mod stats;
pub mod store;
pub mod sync;
pub mod time;
pub mod url;
pub mod validate;
pub mod wisps;
pub use body::escape_body_text;
pub use claims::{claim_issue, release_issue, ClaimResult};
pub use comments::{add_comment, list_comments, Comment, MAX_COMMENT_BYTES};
pub use config::{
    default_prefix, is_store, lint_sections, validate_prefix, Config, CONFIG_FILE, DEFAULT_BRANCH,
    LINT_SECTIONS, LINT_SECTIONS_PREFIX, SCHEMA_VERSION,
};
pub use conflicts::{
    append_conflict, conflicts_path, read_conflicts, ConflictRecord, CONFLICTS_FILE,
};
pub use convert::{
    bd_program, classify, comment_id, convert_from_bd, dropped_fields, gate_id, gate_reason,
    map_dependency, map_status, map_type, merge_metadata, normalise_labels, normalise_ts,
    parse_export, parse_priority, plan, plan_edges, plan_gates, read_input, run_bd_export,
    title_of, wisp_id, BdComment, BdDependency, BdIssue, Class, ConversionOutcome,
    ConversionReport, ConvertInput, ConvertRequest, CreatedReport, DepMapping, DependencyCandidate,
    DroppedEdges, DroppedReport, EdgeCounts, EdgeOutcome, ExistingGate, ExistingSkippedReport,
    GateOutcome, GatesReport, InfraSkipped, MemoryConflict, MemoryKeyChange, NotesReport, Plan,
    PlannedComment, PlannedEdge, PlannedGate, PlannedMemory, PlannedNote, Problem, Record,
    SkippedReport, SourceReport, StatusMapping, StoreState, CONVERSION_TAG,
};
pub use deps::{
    dep_add, dep_list, dep_remove, dependency_cycle_message, find_cycle, find_cycles,
    find_two_parents, parent_edges, precedence_edge, precedence_edges, DepEdge, DEP_TYPES,
};
pub use doctor::{
    clear_conflicts, doctor, doctor_conflicts, doctor_timed, Check, CheckStatus, DoctorOptions,
    DoctorReport, DoctorSummary, DEFAULT_STALE_DAYS,
};
pub use driver::{read_note, render_note, run_merge_driver};
pub use envelope::{Envelope, ErrorBody, Failure, Success};
pub use error::{Error, Result};
pub use export::export_lines;
pub use formula::{
    find_formula, formula_dirs, list_formulas, parse_formula, read_formula_file, resolve,
    split_formula_path, validate_formula_name, Formula, FormulaHit, GateSpec, ResolvedFormula,
    ResolvedStep, Step, VarDef,
};
pub use gates::{
    add_gate, add_gate_fields, list_gates, resolve_gate, update_gate_metadata, validate_fields,
    Gate, GateFieldError, GateFields, GateResolution, GATE_TYPES,
};
pub use git::git_user_name;
pub use ids::{
    child_id, generate_id, generate_wisp_id, hash_length, hash_part, id_shape_reason,
    label_shape_reason, mint_short_id, parse_id, prefix_reason, random_nonce, report_prefix,
    structural_shape_reason, validate_id, wisp_suffix, IdKind, IdShape, MAX_ID_LEN, MAX_PREFIX_LEN,
    MIN_HASH_LEN, MIN_VALID_HASH_LEN, SHORT_ID_LEN,
};
pub use init::{
    init_store, init_store_with, merge_driver_command, quote_shell_word, register_merge_driver,
    InitOptions, InitOutcome, PrefixSource, COMMIT_MESSAGE, DATA_GITATTRIBUTES, DATA_GITIGNORE,
    DATA_ONTOLOGY, ONTOLOGY_FILE, ONTOLOGY_VERSION, STORE_GITIGNORE,
};
pub use issues::{
    close_issue, close_issue_unchecked, close_issues, create_issue, list_issues, reopen_issue,
    reopen_issues, resolve_actor, resolve_issue_id, show_issue, target_summaries, types_help,
    update_issue, update_routed, CloseBatch, CloseWarning, Digest, EdgeRef, EdgeSides, Edges,
    FullIssue, GateRefusal, IdMode, IssueUpdate, ListFilter, NewIssue, Refusal, RefusalError,
    ReopenBatch, TargetKind, TargetSummary, UpdateOutcome, DEFAULT_PRIORITY, DEFAULT_TYPE,
    EDGE_TYPES, MOLECULE_TYPE, STATUSES, TYPES, UPDATABLE_STATUSES,
};
pub use lint::{
    lint_issues, LintFilter, LintReport, LintResult, LintRules, DEFAULT_LINT_SECTION, LINTED_TYPES,
};
pub use lock::{
    exclusive, lock_exclusive, lock_path, lock_shared, shared, LockDeadline, LockGuard,
    DEFAULT_WAIT_MS, LOCK_FILE, WAIT_ENV,
};
pub use memories::{
    derive_key, forget, is_valid_key, list_memories, recall, remember, Memory, RememberOutcome,
    MAX_KEY_LEN, MAX_MEMORY_BYTES,
};
pub use merge::{canonical_text, merge_notes, Note, Prop};
pub use mol::{
    mol_current, mol_pour, mol_ready, mol_show, resolve_molecule_root, CurrentFrame, GateRef,
    IssueRow, MoleculeShow, PourOutcome, PourRequest, PouredStep, Progress, ReadyMolecule,
    ShowStep, StepEntry,
};
pub use prime::{
    prime, PrimeCounts, PrimeMemories, PrimeMemory, PrimeOmitted, PrimeOptions, PrimeOutput,
    PrimeWorkspace, DEFAULT_PRIME_BUDGET, LEAN_CAP, RULES_FULL, RULES_LEAN,
};
pub use readiness::{blocked_issues, ready_issues, BlockedIssue, Reason};
pub use resolve::{
    canonicalize, path_eq, resolve_store, resolve_with, GitCliProbe, GitInfo, GitProbe, Kind,
    ResolveRequest, Resolved, ResolvedBy, WhereOutput,
};
pub use stale::{
    stale_issues, StaleFilter, StaleReport, StaleRow, DEFAULT_STALE_STATUSES, STALE_DEFAULT_DAYS,
    STALE_DEFAULT_LIMIT, STALE_STATUSES,
};
pub use stats::{stats, IssueCounts, Stats, WispCounts};
pub use store::{open_store, with_store_read, with_store_write, OpenMode, Store, BODY_PROPERTIES};
pub use sync::{
    settle_ontology, sync_dry_run, sync_store, DryRunOutcome, SyncOptions, SyncOutcome,
};
pub use time::{
    format_rfc3339_millis, now_rfc3339_millis, now_unix_millis, parse_rfc3339_any_millis,
    parse_rfc3339_millis,
};
pub use url::{redact_url, redact_urls};
pub use validate::validate_store;
pub use wisps::{
    close_wisp, create_wisp, delete_wisp, list_wisps, parse_wisp_age, promote_wisp,
    resolve_wisp_id, show_wisp, wisp_gc, GcOutcome, PromoteOutcome, Wisp, DEFAULT_WISP_GC_AGE,
};
