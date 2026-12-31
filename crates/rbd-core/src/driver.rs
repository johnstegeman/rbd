//! Note snapshots through relate (design section 2.6): [`read_note`] reads a
//! note file into a [`Note`] and [`render_note`] renders a [`Note`] back to
//! relate's canonical bytes. Both go through a throwaway relate vault with the
//! store's ontology and body-property configuration, so relate parses and
//! relate renders — no YAML is read or written here, and a relate upgrade that
//! changes the note format changes this module with it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use relate::{Value, ValueMap};

use crate::body::escape_body_text;
use crate::conflicts::append_conflict;
use crate::error::{Error, Result};
use crate::ids::structural_shape_reason;
use crate::init::{DATA_ONTOLOGY, ONTOLOGY_FILE};
use crate::merge::{id_collision_detail, merge_notes, Note, Prop, ID_COLLISION_KIND};
use crate::store::{open_store, OpenMode, BODY_PROPERTY_NAMES};
use crate::time::now_rfc3339_millis;

/// The label directories rbd writes. A note anywhere else is not an rbd note,
/// so the driver refuses it instead of merging a note the store would not
/// load (design 2.6, step 4).
const LABELS: [&str; 5] = ["Issue", "Gate", "Comment", "Memory", "Wisp"];

/// Distinguishes the temp vaults of concurrent calls in one process.
static NEXT_VAULT: AtomicU64 = AtomicU64::new(0);

/// A throwaway relate vault holding one note, removed when it drops. It
/// carries the committed ontology, so relate classifies the note's frontmatter
/// keys and links exactly as it does in the store.
struct TempVault {
    path: PathBuf,
}

impl TempVault {
    fn new(tag: &str) -> Result<TempVault> {
        let path = std::env::temp_dir().join(format!(
            "rbd-driver-{tag}-{}-{}",
            std::process::id(),
            NEXT_VAULT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).map_err(|err| {
            Error::Unexpected(format!(
                "cannot create the driver's temp vault {}: {err}",
                path.display()
            ))
        })?;
        let ontology = path.join(ONTOLOGY_FILE);
        std::fs::write(&ontology, DATA_ONTOLOGY).map_err(|err| {
            Error::Unexpected(format!("cannot write {}: {err}", ontology.display()))
        })?;
        Ok(TempVault { path })
    }

    /// Where the note with `label` and `name` lives in this vault.
    fn note_path(&self, label: &str, name: &str) -> PathBuf {
        self.path.join(label).join(format!("{name}.md"))
    }
}

impl Drop for TempVault {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Read one note into a [`Note`].
///
/// `file` is the note's bytes on disk (one of git's `%O`, `%A`, `%B`) and
/// `rel` its vault-relative path (`%P`, e.g. `Issue/rbd-oi4.md`), which gives
/// the note's label and id. The bytes are copied into a fresh temp vault at
/// `rel`, opened with relate, and the node's properties and outgoing
/// relationships are read back through Cypher. A note relate will not read —
/// a parse failure, or conflict markers, which relate only notices in the
/// frontmatter — and a label directory rbd does not use are
/// `Error::Validation` naming `rel` (the driver's exit 6, design 2.6 step 4).
///
/// Each edge is keyed by `(relationship type, "<Label>/<name>")`, built from
/// the target node's own label and name as relate read them: the target's
/// label is never defaulted.
pub fn read_note(file: &Path, rel: &Path) -> Result<Note> {
    #[cfg(test)]
    READ_NOTE_CALLS.with(|calls| calls.set(calls.get() + 1));
    let (label, name) = note_identity(rel)?;
    let bytes = std::fs::read(file)
        .map_err(|err| Error::Validation(format!("cannot read note {}: {err}", rel.display())))?;
    if has_conflict_markers(&bytes) {
        return Err(Error::Validation(format!(
            "note {} has git conflict markers; resolve the conflict by hand",
            rel.display()
        )));
    }

    let vault = TempVault::new("read")?;
    let copy = vault.note_path(&label, &name);
    if let Some(parent) = copy.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            Error::Unexpected(format!("cannot create {}: {err}", parent.display()))
        })?;
    }
    std::fs::write(&copy, &bytes)
        .map_err(|err| Error::Unexpected(format!("cannot write {}: {err}", copy.display())))?;

    // Writable, not read-only: relate's read-only open needs the `.relate`
    // sidecar that only a writable open builds. Nothing is pending here, so
    // close writes nothing and the note's bytes are untouched.
    let store = open_store(&vault.path, OpenMode::Writable)
        .map_err(|err| unreadable(rel, &err.to_string()))?;
    let mut conn = store
        .connect()
        .map_err(|err| unreadable(rel, &err.to_string()))?;

    let rows = conn
        .query_with_params(
            &format!("MATCH (n:{label} {{name: $name}}) RETURN properties(n)"),
            params(&[("name", text(&name))]),
        )
        .map_err(|err| unreadable(rel, &err.to_string()))?;
    let row = rows.rows.first().ok_or_else(|| {
        Error::Validation(format!(
            "note {} has no {label} node named {name}",
            rel.display()
        ))
    })?;
    let mut props = BTreeMap::new();
    match row.first() {
        Some(Value::Map(map)) => {
            for (key, value) in map.iter() {
                if key == "name" {
                    continue;
                }
                props.insert(
                    key.clone(),
                    prop_from_value(value, rel, &format!("property `{key}`"))?,
                );
            }
        }
        other => {
            return Err(unreadable(
                rel,
                &format!("expected the node's property map, got {other:?}"),
            ))
        }
    }

    let rows = conn
        .query_with_params(
            &format!(
                "MATCH (n:{label} {{name: $name}})-[r]->(t) \
                 RETURN type(r), labels(t), t.name, properties(r)"
            ),
            params(&[("name", text(&name))]),
        )
        .map_err(|err| unreadable(rel, &err.to_string()))?;
    let mut edges: BTreeMap<(String, String), BTreeMap<String, Prop>> = BTreeMap::new();
    for row in &rows.rows {
        let edge_type = row
            .first()
            .and_then(opt_str)
            .ok_or_else(|| unreadable(rel, "an outgoing edge has no type"))?;
        let target = target_ref(row.get(1), row.get(2), rel, &edge_type)?;
        let mut edge_props = BTreeMap::new();
        match row.get(3) {
            Some(Value::Map(map)) => {
                for (key, value) in map.iter() {
                    edge_props.insert(
                        key.clone(),
                        prop_from_value(
                            value,
                            rel,
                            &format!("the {edge_type} edge's property `{key}`"),
                        )?,
                    );
                }
            }
            Some(Value::Null) | None => {}
            other => {
                return Err(unreadable(
                    rel,
                    &format!("expected the edge's property map, got {other:?}"),
                ))
            }
        }
        let key = (edge_type, target);
        if let Some(existing) = edges.get(&key) {
            if existing != &edge_props {
                return Err(Error::Validation(format!(
                    "note {} has two {} edges to {} with different properties",
                    rel.display(),
                    key.0,
                    key.1
                )));
            }
            continue;
        }
        edges.insert(key, edge_props);
    }

    drop(conn);
    store
        .close()
        .map_err(|err| unreadable(rel, &err.to_string()))?;
    Ok(Note {
        label,
        name,
        props,
        edges,
    })
}

/// Render one [`Note`] to the bytes relate writes for it.
///
/// The note is created in a fresh temp vault by Cypher — its label and `name`,
/// every property as a query parameter, each edge's target as a property-less
/// node of the label its target ref names and each edge with its properties —
/// then explicitly checkpointed, which is what writes relate's canonical form
/// (design 2.6, step 3). Any body property (`description`, `design`,
/// `acceptance`, `notes`) has its section-marker lines escaped before the write
/// (ADR 0023), so a hand-merged note carrying an unescaped marker line renders
/// instead of being refused at the checkpoint; the escape is idempotent. The
/// bytes of the one note file relate wrote are the result.
pub fn render_note(note: &Note) -> Result<Vec<u8>> {
    let shown = format!("{}/{}.md", note.label, note.name);
    if !LABELS.contains(&note.label.as_str()) {
        return Err(Error::Validation(format!(
            "cannot render {shown}: rbd's labels are {}",
            LABELS.join(", ")
        )));
    }
    if note.name.is_empty() || note.name.contains('/') {
        return Err(Error::Validation(format!(
            "cannot render {shown}: the note id {:?} must be a non-empty file name without `/`",
            note.name
        )));
    }

    let vault = TempVault::new("render")?;
    let mut store = open_store(&vault.path, OpenMode::Writable)
        .map_err(|err| unrenderable(&shown, &err.to_string()))?;
    let mut conn = store
        .connect()
        .map_err(|err| unrenderable(&shown, &err.to_string()))?;
    conn.begin()
        .map_err(|err| unrenderable(&shown, &err.to_string()))?;

    // `name` is the note's identity, never a property: a `name` key in the
    // map would only fight the note's own id.
    let mut node_props = ValueMap::new();
    for (key, prop) in &note.props {
        if key == "name" {
            continue;
        }
        // ADR 0023: a hand-merged body property may carry a section-marker
        // line relate's checkpoint would refuse, so escape it here (the escape
        // is idempotent, so an already-escaped value is unchanged).
        let value = match prop {
            Prop::Text(text) if BODY_PROPERTY_NAMES.contains(&key.as_str()) => {
                Value::String(Arc::from(escape_body_text(text)))
            }
            other => prop_to_value(other),
        };
        node_props.insert(key.clone(), value);
    }
    let create_node = if node_props.is_empty() {
        format!("CREATE (n:{} {{name: $name}})", note.label)
    } else {
        format!("CREATE (n:{} {{name: $name}}) SET n += $props", note.label)
    };
    let bound = params(&[
        ("name", text(&note.name)),
        ("props", Value::Map(Arc::new(node_props))),
    ]);
    conn.query_with_params(&create_node, bound)
        .map_err(|err| unrenderable(&shown, &err.to_string()))?;

    for ((edge_type, target), edge_props) in &note.edges {
        if !is_relationship_type(edge_type) {
            return Err(Error::Validation(format!(
                "cannot render {shown}: {edge_type:?} is not a relationship type"
            )));
        }
        // The target is a property-less node of the label its ref names: the
        // driver sees one note, so the target note is not there to load
        // (design 2.3, 2.6). The label never defaults.
        let (target_label, target_name) = target_ref_parts(target, &shown)?;
        let mut bound = params(&[("name", text(&note.name)), ("target", text(target_name))]);
        let cypher = if edge_props.is_empty() {
            format!(
                "MATCH (a:{} {{name: $name}}) MERGE (t:{target_label} {{name: $target}}) \
                 CREATE (a)-[:{edge_type}]->(t)",
                note.label
            )
        } else {
            let mut props = ValueMap::new();
            for (key, prop) in edge_props {
                props.insert(key.clone(), prop_to_value(prop));
            }
            bound.insert("props".to_string(), Value::Map(Arc::new(props)));
            format!(
                "MATCH (a:{} {{name: $name}}) MERGE (t:{target_label} {{name: $target}}) \
                 CREATE (a)-[r:{edge_type}]->(t) SET r += $props",
                note.label
            )
        };
        conn.query_with_params(&cypher, bound)
            .map_err(|err| unrenderable(&shown, &err.to_string()))?;
    }

    conn.commit()
        .map_err(|err| unrenderable(&shown, &err.to_string()))?;
    drop(conn);
    store
        .checkpoint_explicit()
        .map_err(|err| unrenderable(&shown, &err.to_string()))?;
    store
        .close()
        .map_err(|err| unrenderable(&shown, &err.to_string()))?;

    let path = vault.note_path(&note.label, &note.name);
    let bytes = std::fs::read(&path)
        .map_err(|err| unrenderable(&shown, &format!("relate wrote no such note: {err}")))?;
    Ok(bytes)
}

/// Run the git merge driver for one note (design sections 2.6 and 5).
///
/// `base` is git's `%O` — empty for a path added on both sides — `ours` is
/// `%A`, the worktree file the merged note is written to, `theirs` is `%B` and
/// `path` is `%P`, the note's path in the vault. The three snapshots are read
/// through relate, merged by [`crate::merge::merge_notes`], and the result
/// rendered back into relate's canonical form. Each conflict record the merge
/// produced is appended to `<store>/conflicts.jsonl`, where the store is the
/// parent of the working directory: git runs the driver from the worktree
/// root (design section 5). An `id_collision` record (2.4) carries both
/// original notes in full under its `detail`, read from `%A` and `%B` before
/// `%A` is overwritten ([`crate::merge::id_collision_detail`]). The driver
/// takes no lock — sync already holds it and a one-line append is atomic
/// enough. Only when every record is in is `%A` written, in one write and
/// never with conflict markers.
///
/// Any failure — a snapshot relate will not read (a parse failure, conflict
/// markers, an unknown label directory), a render failure, a write or an
/// append — is `Error::Validation` naming `path`, so the driver exits 6 and
/// git leaves the path unmerged for a person (design 2.6 step 4). `%A` is
/// written last — after the render and after every record is appended — so on
/// any failure it is byte-identical to what git handed over.
pub fn run_merge_driver(base: &Path, ours: &Path, theirs: &Path, path: &Path) -> Result<()> {
    // git passes an empty `%O` for a path added on both sides (design 2.4):
    // either an empty argument or, as git 2.43+ does, the path of a zero-byte
    // temp file (measured in the two-clone add/add scenario).
    let base_note = if is_empty_base(base) {
        None
    } else {
        Some(read_snapshot(base, path)?)
    };
    let ours_note = read_snapshot(ours, path)?;
    let theirs_note = read_snapshot(theirs, path)?;

    let (merged, records) = merge_notes(base_note.as_ref(), &ours_note, &theirs_note);
    let bytes = render_note(&merged).map_err(|err| driver_failure(path, &err))?;

    // The store directory is the parent of the working directory, resolved
    // before anything is written so that a failure here leaves `%A` untouched.
    let store = store_directory(path)?;

    // An `id_collision` record carries both original notes in full (design
    // 2.4 and section 6): their text is read before `%A` is overwritten.
    let originals = if records
        .iter()
        .any(|record| record.kind == ID_COLLISION_KIND)
    {
        Some((snapshot_text(ours, path)?, snapshot_text(theirs, path)?))
    } else {
        None
    };

    // The records go in first: the driver exits 6 on any failure and leaves
    // `%A` byte-identical to what git handed it, so `%A` is written last.
    let at = now_rfc3339_millis();
    let actor = std::env::var("RBD_ACTOR").unwrap_or_default();
    for record in &records {
        let mut filled = record.clone();
        filled.at = at.clone();
        filled.actor = actor.clone();
        filled.sync = String::new();
        if let Some((ours_text, theirs_text)) = &originals {
            if filled.kind == ID_COLLISION_KIND {
                filled.detail = id_collision_detail(ours_text, theirs_text);
            }
        }
        append_conflict(&store, &filled).map_err(|err| driver_failure(path, &err))?;
    }

    // Last, in one write, relate's canonical bytes: git gets the merged note or
    // its file back exactly as it was handed over.
    std::fs::write(ours, &bytes).map_err(|err| {
        driver_failure(
            path,
            &Error::Unexpected(format!("cannot write {}: {err}", ours.display())),
        )
    })?;
    Ok(())
}

/// True when git's `%O` carries no base: an empty argument, or any existing
/// zero-byte non-directory git passes for a path added on both sides (a temp
/// file, `NUL` or `/dev/null`; design 2.4). A note is never zero bytes, so an
/// empty stream is the empty base.
fn is_empty_base(base: &Path) -> bool {
    if base.as_os_str().is_empty() {
        return true;
    }
    matches!(
        std::fs::metadata(base),
        Ok(metadata) if !metadata.is_dir() && metadata.len() == 0
    )
}

/// Read one driver snapshot (`%O`, `%A` or `%B`) through relate, mapping every
/// failure to `Error::Validation` naming the note: [`read_note`] reports the
/// temp vault's I/O as `Error::Unexpected`, and the driver exits 6 on any
/// failure (design 2.6 step 4).
fn read_snapshot(file: &Path, path: &Path) -> Result<Note> {
    read_note(file, path).map_err(|err| driver_failure(path, &err))
}

/// One snapshot's bytes as text, for an `id_collision` record's `detail`: the
/// original note in full (design 2.4 and section 6). A failure is the
/// driver's exit 6 naming the note.
fn snapshot_text(file: &Path, path: &Path) -> Result<String> {
    std::fs::read_to_string(file).map_err(|err| {
        driver_failure(
            path,
            &Error::Unexpected(format!("cannot read {}: {err}", file.display())),
        )
    })
}

/// The store directory the driver appends `conflicts.jsonl` to: the parent of
/// the working directory, which git sets to the worktree root (design
/// section 5).
fn store_directory(path: &Path) -> Result<PathBuf> {
    let cwd = std::env::current_dir().map_err(|err| {
        driver_failure(
            path,
            &Error::Unexpected(format!("cannot read the current directory: {err}")),
        )
    })?;
    cwd.parent().map(Path::to_path_buf).ok_or_else(|| {
        driver_failure(
            path,
            &Error::Unexpected(format!(
                "the working directory {} has no parent store directory",
                cwd.display()
            )),
        )
    })
}

/// A driver failure: `Error::Validation` naming the note (`path`, git's `%P`),
/// so the driver exits 6 and git leaves the path unmerged (design 2.6 step 4).
/// Whatever the failing call reported is kept as the detail; no driver failure
/// exits with any other code.
fn driver_failure(path: &Path, err: &Error) -> Error {
    Error::Validation(format!(
        "cannot merge note {}: {}",
        path.display(),
        err.message()
    ))
}

/// The note's label and id from its vault-relative path: `Issue/rbd-oi4.md`
/// is label `Issue`, name `rbd-oi4`.
fn note_identity(rel: &Path) -> Result<(String, String)> {
    let not_a_note = || {
        Error::Validation(format!(
            "note path {} is not <label>/<id>.md",
            rel.display()
        ))
    };
    if rel.extension().and_then(|ext| ext.to_str()) != Some("md") {
        return Err(not_a_note());
    }
    let label = rel
        .parent()
        .and_then(Path::file_name)
        .and_then(|part| part.to_str())
        .ok_or_else(not_a_note)?;
    let name = rel
        .file_stem()
        .and_then(|part| part.to_str())
        .filter(|stem| !stem.is_empty())
        .ok_or_else(not_a_note)?;
    if !LABELS.contains(&label) {
        return Err(Error::Validation(format!(
            "note {} is in the {label} directory; rbd's labels are {}",
            rel.display(),
            LABELS.join(", ")
        )));
    }
    if let Some(reason) = structural_shape_reason(label, name) {
        return Err(Error::Validation(format!(
            "note {} has an id {name:?} that is not a valid {label} id: {reason}",
            rel.display()
        )));
    }
    Ok((label.to_string(), name.to_string()))
}

/// The target ref of one edge, `"<Label>/<name>"`: the wikilink path the note
/// writes. Both parts come from the query result — the target node's label and
/// its name — and nothing is defaulted; a target that is not exactly one
/// labelled node with a name is a failure naming the note.
fn target_ref(
    labels: Option<&Value>,
    name: Option<&Value>,
    rel: &Path,
    edge_type: &str,
) -> Result<String> {
    let labels: Vec<String> = match labels {
        Some(Value::List(items)) => items.iter().filter_map(opt_str).collect(),
        _ => Vec::new(),
    };
    let name = name.and_then(opt_str);
    match (labels.as_slice(), name) {
        ([label], Some(name)) if !name.is_empty() && !name.contains('/') => {
            Ok(format!("{label}/{name}"))
        }
        _ => Err(unreadable(
            rel,
            &format!("the {edge_type} edge's target is not a single labelled node with a name"),
        )),
    }
}

/// The label and name of an edge's target ref, split on the FIRST `/`
/// (`"Issue/rbd-abc.1"` is label `Issue`, name `rbd-abc.1`). A ref with no
/// `/`, an empty name, or a label rbd does not use is a failure naming the
/// note — the label never defaults to `Issue`.
fn target_ref_parts<'a>(target: &'a str, shown: &str) -> Result<(&'a str, &'a str)> {
    let Some((label, name)) = target.split_once('/') else {
        return Err(Error::Validation(format!(
            "cannot render {shown}: edge target {target:?} is not `<Label>/<name>`"
        )));
    };
    if !LABELS.contains(&label) {
        return Err(Error::Validation(format!(
            "cannot render {shown}: edge target {target:?} is not in one of rbd's label directories ({})",
            LABELS.join(", ")
        )));
    }
    if name.is_empty() || name.contains('/') {
        return Err(Error::Validation(format!(
            "cannot render {shown}: edge target {target:?} has no usable name"
        )));
    }
    Ok((label, name))
}

/// True when any line opens or closes a git conflict block. Git's `=======`
/// separator is deliberately not consulted: on its own it is a markdown
/// setext heading underline.
pub(crate) fn has_conflict_markers(bytes: &[u8]) -> bool {
    bytes
        .split(|byte| *byte == b'\n')
        .any(|line| line.starts_with(b"<<<<<<<") || line.starts_with(b">>>>>>>"))
}

#[cfg(test)]
thread_local! {
    /// How many times this test thread entered [`read_note`], so the doctor's
    /// notes check can assert a healthy store opens relate for no note.
    static READ_NOTE_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Reset this test thread's [`read_note`] call counter.
#[cfg(test)]
pub(crate) fn reset_read_note_calls() {
    READ_NOTE_CALLS.with(|calls| calls.set(0));
}

/// This test thread's [`read_note`] call count.
#[cfg(test)]
pub(crate) fn read_note_calls() -> u64 {
    READ_NOTE_CALLS.with(|calls| calls.get())
}

/// A relate failure while reading a note: `Error::Validation` naming the note,
/// so the driver exits 6 and git leaves the path for a person (design 2.6).
fn unreadable(rel: &Path, detail: &str) -> Error {
    Error::Validation(format!("cannot read note {}: {detail}", rel.display()))
}

/// A relate failure while rendering a note: `Error::Validation` naming the
/// note, the same exit 6 as [`unreadable`].
fn unrenderable(shown: &str, detail: &str) -> Error {
    Error::Validation(format!("cannot render note {shown}: {detail}"))
}

/// One relate property value as a [`Prop`]: the shapes rbd's notes use. Any
/// other shape is refused rather than dropped, so a merge can never lose a
/// value it does not understand.
fn prop_from_value(value: &Value, rel: &Path, what: &str) -> Result<Prop> {
    match value {
        Value::String(s) => Ok(Prop::Text(s.to_string())),
        Value::Int(i) => Ok(Prop::Int(*i)),
        Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                match item {
                    Value::String(s) => out.push(s.to_string()),
                    other => {
                        return Err(Error::Validation(format!(
                            "note {}: {what} holds {other:?}, which the merge driver cannot carry",
                            rel.display()
                        )))
                    }
                }
            }
            Ok(Prop::List(out))
        }
        other => Err(Error::Validation(format!(
            "note {}: {what} is {other:?}, which the merge driver cannot carry",
            rel.display()
        ))),
    }
}

/// One [`Prop`] as a relate value for a query parameter.
fn prop_to_value(prop: &Prop) -> Value {
    match prop {
        Prop::Text(s) => text(s),
        Prop::Int(i) => Value::Int(*i),
        Prop::List(items) => Value::List(Arc::new(items.iter().map(|item| text(item)).collect())),
    }
}

/// True for a relation type that can be written into a Cypher pattern: a
/// letter or underscore, then letters, digits or underscores. A note cannot
/// then inject Cypher through its relationship type.
pub(crate) fn is_relationship_type(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn text(value: &str) -> Value {
    Value::String(Arc::from(value))
}

fn opt_str(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.to_string()),
        _ => None,
    }
}

fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        driver_failure, has_conflict_markers, is_relationship_type, note_identity, target_ref_parts,
    };
    use crate::error::Error;
    use std::path::Path;

    #[test]
    fn a_driver_failure_is_always_exit_6_and_names_the_note() {
        let note = Path::new("Issue/rbd-oi4.md");
        for failure in [
            // The temp vault's I/O arrives as `Unexpected`; the driver still
            // exits 6 on it (design 2.6 step 4).
            Error::Unexpected("cannot create the driver's temp vault".to_string()),
            Error::Validation("note has git conflict markers".to_string()),
        ] {
            let err = driver_failure(note, &failure);
            assert_eq!(err.exit_code(), 6, "{failure:?}: {err:?}");
            assert!(
                err.message().contains("Issue/rbd-oi4.md"),
                "{}",
                err.message()
            );
            assert!(
                err.message().contains(failure.message()),
                "{}",
                err.message()
            );
        }
    }

    /// The note an error message names when a target ref is refused.
    const SHOWN: &str = "Issue/rbd-subj.md";

    #[test]
    fn conflict_markers_are_found_on_any_line_and_a_setext_underline_is_not_one() {
        assert!(has_conflict_markers(b"<<<<<<< HEAD\nours\n"));
        assert!(has_conflict_markers(
            b"---\ntype: Issue\n---\n\nbody\n>>>>>>> rbd-data\n"
        ));
        // CRLF markers are markers too.
        assert!(has_conflict_markers(b"<<<<<<< HEAD\r\nours\r\n"));
        // `=======` alone is a markdown setext heading underline, and a marker
        // that is not at the start of a line is prose.
        assert!(!has_conflict_markers(b"Title\n=======\n\nbody\n"));
        assert!(!has_conflict_markers(b"the <<<<<<< is quoted\n"));
        assert!(!has_conflict_markers(b""));
    }

    #[test]
    fn a_relationship_type_must_be_a_plain_identifier() {
        for good in ["BLOCKS", "WAITS_FOR", "_X", "on2"] {
            assert!(is_relationship_type(good), "{good} must be allowed");
        }
        for bad in ["", "1BLOCKS", "BLOCKS]->() CREATE (", "BLOCKS:X", "BLÖCKS"] {
            assert!(!is_relationship_type(bad), "{bad:?} must be refused");
        }
    }

    #[test]
    fn a_note_path_yields_its_label_and_id() {
        assert_eq!(
            note_identity(Path::new("Issue/rbd-oi4.md")).expect("an Issue note"),
            ("Issue".to_string(), "rbd-oi4".to_string())
        );
        for bad in [
            "Issue/rbd-oi4.txt",
            "Bogus/rbd-oi4.md",
            "rbd-oi4.md",
            "Issue/.md",
            "Issue/sub/rbd-oi4.md",
        ] {
            let err = note_identity(Path::new(bad)).expect_err(bad);
            assert_eq!(err.exit_code(), 6, "{bad}: {err:?}");
        }
    }

    #[test]
    fn a_target_ref_splits_on_the_first_slash_and_keeps_the_label() {
        for (label, name) in [
            ("Issue", "rbd-oi4"),
            ("Wisp", "rbd-w1"),
            ("Gate", "rbd-g1"),
            ("Comment", "rbd-c1"),
            ("Memory", "rbd-m1"),
            // The name keeps its dots: a dotted child id is one name.
            ("Issue", "rbd-abc.1"),
        ] {
            let target = format!("{label}/{name}");
            assert_eq!(
                target_ref_parts(&target, SHOWN).expect("a label-qualified ref"),
                (label, name)
            );
        }
    }

    #[test]
    fn an_unqualified_or_unknown_target_ref_is_a_validation_error_naming_the_note() {
        for bad in [
            "rbd-t",       // no label at all: never defaulted to Issue
            "Bogus/rbd-t", // not one of rbd's label directories
            "Issue/",      // a label with no name
            "Issue/a/b",   // a second slash is not a name
            "",
        ] {
            let err = target_ref_parts(bad, SHOWN).expect_err(bad);
            assert_eq!(err.exit_code(), 6, "{bad:?}: {err:?}");
            assert!(
                err.message().contains(SHOWN),
                "{bad:?} must name the note: {}",
                err.message()
            );
        }
    }
}
