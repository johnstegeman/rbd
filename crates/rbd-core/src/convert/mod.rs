//! Conversion of a bd store into rbd (`rbd convert-from-bd`; contract
//! `docs/design/convert-from-bd.md` sections 2 to 8).
//!
//! The module has two layers. The pure mapping layer (no store and no
//! process) reads a bd export (JSONL), classifies each issue line and maps
//! bd's status, type, priority, timestamp, label, title, dropped-field,
//! dependency and gate tables onto rbd's, applies the six edge rules to the
//! dependency candidates, derives the gates the converted issues hold, plans
//! the comments, wisps and memories, runs the preflight, and assembles the
//! plan and the report of contract section 8. Built on top of it is the
//! store and process layer: the store reader and writer of contract section 9
//! and the `bd export` subprocess of contract section 1.
//!
//! The implementation is split by layer: `reader` reads and parses the export,
//! `mapping` holds the issue tables, `edges` the dependency mapping and the six
//! edge rules, `gates` the derived gates, `metadata` the bd metadata
//! flattening, `ids` the keep-or-mint id map, `markers` the body-section
//! marker-line rule, `plan` the report types and the planner, and `store` the
//! store reader and writer and the `bd export` subprocess.

mod edges;
mod gates;
mod ids;
mod mapping;
mod markers;
mod metadata;
mod plan;
mod reader;
mod store;

pub use edges::{
    map_dependency, merge_metadata, plan_edges, DepMapping, DependencyCandidate, EdgeCounts,
    EdgeOutcome, ExistingGate, PlannedEdge, StoreState,
};

pub use ids::{
    plan_ids, IdOutcome, REASON_ISSUE, REASON_MOLECULE_DESCENDANT, REASON_MOLECULE_ROOT,
    REASON_MOLECULE_STEP,
};

pub use gates::{
    convert_timeout, gate_id, gate_reason, plan_gates, translate_gate, GateOutcome, PlannedGate,
};

pub use markers::{escape_marker_lines, is_marker_line};

pub use metadata::convert_metadata;

pub use mapping::{
    classify, dropped_fields, is_template_molecule, map_status, map_type, normalise_labels,
    normalise_ts, parse_priority, title_of, Class, StatusMapping,
};

pub use plan::{
    comment_id, plan, wisp_id, ConversionOutcome, ConversionReport, CreatedReport, DroppedEdges,
    DroppedReport, ExistingSkippedReport, GatesReport, InfraSkipped, MemoryConflict,
    MemoryKeyChange, MintedReport, NotesReport, Plan, PlannedComment, PlannedMemory, PlannedNote,
    Problem, SkippedReport, SourceReport,
};

pub use reader::{parse_export, BdComment, BdDependency, BdIssue, Record, CONVERSION_TAG};

pub use store::{
    bd_program, convert_from_bd, read_input, run_bd_export, ConvertInput, ConvertRequest,
};

/// Helpers the `#[cfg(test)]` modules of the submodules share.
#[cfg(test)]
pub(crate) mod test_support {
    use super::edges::DependencyCandidate;
    use super::reader::BdIssue;
    use std::collections::BTreeSet;

    /// The checked-in bd export the conversion tests read.
    pub(crate) const FIXTURE: &str =
        include_str!("../../../../tests/fixtures/convert-from-bd/bd-export.jsonl");

    /// An issue built from a few typed fields, for the table tests.
    pub(crate) fn issue(fields: &[(&str, serde_json::Value)]) -> BdIssue {
        BdIssue {
            id: "bd-a".into(),
            map: fields
                .iter()
                .cloned()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        }
    }

    pub(crate) fn s(value: &str) -> serde_json::Value {
        serde_json::Value::String(value.into())
    }
    /// Three increasing timestamps for ordering the edge-rule tests.
    pub(crate) const T1: &str = "2026-12-28T18:00:00.000Z";
    pub(crate) const T2: &str = "2026-12-28T18:01:00.000Z";
    pub(crate) const T3: &str = "2026-12-28T18:02:00.000Z";

    /// One bd dependency candidate for the edge-rule tests.
    pub(crate) fn candidate(
        issue_id: &str,
        depends_on_id: &str,
        dep_type: &str,
        created_at: &str,
    ) -> DependencyCandidate {
        DependencyCandidate {
            issue_id: issue_id.to_string(),
            depends_on_id: depends_on_id.to_string(),
            dep_type: dep_type.to_string(),
            created_at: created_at.to_string(),
            created_by: Some("dev".to_string()),
            metadata: None,
        }
    }

    /// A set of ids for the converted, gate and wisp endpoint sets.
    pub(crate) fn id_set(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    /// One bd dependency candidate for the gate tests.
    pub(crate) fn dep(
        issue: &str,
        depends_on: &str,
        dep_type: &str,
        at: &str,
    ) -> DependencyCandidate {
        DependencyCandidate {
            issue_id: issue.to_string(),
            depends_on_id: depends_on.to_string(),
            dep_type: dep_type.to_string(),
            created_at: at.to_string(),
            created_by: Some("dev".to_string()),
            metadata: None,
        }
    }

    /// A `blocks` candidate from a gated issue onto its gate.
    pub(crate) fn blocks(issue: &str, gate: &str) -> DependencyCandidate {
        dep(issue, gate, "blocks", T1)
    }
}
