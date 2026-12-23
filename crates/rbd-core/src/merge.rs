//! The merge driver's in-memory model (design section 2.6): what one note is,
//! as the driver sees it. [`crate::driver`] reads a note file into a [`Note`]
//! through relate and renders a [`Note`] back; the merge rules of design
//! section 2 work on these maps and nothing else.

use std::collections::BTreeMap;

/// One property value as the driver merges it: the shapes rbd's notes use.
/// Anything else a note holds is refused when it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prop {
    /// A string property or body section (`title`, `description`, ...).
    Text(String),
    /// An integer property (`priority`).
    Int(i64),
    /// A string list property (the Issue `labels` list).
    List(Vec<String>),
}

/// One note's graph content: its label and id, every node property except
/// `name`, and its outgoing relationships with their properties.
///
/// `name` is the note's identity, so it is the struct's own field rather than
/// a property. An edge's key is the relationship type and the target's
/// "label-qualified ref": `"<Label>/<name>"`, the wikilink path the note
/// writes (`Issue/rbd-oi4`, `Wisp/rbd-w1`), so an edge keeps the label
/// directory of the note it points at. An edge with no properties has an
/// empty property map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// The note's label: its directory in the vault (`Issue`, `Gate`,
    /// `Comment`, `Memory`, `Wisp`).
    pub label: String,
    /// The note's id: its file name without `.md`.
    pub name: String,
    /// Every node property except `name`.
    pub props: BTreeMap<String, Prop>,
    /// `(relationship type, target ref)` -> the edge's properties. A target
    /// ref is `"<Label>/<name>"`: the target's label, a `/`, then its id.
    /// Nothing in the driver defaults the label; a ref without a `/` is a
    /// failure on both paths.
    pub edges: BTreeMap<(String, String), BTreeMap<String, Prop>>,
}
