//! `conflicts.jsonl` (design section 6): the local, append-only record of what
//! a merge, a validation pass or a sync changed. Every record is one JSON
//! object on one line, in the shape the driver, sync, validation and `doctor`
//! share. The file is local to the clone — never committed — and is only ever
//! appended to; `doctor --clear-conflicts` truncates it.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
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
/// which does not take the store lock (design section 5). This is the
/// single-record form for the merge driver; sync appends a whole batch with
/// [`append_conflicts`].
pub fn append_conflict(store: &Path, record: &ConflictRecord) -> Result<()> {
    append_conflicts(store, std::slice::from_ref(record))
}

/// Append a batch of records to the store's `conflicts.jsonl`: one open, one
/// write of every line and one close. The file is created when it does not
/// exist yet; nothing already in it is touched (append only). Each record is
/// one JSON object on one line, LF on every platform.
pub fn append_conflicts(store: &Path, records: &[ConflictRecord]) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    let path = conflicts_path(store);
    let mut text = String::new();
    for record in records {
        let line = serde_json::to_string(record).map_err(|err| {
            Error::Unexpected(format!("cannot serialize a conflict record: {err}"))
        })?;
        text.push_str(&line);
        text.push('\n');
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|err| {
            Error::Unexpected(format!("cannot open {} for append: {err}", path.display()))
        })?;
    file.write_all(text.as_bytes())
        .map_err(|err| Error::Unexpected(format!("cannot append to {}: {err}", path.display())))
}

/// A position in the store's `conflicts.jsonl`: the byte length of the file
/// when the mark was taken. A sync phase takes one under the exclusive lock
/// before it does anything; reading from the mark afterwards returns exactly
/// the records the phase appended — its own and the merge driver's — without
/// re-reading the whole file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConflictsMark {
    offset: u64,
}

impl ConflictsMark {
    /// The current end of the store's record file (0 when there is none).
    pub fn take(store: &Path) -> Result<ConflictsMark> {
        let path = conflicts_path(store);
        match std::fs::metadata(&path) {
            Ok(meta) => Ok(ConflictsMark { offset: meta.len() }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Ok(ConflictsMark { offset: 0 })
            }
            Err(err) => Err(Error::Unexpected(format!(
                "cannot inspect {}: {err}",
                path.display()
            ))),
        }
    }
}

/// Every record appended to the store's `conflicts.jsonl` after `mark`, in
/// the order written. Records already in the file when the mark was taken
/// are not read.
pub fn read_conflicts_since(store: &Path, mark: &ConflictsMark) -> Result<Vec<ConflictRecord>> {
    let path = conflicts_path(store);
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(Error::Unexpected(format!(
                "cannot read {}: {err}",
                path.display()
            )))
        }
    };
    file.seek(SeekFrom::Start(mark.offset))
        .map_err(|err| Error::Unexpected(format!("cannot seek in {}: {err}", path.display())))?;
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|err| Error::Unexpected(format!("cannot read {}: {err}", path.display())))?;
    let mut records = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let record: ConflictRecord = serde_json::from_str(line).map_err(|err| {
            Error::Unexpected(format!(
                "{}: a record appended after byte {} is not a conflict record: {err}",
                path.display(),
                mark.offset
            ))
        })?;
        records.push(record);
    }
    Ok(records)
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
