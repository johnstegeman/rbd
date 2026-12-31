//! The merge driver's note round trip (design section 2.6): relate parses a
//! note into the driver's `Note`, and relate renders that `Note` back to its
//! canonical form, byte for byte. An edge's key is `(relationship type,
//! "<Label>/<name>")` — the wikilink path the note writes — for every label
//! the vault ontology declares.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rbd_core::{
    create_issue, dep_add, open_store, read_note, render_note, run_merge_driver, with_store_write,
    NewIssue, Note, OpenMode, Prop, DATA_ONTOLOGY, ONTOLOGY_FILE,
};
use relate::Value;

const NOW: &str = "2026-12-22T17:52:01.123Z";
const LATER: &str = "2026-12-22T17:52:01.456Z";

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A fresh directory under the system temp dir, unique per call so tests in
/// one binary can run in parallel.
fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rbd-driver-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    root
}

fn text(value: &str) -> Value {
    Value::String(value.into())
}

fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

// --- a store-made note (the product's own create/dep path) -----------------

/// A fresh store directory holding one two-issue store, removed when the
/// fixture drops. `<root>/data` is the vault, so the store's lock file
/// (`<root>/lock`) belongs to this test alone.
struct Fixture {
    root: PathBuf,
    id: String,
    target_id: String,
    rel: String,
    canonical: Vec<u8>,
}

impl Fixture {
    fn new(tag: &str) -> Fixture {
        let root = temp_root(tag);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("create the temp store");
        std::fs::write(data.join(ONTOLOGY_FILE), DATA_ONTOLOGY).expect("write the ontology");

        let (id, target_id) = with_store_write(&data, |conn| {
            let target = create_issue(
                conn,
                &NewIssue {
                    title: "The blocker".to_string(),
                    ..Default::default()
                },
                "rbd",
                "ada",
                NOW,
            )?;
            let subject = create_issue(
                conn,
                &NewIssue {
                    title: "Merge me: a title with a colon".to_string(),
                    type_: Some("bug".to_string()),
                    priority: Some(1),
                    description: Some("The issue body.\n\nA second paragraph.".to_string()),
                    design: Some("Design first line.\nDesign second line.".to_string()),
                    acceptance: Some("Acceptance criteria go here.".to_string()),
                    notes: Some("Some notes.".to_string()),
                    labels: vec!["merge".to_string(), "sync".to_string()],
                    ..Default::default()
                },
                "rbd",
                "ada",
                NOW,
            )?;
            dep_add(conn, &subject.id, "blocks", &target.id, "ada", LATER)?;
            Ok((subject.id, target.id))
        })
        .expect("write the store");

        let rel = format!("Issue/{id}.md");
        let canonical = std::fs::read(data.join(&rel)).expect("read the store-written note");
        Fixture {
            root,
            id,
            target_id,
            rel,
            canonical,
        }
    }

    /// The store's own copy of the note.
    fn note_path(&self) -> PathBuf {
        self.root.join("data").join(&self.rel)
    }

    /// Write `bytes` as this note in a directory of its own (`<root>/<name>`)
    /// and return the file path; `rel_path()` is its vault path.
    fn write_variant(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name).join(&self.rel);
        std::fs::create_dir_all(path.parent().expect("note directory"))
            .expect("create the variant directory");
        std::fs::write(&path, bytes).expect("write the variant note");
        path
    }

    fn rel_path(&self) -> &Path {
        Path::new(&self.rel)
    }

    fn canonical_text(&self) -> String {
        String::from_utf8(self.canonical.clone()).expect("the note is UTF-8")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Swap the frontmatter lines of two keys, inside the frontmatter only, so
/// the note is still valid YAML but no longer in relate's canonical order.
fn swap_frontmatter_keys(text: &str, a: &str, b: &str) -> String {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let close = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| line.trim_end() == "---")
        .map(|(index, _)| index)
        .expect("the note has a closing frontmatter fence");
    let find = |key: &str| {
        lines
            .iter()
            .enumerate()
            .take(close)
            .find(|(_, line)| line.starts_with(&format!("{key}:")))
            .map(|(index, _)| index)
            .unwrap_or_else(|| panic!("the frontmatter has no `{key}` key"))
    };
    let (ia, ib) = (find(a), find(b));
    lines.swap(ia, ib);
    lines.concat()
}

/// Wrap the `title` frontmatter line in git conflict markers, the way git
/// leaves a note it could not merge.
fn conflict_marked(text: &str) -> String {
    let mut out = String::new();
    let mut wrapped = false;
    for line in text.split_inclusive('\n') {
        if !wrapped && line.starts_with("title:") {
            out.push_str("<<<<<<< HEAD\n");
            out.push_str(line);
            out.push_str("=======\n");
            out.push_str("title: the other side\n");
            out.push_str(">>>>>>> rbd-data\n");
            wrapped = true;
        } else {
            out.push_str(line);
        }
    }
    assert!(wrapped, "the note has a title line to mark up");
    out
}

// --- a vault relate wrote (any label, any target) --------------------------

/// One note relate wrote on disk, in a throwaway vault carrying the committed
/// ontology, removed when it drops.
struct Written {
    root: PathBuf,
    rel: String,
    bytes: Vec<u8>,
}

impl Written {
    /// Create the subject note and the given edges in a fresh vault by Cypher,
    /// close the store so relate writes the notes, and read the subject's note
    /// back from disk. `subject` is `(label, name)`; each edge is `(type,
    /// target label, target name, edge has properties)`. A target is a
    /// property-less node of its own label, exactly as `render_note` writes
    /// it.
    fn new(tag: &str, subject: (&str, &str), edges: &[(&str, &str, &str, bool)]) -> Written {
        let root = temp_root(tag);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("create the vault");
        std::fs::write(data.join(ONTOLOGY_FILE), DATA_ONTOLOGY).expect("write the ontology");
        let (label, name) = subject;
        {
            let store = open_store(&data, OpenMode::Writable).expect("open the vault");
            let mut conn = store.connect().expect("connect");
            conn.begin().expect("begin the transaction");
            conn.query_with_params(
                &format!("CREATE (n:{label} {{name: $name, title: 'The note'}})"),
                params(&[("name", text(name))]),
            )
            .expect("create the subject note");
            for (edge_type, target_label, target_name, has_props) in edges {
                conn.query_with_params(
                    &format!("MERGE (t:{target_label} {{name: $target}})"),
                    params(&[("target", text(target_name))]),
                )
                .expect("create the edge target");
                let cypher = if *has_props {
                    format!(
                        "MATCH (a:{label} {{name: $name}}), (t:{target_label} {{name: $target}}) \
                         CREATE (a)-[:{edge_type} {{created_at: $at, created_by: 'ada'}}]->(t)"
                    )
                } else {
                    format!(
                        "MATCH (a:{label} {{name: $name}}), (t:{target_label} {{name: $target}}) \
                         CREATE (a)-[:{edge_type}]->(t)"
                    )
                };
                conn.query_with_params(
                    &cypher,
                    params(&[
                        ("name", text(name)),
                        ("target", text(target_name)),
                        ("at", text(NOW)),
                    ]),
                )
                .expect("create the edge");
            }
            conn.commit().expect("commit the transaction");
            drop(conn);
            store.close().expect("close the vault");
        }
        let rel = format!("{}/{}.md", label, name);
        let bytes = std::fs::read(data.join(&rel)).expect("read the note relate wrote");
        Written { root, rel, bytes }
    }

    fn note_path(&self) -> PathBuf {
        self.root.join("data").join(&self.rel)
    }

    fn rel_path(&self) -> &Path {
        Path::new(&self.rel)
    }
}

impl Drop for Written {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Read the note relate wrote, check the snapshot keys its edge by the
/// label-qualified target ref, and check rendering reproduces the bytes.
fn assert_round_trip(written: &Written, edge_type: &str, target_ref: &str) {
    let note = read_note(&written.note_path(), written.rel_path()).expect("read the note");
    assert!(
        note.edges
            .contains_key(&(edge_type.to_string(), target_ref.to_string())),
        "the edge is keyed by its label-qualified target ref: {:?}",
        note.edges.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        render_note(&note).expect("render the note"),
        written.bytes,
        "rendering the snapshot must reproduce the bytes relate wrote"
    );
}

// --- the tests -------------------------------------------------------------

#[test]
fn read_then_render_reproduces_a_store_written_note_byte_for_byte() {
    let fixture = Fixture::new("roundtrip");
    let bytes = std::fs::read(fixture.note_path()).expect("read the store's note");
    assert_eq!(bytes, fixture.canonical);

    let note = read_note(&fixture.note_path(), fixture.rel_path()).expect("read the note");
    assert_eq!(note.label, "Issue");
    assert_eq!(note.name, fixture.id);
    assert!(
        !note.props.contains_key("name"),
        "`name` is the Note's own field, not a property: {:?}",
        note.props
    );
    assert_eq!(
        note.props.get("title"),
        Some(&Prop::Text("Merge me: a title with a colon".to_string()))
    );
    assert_eq!(note.props.get("priority"), Some(&Prop::Int(1)));
    assert_eq!(note.props.get("type"), Some(&Prop::Text("bug".to_string())));
    assert_eq!(
        note.props.get("labels"),
        Some(&Prop::List(vec!["merge".to_string(), "sync".to_string()]))
    );
    assert_eq!(
        note.props.get("description"),
        Some(&Prop::Text(
            "The issue body.\n\nA second paragraph.".to_string()
        ))
    );
    assert_eq!(
        note.props.get("updated_at"),
        Some(&Prop::Text(LATER.to_string()))
    );

    assert_eq!(note.edges.len(), 1, "one outgoing edge: {:?}", note.edges);
    let ((edge_type, target), props) = note.edges.iter().next().expect("one edge");
    assert_eq!(edge_type, "BLOCKS");
    assert_eq!(target, &format!("Issue/{}", fixture.target_id));
    assert_eq!(
        props.get("created_at"),
        Some(&Prop::Text(LATER.to_string()))
    );
    assert_eq!(
        props.get("created_by"),
        Some(&Prop::Text("ada".to_string()))
    );

    assert_eq!(render_note(&note).expect("render the note"), bytes);
}

#[test]
fn a_hand_edited_note_renders_to_relates_canonical_form() {
    let fixture = Fixture::new("hand-edited");
    let edited = swap_frontmatter_keys(&fixture.canonical_text(), "priority", "status");
    assert_ne!(
        edited.as_bytes(),
        fixture.canonical.as_slice(),
        "the edited note must differ from the canonical one"
    );
    let path = fixture.write_variant("edited", edited.as_bytes());

    let note = read_note(&path, fixture.rel_path()).expect("read the edited note");
    assert_eq!(
        render_note(&note).expect("render the edited note"),
        fixture.canonical
    );
}

#[test]
fn a_note_with_conflict_markers_is_a_validation_error_naming_the_file() {
    let fixture = Fixture::new("markers");
    let marked = conflict_marked(&fixture.canonical_text());
    let path = fixture.write_variant("marked", marked.as_bytes());

    let err = read_note(&path, fixture.rel_path()).expect_err("markers are not a note");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert!(
        err.message().contains(&fixture.rel),
        "the error names the note: {}",
        err.message()
    );

    // Markers in the body too: relate reads those as description text, so the
    // driver has to refuse them itself or a conflicted note would merge.
    let mut body_marked = fixture.canonical.clone();
    body_marked.extend_from_slice(b"\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> rbd-data\n");
    let path = fixture.write_variant("body-marked", &body_marked);
    let err = read_note(&path, fixture.rel_path()).expect_err("body markers are not a note");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert!(
        err.message().contains(&fixture.rel),
        "the error names the note: {}",
        err.message()
    );
}

#[test]
fn a_note_in_an_unknown_label_directory_is_a_validation_error() {
    let fixture = Fixture::new("unknown-label");
    let path = fixture.write_variant("unknown-label", &fixture.canonical);
    let rel = Path::new("Bogus/rbd-x.md");

    let err = read_note(&path, rel).expect_err("rbd has no Bogus label");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert!(
        err.message().contains("Bogus/rbd-x.md"),
        "the error names the note: {}",
        err.message()
    );
}

#[test]
fn bad_label_shape_fails_the_driver() {
    let fixture = Fixture::new("bad-shape");
    let base = fixture.write_variant("bad-shape-base", &fixture.canonical);
    let ours = fixture.write_variant("bad-shape-ours", &fixture.canonical);
    let theirs = fixture.write_variant("bad-shape-theirs", &fixture.canonical);
    // `not-a-gate` is not `gate-` plus 8 base-36 characters, so the driver
    // refuses the note before merging anything.
    let rel = Path::new("Gate/not-a-gate.md");

    let err = run_merge_driver(&base, &ours, &theirs, rel)
        .expect_err("a Gate note must have the gate-<8> id shape");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert!(
        err.message().contains("Gate/not-a-gate.md"),
        "the error names the note: {}",
        err.message()
    );
    assert_eq!(
        std::fs::read(&ours).expect("read ours back"),
        fixture.canonical,
        "the driver leaves %A byte-identical on a failure"
    );
}

#[test]
fn an_edge_to_an_issue_target_round_trips_byte_for_byte() {
    let written = Written::new(
        "target-issue",
        ("Issue", "rbd-subj"),
        &[("BLOCKS", "Issue", "rbd-t", true)],
    );
    assert_round_trip(&written, "BLOCKS", "Issue/rbd-t");
}

#[test]
fn an_edge_to_a_wisp_target_round_trips_byte_for_byte() {
    let written = Written::new(
        "target-wisp",
        ("Issue", "rbd-subj"),
        &[("BLOCKS", "Wisp", "rbd-t", true)],
    );
    assert_round_trip(&written, "BLOCKS", "Wisp/rbd-t");
}

#[test]
fn an_edge_to_a_gate_target_round_trips_byte_for_byte() {
    let written = Written::new(
        "target-gate",
        ("Issue", "rbd-subj"),
        &[("BLOCKS", "Gate", "rbd-t", true)],
    );
    assert_round_trip(&written, "BLOCKS", "Gate/rbd-t");
}

#[test]
fn an_edge_to_a_comment_target_round_trips_byte_for_byte() {
    let written = Written::new(
        "target-comment",
        ("Issue", "rbd-subj"),
        &[("BLOCKS", "Comment", "rbd-t", true)],
    );
    assert_round_trip(&written, "BLOCKS", "Comment/rbd-t");
}

#[test]
fn an_edge_to_a_memory_target_round_trips_byte_for_byte() {
    let written = Written::new(
        "target-memory",
        ("Issue", "rbd-subj"),
        &[("BLOCKS", "Memory", "rbd-t", true)],
    );
    assert_round_trip(&written, "BLOCKS", "Memory/rbd-t");
}

#[test]
fn an_edge_to_a_dotted_id_target_round_trips_byte_for_byte() {
    let written = Written::new(
        "target-dotted",
        ("Issue", "rbd-abc"),
        &[("PARENT_OF", "Issue", "rbd-abc.1", true)],
    );
    // The ref is split on the first `/` only, so the dotted child id survives
    // whole.
    assert_round_trip(&written, "PARENT_OF", "Issue/rbd-abc.1");
}

#[test]
fn a_gate_note_with_a_property_less_edge_round_trips_byte_for_byte() {
    let written = Written::new(
        "gate-note",
        ("Gate", "gate-12345678"),
        &[("GATES", "Issue", "rbd-i1", false)],
    );
    assert_round_trip(&written, "GATES", "Issue/rbd-i1");
}

#[test]
fn a_comment_note_with_a_property_less_edge_round_trips_byte_for_byte() {
    let written = Written::new(
        "comment-note",
        ("Comment", "cmt-12345678"),
        &[("ON", "Issue", "rbd-i1", false)],
    );
    assert_round_trip(&written, "ON", "Issue/rbd-i1");
}

#[test]
fn a_memory_note_with_no_edges_round_trips_byte_for_byte() {
    let written = Written::new("memory-note", ("Memory", "rbd-m1"), &[]);
    let note = read_note(&written.note_path(), written.rel_path()).expect("read the note");
    assert_eq!(note.label, "Memory");
    assert!(note.edges.is_empty(), "{:?}", note.edges);
    assert_eq!(render_note(&note).expect("render the note"), written.bytes);
}

#[test]
fn rendering_a_target_ref_that_is_not_label_qualified_is_a_validation_error() {
    let unlabelled = Note {
        label: "Issue".to_string(),
        name: "rbd-subj".to_string(),
        props: BTreeMap::new(),
        edges: [(("BLOCKS".to_string(), "rbd-t".to_string()), BTreeMap::new())]
            .into_iter()
            .collect(),
    };
    let err = render_note(&unlabelled).expect_err("a target ref needs a label prefix");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert!(
        err.message().contains("Issue/rbd-subj.md"),
        "the error names the note: {}",
        err.message()
    );
    assert!(
        !err.message().contains("Issue/Issue"),
        "the label must not be defaulted: {}",
        err.message()
    );

    // A label rbd does not use is refused too, never written as a node
    // label.
    let unknown_label = Note {
        edges: [(
            ("BLOCKS".to_string(), "Bogus/rbd-t".to_string()),
            BTreeMap::new(),
        )]
        .into_iter()
        .collect(),
        ..unlabelled
    };
    let err = render_note(&unknown_label).expect_err("Bogus is not an rbd label");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert!(
        err.message().contains("Issue/rbd-subj.md"),
        "the error names the note: {}",
        err.message()
    );
}

/// ADR 0023: a hand-merged body property carrying a section-marker line that
/// was never escaped renders instead of being refused by the checkpoint, and
/// the rendered note reads back as the escaped text (the escape is idempotent,
/// so the other properties are unchanged).
#[test]
fn an_unescaped_marker_line_in_a_body_property_renders_escaped() {
    let fixture = Fixture::new("render-escape");
    let note = Note {
        label: "Issue".to_string(),
        name: fixture.id.clone(),
        props: [
            (
                "title".to_string(),
                Prop::Text("Escaped on render".to_string()),
            ),
            ("priority".to_string(), Prop::Int(2)),
            ("status".to_string(), Prop::Text("open".to_string())),
            ("type".to_string(), Prop::Text("task".to_string())),
            ("created_at".to_string(), Prop::Text(NOW.to_string())),
            ("updated_at".to_string(), Prop::Text(NOW.to_string())),
            (
                "description".to_string(),
                Prop::Text("## Acceptance criteria\nbody".to_string()),
            ),
            (
                "notes".to_string(),
                Prop::Text("## design\nnotes".to_string()),
            ),
        ]
        .into_iter()
        .collect(),
        edges: BTreeMap::new(),
    };
    let bytes = render_note(&note).expect("the marker lines are escaped, not refused");
    let path = fixture.write_variant("rendered", &bytes);
    let read = read_note(&path, fixture.rel_path()).expect("read the rendered note back");
    assert_eq!(
        read.props.get("description"),
        Some(&Prop::Text(" ## Acceptance criteria\nbody".to_string()))
    );
    assert_eq!(
        read.props.get("notes"),
        Some(&Prop::Text(" ## design\nnotes".to_string()))
    );
    assert_eq!(
        read.props.get("title"),
        Some(&Prop::Text("Escaped on render".to_string()))
    );
}
