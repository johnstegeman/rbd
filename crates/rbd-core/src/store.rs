//! `open_store` is the only place relate is opened.

use std::path::{Path, PathBuf};

use relate::{
    Connection, Database, MarkdownBodyProperties, OpenMode as RelateOpenMode, OpenOptions,
    SnapshotCodecKind,
};

use crate::error::{Error, Result};

/// The names of the markdown vault's body properties, in the order the codec
/// stores them: `description` is the bare note body, the rest render as
/// `## <name>` sections (ADR 0001, decision 3). Anything that inspects body
/// text for a section marker (`convert-from-bd` does) iterates this slice.
pub const BODY_PROPERTY_NAMES: &[&str] = &["description", "design", "acceptance", "notes"];

/// [`BODY_PROPERTY_NAMES`] joined the way `MarkdownBodyProperties::parse`
/// reads them; `body_properties_match_the_name_list` pins the two together.
pub const BODY_PROPERTIES: &str = "description,design,acceptance,notes";

/// How a store is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// Load once and refuse every mutation. Relate's `OpenMode::ReadOnly`; it
    /// does not take the writer lease and does not create a missing store.
    ReadOnly,
    /// The writable owner: takes relate's writer lease and checkpoints on
    /// close.
    Writable,
}

/// An open store. Closing it checkpoints the pending writes (writable opens
/// only), which is when relate writes its notes. A body refusal at the
/// checkpoint discards relate's cache directory (`.relate/`) so the offline
/// notes stay the source of truth and the refused commit is not replayed.
pub struct Store {
    db: Option<Database>,
    path: PathBuf,
    mode: OpenMode,
    closed: bool,
}

fn open_options(mode: OpenMode) -> OpenOptions {
    OpenOptions {
        snapshot_codec: Some(SnapshotCodecKind::Markdown),
        markdown_body_properties: Some(
            MarkdownBodyProperties::parse(BODY_PROPERTIES).expect("valid body properties"),
        ),
        mode: match mode {
            OpenMode::Writable => RelateOpenMode::Writable,
            OpenMode::ReadOnly => RelateOpenMode::ReadOnly,
        },
        ..OpenOptions::default()
    }
}

/// Relate 1.7.0's `Display` for `relate::Error::Conflict`, the write-write
/// conflict `map_relate_error` turns into an `Unexpected` message. The write
/// path recognises it by this text to retry the whole command (spec section 8).
const RELATE_WRITE_CONFLICT: &str = "write-write conflict";

/// Map a relate error to the rbd error vocabulary: relate's lock is `Busy`
/// (retryable), a missing store is `NotFound`, everything else is unexpected.
pub(crate) fn map_relate_error(err: relate::Error) -> Error {
    match err.unlocated() {
        relate::Error::Locked(message) => Error::Busy(message.clone()),
        relate::Error::StoreNotFound { detail } => Error::NotFound(
            detail
                .clone()
                .unwrap_or_else(|| "store not found".to_string()),
        ),
        _ => Error::Unexpected(err.to_string()),
    }
}

/// The body refusal in relate's message (relate spells every body error
/// `"body: "`), as [`Error::Validation`] (exit 6, ADR 0023) naming the body
/// property or the note path the message carries; `None` for any other
/// message. It needs no open store, so the open path uses it too — relate's
/// loader parses note bodies, so a hand-edited or unescaped note with a
/// duplicated section is refused at open, not only at a checkpoint.
/// [`map_write_error`] adds the note's body properties when a database is at
/// hand.
fn body_error(message: &str) -> Option<Error> {
    if !message.contains("body: ") {
        return None;
    }
    if let Some(name) = body_property_in(message) {
        return Some(Error::Validation(format!(
            "body text refused: {message} (property {name})"
        )));
    }
    Some(match note_path_in(message) {
        Some(node) => Error::Validation(format!("body text refused: {message} (note {node})")),
        None => Error::Validation(format!("body text refused: {message}")),
    })
}

/// The body property a relate message names (`'<name>'`), when it names one.
fn body_property_in(message: &str) -> Option<&'static str> {
    BODY_PROPERTY_NAMES
        .iter()
        .copied()
        .find(|name| quoted_in(message, name))
}

/// True when `message` carries `'<name>'`: the allocation-free check behind
/// [`body_property_in`].
fn quoted_in(message: &str, name: &str) -> bool {
    message.match_indices('\'').any(|(open, _)| {
        message[open + 1..]
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with('\''))
    })
}

/// Map a relate error from opening the store: a body refusal from the loader's
/// body parse is [`Error::Validation`] like a write-side one; everything else
/// goes to [`map_relate_error`].
fn map_open_error(err: relate::Error) -> Error {
    let message = err.to_string();
    body_error(&message).unwrap_or_else(|| map_relate_error(err))
}

/// Map a relate error from a write-side checkpoint to rbd's vocabulary: a
/// body refusal is [`Error::Validation`] (exit 6, ADR 0023) naming the
/// property, or — when the message names only the note — the body properties
/// the note carries; everything else goes to [`map_relate_error`].
pub(crate) fn map_write_error(db: &Database, err: relate::Error) -> Error {
    let message = err.to_string();
    let Some(fallback) = body_error(&message) else {
        return map_relate_error(err);
    };
    if let Some(name) = body_property_in(&message) {
        return Error::Validation(format!("body text refused: {message} (property {name})"));
    }
    if let Some(node) = note_path_in(&message) {
        if let Some(names) = body_properties_of(db, &node) {
            if !names.is_empty() {
                return Error::Validation(format!(
                    "body text refused: {message} (body properties of {node}: {})",
                    names.join(", ")
                ));
            }
        }
    }
    fallback
}

/// The note path relate's message names (`<Label>/<name>.md`), when it names
/// one of the four labels that carry body text.
fn note_path_in(message: &str) -> Option<String> {
    const LABELS: [(&str, &str); 4] = [
        ("Issue", "Issue/"),
        ("Wisp", "Wisp/"),
        ("Comment", "Comment/"),
        ("Memory", "Memory/"),
    ];
    for (index, _) in message.char_indices() {
        let rest = &message[index..];
        let Some((label, after)) = LABELS
            .iter()
            .find_map(|(label, prefix)| rest.strip_prefix(*prefix).map(|after| (*label, after)))
        else {
            continue;
        };
        if let Some(previous) = message[..index].chars().next_back() {
            if previous.is_alphanumeric() || previous == '_' {
                continue;
            }
        }
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, ':' | ',' | ';' | ')' | '"' | '\''))
            .unwrap_or(after.len());
        let Some(name) = after[..end].strip_suffix(".md") else {
            continue;
        };
        if !name.is_empty() && !name.contains('/') {
            return Some(format!("{label}/{name}.md"));
        }
    }
    None
}

/// The body properties the named note carries, in [`BODY_PROPERTY_NAMES`]
/// order. `None` when the note cannot be read (then the caller falls back to
/// relate's own message alone).
fn body_properties_of(db: &Database, note_path: &str) -> Option<Vec<&'static str>> {
    let (label, file) = note_path.split_once('/')?;
    debug_assert!(
        matches!(label, "Issue" | "Wisp" | "Comment" | "Memory"),
        "the note label {label} carries no body property"
    );
    let name = file.strip_suffix(".md")?;
    let mut conn = db.connect().ok()?;
    let mut params = std::collections::BTreeMap::new();
    params.insert("name".to_string(), relate::Value::String(name.into()));
    let result = conn
        .query_with_params(
            &format!(
                "MATCH (n:{label} {{name: $name}}) \
                 RETURN n.description, n.design, n.acceptance, n.notes"
            ),
            params,
        )
        .ok()?;
    let row = result.rows.first()?;
    Some(
        BODY_PROPERTY_NAMES
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                row.get(*index)
                    .is_some_and(|value| matches!(value, relate::Value::String(_)))
            })
            .map(|(_, name)| *name)
            .collect(),
    )
}

/// Delete relate's cache directory (`.relate/`) when it exists, so the next
/// open rebuilds the graph from the notes; no note file is touched. This is
/// the same cache `rbd doctor --fix` discards.
pub(crate) fn discard_relate_cache(data: &Path) -> Result<()> {
    let sidecar = data.join(".relate");
    if sidecar.is_dir() {
        std::fs::remove_dir_all(&sidecar).map_err(|err| {
            Error::Unexpected(format!("cannot remove {}: {err}", sidecar.display()))
        })?;
    }
    Ok(())
}

/// After a body refusal at the checkpoint (ADR 0023), discard relate's cache
/// directory (`.relate/`). Relate has already appended the refused commit to
/// its WAL and hands the dirty ids back to the next checkpoint, so without
/// this the next open would replay the refused node and refuse every later
/// checkpoint. The failed checkpoint wrote no note, so the notes are the last
/// good state. A removal failure is folded into the validation error (the
/// validation remains the message) so it is never silent.
fn discard_after_body_refusal(err: Error, data: &Path) -> Error {
    if !matches!(err, Error::Validation(_)) {
        return err;
    }
    match discard_relate_cache(data) {
        Ok(()) => err,
        Err(remove) => Error::Validation(format!(
            "{} (the relate cache could not be discarded: {})",
            err.message(),
            remove.message()
        )),
    }
}

/// Open the markdown store at `path`.
pub fn open_store(path: &Path, mode: OpenMode) -> Result<Store> {
    if mode == OpenMode::ReadOnly && !path.exists() {
        // Relate's read-only open of a missing store is a generic storage
        // error; rbd reports it as not found (exit 3, spec section 5).
        return Err(Error::NotFound(format!("no store at {}", path.display())));
    }
    let uri = path.to_str().ok_or_else(|| {
        Error::Unexpected(format!("store path is not valid UTF-8: {}", path.display()))
    })?;
    let db = Database::open_with(uri, open_options(mode)).map_err(map_open_error)?;
    Ok(Store {
        db: Some(db),
        path: path.to_path_buf(),
        mode,
        closed: false,
    })
}

impl Store {
    /// The mode this store was opened with.
    pub fn mode(&self) -> OpenMode {
        self.mode
    }

    /// A fresh connection to the graph.
    pub fn connect(&self) -> Result<Connection> {
        self.database()?
            .connect()
            .map_err(|e| Error::Unexpected(e.to_string()))
    }

    /// The relate handle, while the store is open.
    fn database(&self) -> Result<&Database> {
        self.db
            .as_ref()
            .ok_or_else(|| Error::Unexpected("the store is closed".to_string()))
    }

    /// Checkpoint so relate writes its notes, then release the store. On any
    /// checkpoint failure `closed` is set first, so `Drop` does not retry the
    /// checkpoint.
    pub fn close(mut self) -> Result<()> {
        if self.mode == OpenMode::Writable {
            if let Some(db) = self.db.take() {
                if let Err(err) = db.checkpoint_if_pending() {
                    let mapped = map_write_error(&db, err);
                    // Drop the relate handle before discarding its cache: the
                    // refused commit is in the WAL and relate would replay it
                    // into the next open (ADR 0023).
                    drop(db);
                    self.closed = true;
                    return Err(discard_after_body_refusal(mapped, &self.path));
                }
            }
        }
        self.closed = true;
        Ok(())
    }

    /// Relate's explicit checkpoint: writes every note in its canonical form,
    /// even when nothing is pending (design section 1). Unlike [`Store::close`],
    /// which only writes pending changes, this rewrites a hand-edited
    /// non-canonical note. A read-only store cannot be checkpointed.
    pub fn checkpoint_explicit(&mut self) -> Result<()> {
        match self.mode {
            OpenMode::ReadOnly => {
                return Err(Error::Unexpected(
                    "cannot checkpoint a read-only store".to_string(),
                ));
            }
            OpenMode::Writable => {}
        }
        let result = self.database()?.checkpoint();
        match result {
            Ok(()) => Ok(()),
            Err(err) => {
                let mapped = map_write_error(self.database()?, err);
                if matches!(mapped, Error::Validation(_)) {
                    // Drop the relate handle before discarding its cache (see
                    // [`Store::close`]).
                    self.db = None;
                    self.closed = true;
                    return Err(discard_after_body_refusal(mapped, &self.path));
                }
                Err(mapped)
            }
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // Safety net: a caller that forgot `close` still writes its notes.
        // A pending-less checkpoint writes nothing, so this is free after an
        // explicit close.
        if !self.closed && self.mode == OpenMode::Writable {
            if let Some(db) = &self.db {
                let _ = db.checkpoint_if_pending();
            }
        }
    }
}

/// How many times a relate write-write conflict retries the whole command
/// before the conflict is reported (spec section 8).
pub(crate) const WRITE_CONFLICT_RETRIES: u32 = 3;

/// How many times a read tries to rebuild a missing `.relate/` sidecar before
/// giving up (design: docs/design/lock-and-claim.md section 3).
const SIDECAR_REBUILDS: u32 = 2;

/// True when `err` is relate's write-write conflict, which retries the whole
/// command under the exclusive lock.
pub(crate) fn is_write_conflict(err: &Error) -> bool {
    matches!(err, Error::Unexpected(message) if message == RELATE_WRITE_CONFLICT)
}

/// Run `f` inside one writable transaction on the store at `data`, commit it,
/// close the store so relate checkpoints its notes, and return `f`'s value.
/// An error rolls the transaction back and leaves the store unchanged.
///
/// The whole command holds the exclusive `.rbd/lock` from before the open to
/// after the close, on every exit path (the guard owns the open lock file and
/// drops last). One wait deadline, taken at the start of the call, bounds
/// every lock acquisition and every relate-`Locked` retry inside it. A relate
/// write-write conflict retries the whole command up to
/// [`WRITE_CONFLICT_RETRIES`] times with a short random delay.
pub fn with_store_write<T>(
    data: &Path,
    mut f: impl FnMut(&mut Connection) -> Result<T>,
) -> Result<T> {
    refuse_unfinished_merge(data)?;
    let deadline = crate::lock::LockDeadline::start()?;
    let mut retries = 0;
    loop {
        match write_once(data, &deadline, &mut f) {
            Ok(value) => return Ok(value),
            Err(err) if is_write_conflict(&err) && retries < WRITE_CONFLICT_RETRIES => {
                retries += 1;
                crate::lock::sleep_short_random();
            }
            Err(err) => return Err(err),
        }
    }
}

/// Refuse to write into a data work tree whose sync merge is unfinished
/// (design section 10): a checkpoint would write notes into a half-merged
/// tree. One cheap check, no vault walk; reads are not guarded. The message
/// is the documented one (exit 6).
pub(crate) fn refuse_unfinished_merge(data: &Path) -> Result<()> {
    if data.join(".git").join("MERGE_HEAD").exists() {
        return Err(Error::Validation(UNFINISHED_MERGE_MESSAGE.to_string()));
    }
    Ok(())
}

/// The refusal of a write into a half-merged data work tree (design
/// section 10).
const UNFINISHED_MERGE_MESSAGE: &str = "a sync merge is unfinished; run `rbd sync` or `rbd doctor`";

/// One attempt of [`with_store_write`]: exclusive lock, open, one
/// transaction, close, release.
fn write_once<T>(
    data: &Path,
    deadline: &crate::lock::LockDeadline,
    f: &mut impl FnMut(&mut Connection) -> Result<T>,
) -> Result<T> {
    let guard = crate::lock::exclusive(data, deadline)?;
    let store = open_within(data, OpenMode::Writable, deadline)?;
    let mut conn = store.connect()?;
    conn.begin().map_err(map_relate_error)?;
    let value = match f(&mut conn) {
        Ok(value) => {
            if let Err(err) = conn.commit() {
                let _ = conn.rollback();
                return Err(map_relate_error(err));
            }
            drop(conn);
            store.close()?;
            value
        }
        Err(err) => {
            let _ = conn.rollback();
            // The store is dropped (nothing pending after the rollback) before
            // the guard, its drop runs before the guard's.
            return Err(err);
        }
    };
    drop(guard);
    Ok(value)
}

/// Run `f` against a read-only open of the store at `data` under the shared
/// `.rbd/lock`.
///
/// A missing `.relate/` sidecar (a fresh clone of the data branch, or after
/// `doctor --fix`) cannot be read: relate's read-only open needs it. The read
/// then drops its shared lock, takes the exclusive lock, opens the store
/// writable once and closes it (this rebuilds the sidecar from the notes),
/// and tries again with a fresh shared lock, at most [`SIDECAR_REBUILDS`]
/// times. One wait deadline, taken at the start of the call, bounds all of
/// it.
pub fn with_store_read<T>(data: &Path, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
    let deadline = crate::lock::LockDeadline::start()?;
    let mut rebuilds = 0;
    loop {
        let guard = crate::lock::shared(data, &deadline)?;
        if !sidecar_exists(data) {
            drop(guard);
            if rebuilds >= SIDECAR_REBUILDS {
                return Err(Error::Unexpected(format!(
                    "the store at {} has no .relate sidecar and it could not be rebuilt",
                    data.display()
                )));
            }
            rebuilds += 1;
            let rebuild_guard = crate::lock::exclusive(data, &deadline)?;
            let store = open_within(data, OpenMode::Writable, &deadline)?;
            store.close()?;
            drop(rebuild_guard);
            continue;
        }
        let store = open_within(data, OpenMode::ReadOnly, &deadline)?;
        let mut conn = store.connect()?;
        let value = f(&mut conn);
        drop(conn);
        store.close()?;
        drop(guard);
        return value;
    }
}

/// True when the relate sidecar directory exists under the data directory.
fn sidecar_exists(data: &Path) -> bool {
    data.join(".relate").is_dir()
}

/// Open the store at `data`, retrying relate's `Locked` (something outside
/// rbd has the store open) inside the command's one wait deadline. A relate
/// lock that outlasts the deadline is `Busy` (exit 5).
pub(crate) fn open_within(
    data: &Path,
    mode: OpenMode,
    deadline: &crate::lock::LockDeadline,
) -> Result<Store> {
    let mut sleep_ms = 10;
    loop {
        match open_store(data, mode) {
            Ok(store) => return Ok(store),
            Err(Error::Busy(message)) => {
                if deadline.expired() {
                    return Err(Error::Busy(format!(
                        "the relate store at {} is locked by something outside rbd ({message}); gave up after {} ms",
                        data.display(),
                        deadline.wait_ms()
                    )));
                }
                crate::lock::sleep_jittered(sleep_ms, deadline);
                sleep_ms = (sleep_ms * 2).min(50);
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_properties_match_the_name_list() {
        assert_eq!(BODY_PROPERTIES, BODY_PROPERTY_NAMES.join(","));
        assert_eq!(
            BODY_PROPERTY_NAMES[0], "description",
            "the first property is the bare note body"
        );
    }
}
