//! `open_store` is the only place relate is opened.

use std::path::Path;

use relate::{
    Connection, Database, MarkdownBodyProperties, OpenMode as RelateOpenMode, OpenOptions,
    SnapshotCodecKind,
};

use crate::error::{Error, Result};

/// The markdown vault's body properties: `description` is the bare note body,
/// the rest render as `## <name>` sections (ADR 0001, decision 3).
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
/// only), which is when relate writes its notes.
pub struct Store {
    db: Database,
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

/// Map a relate error to the rbd error vocabulary: relate's lock is `Busy`
/// (retryable), a missing store is `NotFound`, everything else is unexpected.
pub(crate) fn map_relate_error(err: relate::Error) -> Error {
    match err {
        relate::Error::Locked(message) => Error::Busy(message),
        relate::Error::StoreNotFound { detail } => {
            Error::NotFound(detail.unwrap_or_else(|| "store not found".to_string()))
        }
        other => Error::Unexpected(other.to_string()),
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
    let db = Database::open_with(uri, open_options(mode)).map_err(map_relate_error)?;
    Ok(Store {
        db,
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
        self.db
            .connect()
            .map_err(|e| Error::Unexpected(e.to_string()))
    }

    /// Checkpoint so relate writes its notes, then release the store.
    pub fn close(mut self) -> Result<()> {
        if self.mode == OpenMode::Writable {
            self.db
                .checkpoint_if_pending()
                .map_err(|e| Error::Unexpected(e.to_string()))?;
        }
        self.closed = true;
        Ok(())
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // Safety net: a caller that forgot `close` still writes its notes.
        // A pending-less checkpoint writes nothing, so this is free after an
        // explicit close.
        if !self.closed && self.mode == OpenMode::Writable {
            let _ = self.db.checkpoint_if_pending();
        }
    }
}

/// Run `f` inside one writable transaction on the store at `data`, commit it,
/// close the store so relate checkpoints its notes, and return `f`'s value.
/// An error rolls the transaction back and leaves the store unchanged.
///
/// Step 3's stub for the shape every mutation uses: open, one transaction,
/// close. Step 5 replaces the TODO with the real `.rbd/lock`.
pub fn with_store_write<T>(data: &Path, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
    // TODO(step 5): hold the exclusive `.rbd/lock` from open to close.
    let store = open_store(data, OpenMode::Writable)?;
    let mut conn = store.connect()?;
    conn.begin().map_err(map_relate_error)?;
    match f(&mut conn) {
        Ok(value) => {
            if let Err(err) = conn.commit() {
                let _ = conn.rollback();
                return Err(map_relate_error(err));
            }
            drop(conn);
            store.close()?;
            Ok(value)
        }
        Err(err) => {
            let _ = conn.rollback();
            Err(err)
        }
    }
}

/// Run `f` against a read-only open of the store at `data`.
pub fn with_store_read<T>(data: &Path, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
    // TODO(step 5): reads take the lock briefly too (spec section 8).
    let store = open_store(data, OpenMode::ReadOnly)?;
    let mut conn = store.connect()?;
    let value = f(&mut conn);
    drop(conn);
    store.close()?;
    value
}
