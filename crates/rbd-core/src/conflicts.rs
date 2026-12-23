//! `conflicts.jsonl` (design section 6): the local, append-only record of what
//! a merge, a validation pass or a sync changed. Every record is one JSON
//! object on one line, in the shape the driver, sync, validation and `doctor`
//! share. The file is local to the clone — never committed — and is only ever
//! appended to; `doctor --clear-conflicts` truncates it.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// The record file's name inside the store directory.
pub const CONFLICTS_FILE: &str = "conflicts.jsonl";

/// One line of `conflicts.jsonl`: what a merge or a fix decided, what it kept
/// and what it lost.
///
/// `at`, `sync` and `actor` are filled by whoever appends the record: the
/// merge driver leaves them empty (the caller of [`crate::merge::merge_notes`]
/// sets them), and sync's own records carry the merge commit's sha in `sync`.
/// `kind` is one of the record kinds design section 6 lists (`field`, `claim`,
/// `claim_over_release`, `delete_modify`, `id_collision`, `cycle_fixed`,
/// `two_parents_fixed`, `stub_removed`, `wisp_edge_removed`, `claim_normalised`,
/// `bad_id`). `id` is the note's id; `field` names the property in conflict
/// (`None` for a record that is not about one property); `kept` and `lost` are
/// the values that won and lost; `detail` carries whatever else the kind needs.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ConflictRecord {
    pub at: String,
    pub sync: String,
    pub actor: String,
    pub kind: String,
    pub id: String,
    pub field: Option<String>,
    pub kept: serde_json::Value,
    pub lost: serde_json::Value,
    pub detail: serde_json::Value,
}

/// The store's record file: `<store>/conflicts.jsonl`.
pub fn conflicts_path(store: &Path) -> PathBuf {
    store.join(CONFLICTS_FILE)
}

/// Append one record to the store's `conflicts.jsonl` as a single JSON line.
///
/// The file is created when it does not exist yet; nothing already in it is
/// touched (append only). One short line is atomic enough for the driver,
/// which does not take the store lock (design section 5).
pub fn append_conflict(store: &Path, record: &ConflictRecord) -> Result<()> {
    let path = conflicts_path(store);
    let line = serde_json::to_string(record)
        .map_err(|err| Error::Unexpected(format!("cannot serialize a conflict record: {err}")))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|err| {
            Error::Unexpected(format!("cannot open {} for append: {err}", path.display()))
        })?;
    // `writeln!` writes `\n` on every platform, so the file is LF everywhere.
    writeln!(file, "{line}")
        .map_err(|err| Error::Unexpected(format!("cannot append to {}: {err}", path.display())))
}

/// Every record in the store's `conflicts.jsonl`, in the order written.
///
/// A store with no `conflicts.jsonl` has no records. An empty file has none
/// either. A line that is not a [`ConflictRecord`] is `Error::Unexpected`: a
/// damaged record file is not something to silently skip.
pub fn read_conflicts(store: &Path) -> Result<Vec<ConflictRecord>> {
    let path = conflicts_path(store);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(Error::Unexpected(format!(
                "cannot read {}: {err}",
                path.display()
            )))
        }
    };
    let mut records = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record: ConflictRecord = serde_json::from_str(line).map_err(|err| {
            Error::Unexpected(format!(
                "{} line {} is not a conflict record: {err}",
                path.display(),
                index + 1
            ))
        })?;
        records.push(record);
    }
    Ok(records)
}
