//! ADR 0023: body text carrying a section-marker heading is escaped with one
//! leading space on write. The escape table, and the store drift table that
//! proves relate agrees with the predicate line by line.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

mod common;

use common::{fresh, temp_data};
use rbd_core::{
    add_comment, convert_from_bd, create_issue, create_wisp, escape_body_text, export_lines,
    list_comments, list_issues, recall, remember, show_issue, show_wisp, update_issue,
    with_store_read, with_store_write, ConvertInput, ConvertRequest, Error, IssueUpdate,
    ListFilter, NewIssue,
};

/// The timestamp every write in this file carries.
const NOW: &str = "2026-12-22T17:52:01.123Z";

/// The escape table: every line that relate reads as a body-section marker
/// gets one leading space, and nothing else changes. The rows after the
/// markers are the ones that must stay untouched: `## notebook` (the word is a
/// boundary), `### Acceptance` (not the exact ATX prefix), `##  notes` (empty
/// marker), `##acceptance` and `##\tnotes` (the prefix must be exactly `## `,
/// two chars and a space), ` ## notes` (already indented, so idempotent) and
/// `text ## notes` (not at the line start).
///
/// The last four rows pin relate's identity fold exactly: lowercase then NFC
/// compose. `## de\u{0301}sign` composes to `désign`, not `design`; `\u{0130}`
/// lowercases to `i` plus a combining dot above, which composes to nothing
/// precomposed, so `## DES\u{0130}GN` is not `design`; `\u{017F}` (long s)
/// stays itself, so `## note\u{017F}` is not `notes`; and a tab after the word
/// still ends it (relate splits the first word on `char::is_whitespace`).
const TABLE: &[(&str, &str)] = &[
    ("## Acceptance criteria", " ## Acceptance criteria"),
    ("## Acceptance", " ## Acceptance"),
    ("## acceptance", " ## acceptance"),
    ("## NOTES", " ## NOTES"),
    ("## Notes on the design", " ## Notes on the design"),
    ("## notes   ", " ## notes   "),
    ("## notes\tfoo", " ## notes\tfoo"),
    ("## notes\u{00A0}foo", " ## notes\u{00A0}foo"),
    ("## notes\u{3000}foo", " ## notes\u{3000}foo"),
    ("## description", " ## description"),
    ("## design", " ## design"),
    (
        "## Acceptance criteria\nbody",
        " ## Acceptance criteria\nbody",
    ),
    ("a\r\n## notes\r\nb", "a\r\n ## notes\r\nb"),
    ("## notes\r\n", " ## notes\r\n"),
    // A marker as the last line with no trailing newline, and a marker after
    // a blank first line: the walk is `split_inclusive('\n')` and keeps both.
    ("body\n## notes", "body\n ## notes"),
    ("\n## notes", "\n ## notes"),
    ("## notebook", "## notebook"),
    ("### Acceptance", "### Acceptance"),
    ("##  notes", "##  notes"),
    ("##acceptance", "##acceptance"),
    (" ## notes", " ## notes"),
    ("text ## notes", "text ## notes"),
    ("## de\u{0301}sign", "## de\u{0301}sign"),
    ("## DES\u{0130}GN", "## DES\u{0130}GN"),
    ("## note\u{017F}", "## note\u{017F}"),
    ("##\tnotes", "##\tnotes"),
    ("", ""),
];

#[test]
fn escape_table() {
    for (input, want) in TABLE {
        let got = escape_body_text(input);
        assert_eq!(got, *want, "input {input:?}");
        assert_eq!(escape_body_text(&got), got, "idempotent for {input:?}");
    }
}

#[test]
fn marker_lines_are_escaped_into_the_store_and_read_back_with_the_space() {
    let data = temp_data("markers-store");
    let id = with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "markers".to_string(),
                // A marker as the value's FIRST line: relate cannot hold a
                // value with outer whitespace in the body, so the escaped
                // value is stored as a frontmatter property instead of the
                // bare body, and reads back identically either way.
                description: Some("## Acceptance criteria\nbody".to_string()),
                design: Some("d\n## Design decisions\nx".to_string()),
                acceptance: Some("## notes\ny".to_string()),
                notes: Some("## NOTES\tcol\n## notebook\nend".to_string()),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            NOW,
        )
    })
    .expect("create with marker lines")
    .id;
    let shown =
        with_store_read(&data, |conn| show_issue(conn, &id, false)).expect("reopen and show");
    assert_eq!(
        shown.description.as_deref(),
        Some(" ## Acceptance criteria\nbody")
    );
    assert_eq!(shown.design.as_deref(), Some("d\n ## Design decisions\nx"));
    assert_eq!(shown.acceptance.as_deref(), Some(" ## notes\ny"));
    assert_eq!(
        shown.notes.as_deref(),
        Some(" ## NOTES\tcol\n## notebook\nend")
    );
}

/// Every row of the escape table, written as an issue description and read
/// back through `show` and `export`: the stored text is the row's expected
/// value, the literal the table pins (not recomputed through the function
/// under test), and no reader undoes the space (ADR 0023, one-way).
///
/// A row whose first line is a marker is escaped to start with a space (and a
/// row with a leading blank line starts with whitespace), and relate cannot
/// hold a value with outer whitespace in the body — it stores that property as
/// frontmatter instead of the bare body — so the storage form differs while
/// the text, `show` and `export` read back identically.
#[test]
fn every_escape_table_variant_round_trips_as_a_description() {
    let data = temp_data("markers-table");
    let rows: Vec<(&str, &str)> = TABLE
        .iter()
        .copied()
        .filter(|(input, _)| !input.is_empty())
        .collect();
    let ids = with_store_write(&data, |conn| {
        let mut ids = Vec::with_capacity(rows.len());
        for (input, _) in &rows {
            let digest = create_issue(
                conn,
                &NewIssue {
                    title: format!("variant {input:?}"),
                    description: Some(input.to_string()),
                    ..NewIssue::default()
                },
                "rbd",
                "tester",
                NOW,
            )?;
            ids.push(digest.id);
        }
        Ok(ids)
    })
    .expect("create one issue per table variant");
    let (shown, exported) = with_store_read(&data, |conn| {
        let mut shown = Vec::with_capacity(ids.len());
        for id in &ids {
            shown.push(show_issue(conn, id, false)?);
        }
        let exported = export_lines(conn, false)?;
        Ok((shown, exported))
    })
    .expect("reopen, show and export");
    for ((input, want), (id, issue)) in rows.iter().zip(ids.iter().zip(shown.iter())) {
        assert_eq!(
            issue.description.as_deref(),
            Some(*want),
            "show {id} for {input:?}"
        );
        // The exported line reads the same stored text: no reader undoes the
        // escape (ADR 0023, one-way).
        let line = exported
            .iter()
            .map(|line| {
                serde_json::from_str::<serde_json::Value>(line).expect("an export line is JSON")
            })
            .find(|value| value["id"] == id.as_str())
            .unwrap_or_else(|| panic!("no export line for {id}"));
        assert_eq!(
            line["description"].as_str(),
            Some(*want),
            "export {id} for {input:?}"
        );
    }
}

/// The negative half of the drift proof: a row the escape leaves alone must
/// be accepted by relate as it stands and read back unchanged. Without it an
/// over-eager predicate — one that escaped a line relate never re-splits —
/// would still pass the round-trip test above, since relate accepts an
/// escaped line too.
#[test]
fn relate_stores_a_non_marker_line_unescaped() {
    let data = temp_data("markers-non-marker");
    let cases: Vec<&str> = TABLE
        .iter()
        .filter(|(input, want)| !input.is_empty() && input == want)
        .map(|(input, _)| *input)
        .collect();
    assert!(
        !cases.is_empty(),
        "the table has rows the escape leaves alone"
    );
    let ids = with_store_write(&data, |conn| {
        let mut ids = Vec::with_capacity(cases.len());
        for input in &cases {
            let digest = create_issue(
                conn,
                &NewIssue {
                    title: format!("non-marker {input:?}"),
                    description: Some(input.to_string()),
                    ..NewIssue::default()
                },
                "rbd",
                "tester",
                NOW,
            )?;
            ids.push(digest.id);
        }
        Ok(ids)
    })
    .expect("create one issue per non-marker variant");
    for (input, id) in cases.iter().zip(ids.iter()) {
        let issue = with_store_read(&data, |conn| show_issue(conn, id, false))
            .unwrap_or_else(|err| panic!("show {id} for {input:?}: {err}"));
        assert_eq!(
            issue.description.as_deref(),
            Some(*input),
            "relate kept {input:?} unchanged"
        );
    }
}

/// Every label that carries a body property escapes its marker lines on the
/// write: an Issue (`create_issue`, `update_issue`), a Wisp (`create_wisp`), a
/// Comment (`add_comment`) and a Memory (`remember`). One property is set per
/// write so a failure names the path that missed the escape.
///
/// `update_issue` sets only `description`: the escaped `notes` line written at
/// create time stays as it was (an update touches only the properties it
/// names). A second `remember` of the same text is a no-op, because `remember`
/// compares the escaped text it would store with the stored text.
#[test]
fn every_body_carrying_label_stores_an_escaped_marker_line() {
    let data = temp_data("labels");
    let now = NOW;
    let (issue_id, wisp_id, second_remember) = with_store_write(&data, |conn| {
        let issue = create_issue(
            conn,
            &NewIssue {
                title: "issue".to_string(),
                notes: Some("## notes\nn".to_string()),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            now,
        )?;
        // update sets only description; the escaped notes line stays as it was
        update_issue(
            conn,
            &IssueUpdate {
                id: issue.id.clone(),
                description: Some("## Acceptance criteria\nd".to_string()),
                ..IssueUpdate::default()
            },
            now,
        )?;
        let wisp = create_wisp(
            conn,
            &NewIssue {
                title: "wisp".to_string(),
                description: Some("## Design\nw".to_string()),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            now,
        )?;
        add_comment(conn, &issue.id, "## notes\nc", "tester", now)?;
        let first = remember(conn, "## design\nm", Some("key"), now)?;
        assert!(first.changed, "the first remember stores the memory");
        let second = remember(conn, "## design\nm", Some("key"), now)?;
        Ok((issue.id, wisp.id, second))
    })
    .expect("write with marker lines");
    assert!(
        !second_remember.changed,
        "the escaped text of a second remember is the stored text"
    );
    with_store_read(&data, |conn| {
        let issue = show_issue(conn, &issue_id, false)?;
        assert_eq!(
            issue.description.as_deref(),
            Some(" ## Acceptance criteria\nd")
        );
        assert_eq!(issue.notes.as_deref(), Some(" ## notes\nn"));
        assert_eq!(
            show_wisp(conn, &wisp_id, "rbd")?.description.as_deref(),
            Some(" ## Design\nw")
        );
        assert_eq!(list_comments(conn, &issue_id)?[0].text, " ## notes\nc");
        assert_eq!(recall(conn, "key")?.text, " ## design\nm");
        Ok(())
    })
    .expect("read back escaped text");
}

/// Every file under `root` that is store content (the notes and the committed
/// ontology), path to bytes. Relate's own cache and lease files (`.relate/`,
/// `.relate.lock`, `.relate.writer`) are skipped: they are rebuilt state, not
/// notes.
fn tree_bytes(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).expect("read the directory") {
            let path = entry.expect("a directory entry").path();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.starts_with(".relate") {
                continue;
            }
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.insert(path.clone(), std::fs::read(&path).expect("read the file"));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

/// ADR 0023: a NUL byte in a body property is relate's body refusal, which
/// rbd maps to `Error::Validation` (exit 6) naming the record and the body
/// properties the note carries. The refusal happens at the checkpoint after
/// the commit, so the store stays usable and the refused write is not left
/// pending.
#[test]
fn a_nul_byte_in_a_body_property_is_validation_naming_the_properties() {
    let data = temp_data("nul");
    let err = with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "nul".to_string(),
                description: Some("a\0b".to_string()),
                acceptance: Some("acc".to_string()),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            NOW,
        )
        .map(|_| ())
    })
    .expect_err("refused");
    match &err {
        Error::Validation(msg) => {
            // relate 1.7.0 renders: "folder codec 'markdown': unsupported: Issue/<id>.md: body: NUL byte in body text"
            assert!(msg.contains("body: NUL byte in body text"), "{msg}");
            assert!(msg.contains("Issue/"), "the record is named: {msg}");
            assert!(
                msg.contains("description") && msg.contains("acceptance"),
                "{msg}"
            );
        }
        other => panic!("expected Validation, got {other:?}"),
    }
    assert_eq!(err.exit_code(), 6);

    // The refusal happens at the checkpoint after the commit: the store stays
    // usable and the refused write is not left pending.
    let id = with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "after".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            NOW,
        )
    })
    .expect("a later create succeeds")
    .id;
    with_store_read(&data, |conn| {
        let all = list_issues(
            conn,
            &ListFilter {
                all: true,
                ..ListFilter::default()
            },
        )?;
        assert_eq!(
            all.iter().map(|d| d.title.as_str()).collect::<Vec<_>>(),
            vec!["after"]
        );
        assert_eq!(show_issue(conn, &id, false)?.title, "after");
        Ok(())
    })
    .expect("list and show work after the refusal");
}

/// ADR 0023: a conversion with one NUL record is `Error::Validation` (exit 6),
/// names the record and its body properties, writes no file, and leaves the
/// store usable: a later clean export converts and the refused record is
/// absent.
#[test]
fn convert_refuses_a_nul_record_with_validation_and_writes_no_notes() {
    let data = fresh("nul-convert");
    let root = data.parent().expect("the store root").to_path_buf();
    let nul_export = root.join("nul.jsonl");
    std::fs::write(
        &nul_export,
        concat!(
            r#"{"id":"bd-nul1","title":"Nul record","status":"open","priority":2,"issue_type":"task","#,
            r#""description":"a\u0000b","acceptance_criteria":"acc","created_at":"2026-12-22T17:52:01.123Z","#,
            r#""updated_at":"2026-12-22T17:52:01.123Z","created_by":"tester"}"#,
            "\n"
        ),
    )
    .expect("write the nul export");
    let before = tree_bytes(&data);
    let err = convert_from_bd(&ConvertRequest {
        data: data.clone(),
        prefix: "bd".to_string(),
        input: ConvertInput::File(nul_export),
        dry_run: false,
        skip_invalid: false,
        actor: "tester".to_string(),
    })
    .expect_err("the nul record is refused");
    match &err {
        Error::Validation(msg) => {
            assert!(msg.contains("body: NUL byte in body text"), "{msg}");
            assert!(msg.contains("Issue/"), "the record is named: {msg}");
            assert!(
                msg.contains("description") && msg.contains("acceptance"),
                "{msg}"
            );
        }
        other => panic!("expected Validation, got {other:?}"),
    }
    assert_eq!(err.exit_code(), 6);
    assert_eq!(
        tree_bytes(&data),
        before,
        "no note or ontology file changed"
    );
    let listed = with_store_read(&data, |conn| {
        list_issues(
            conn,
            &ListFilter {
                all: true,
                ..ListFilter::default()
            },
        )
    })
    .expect("list after the refusal");
    assert!(listed.is_empty(), "{listed:?}");

    // The store stays usable: a clean export converts and the refused record
    // is absent.
    let clean_export = root.join("clean.jsonl");
    std::fs::write(
        &clean_export,
        concat!(
            r#"{"id":"bd-ok1","title":"Clean record","status":"open","priority":2,"issue_type":"task","#,
            r#""created_at":"2026-12-22T17:52:01.123Z","updated_at":"2026-12-22T17:52:01.123Z","#,
            r#""created_by":"tester"}"#,
            "\n"
        ),
    )
    .expect("write the clean export");
    let outcome = convert_from_bd(&ConvertRequest {
        data: data.clone(),
        prefix: "bd".to_string(),
        input: ConvertInput::File(clean_export),
        dry_run: false,
        skip_invalid: false,
        actor: "tester".to_string(),
    })
    .expect("a clean export converts");
    assert_eq!(outcome.report.created.issues, 1);
    let listed = with_store_read(&data, |conn| {
        list_issues(
            conn,
            &ListFilter {
                all: true,
                ..ListFilter::default()
            },
        )
    })
    .expect("list after the clean convert");
    assert_eq!(
        listed.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        vec!["bd-ok1"]
    );
    let mut notes: Vec<String> = std::fs::read_dir(data.join("Issue"))
        .expect("the Issue notes")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        // Relate writes a directory index beside the notes; it is not a note.
        .filter(|name| name != "index.md")
        .collect();
    notes.sort();
    assert_eq!(notes, vec!["bd-ok1.md"]);
}

/// ADR 0023: a NUL byte in a memory's text is `Error::Validation` (exit 6)
/// naming the `Memory/` record and its `description` body property, and the
/// refused memory is not stored; the store stays usable.
#[test]
fn a_nul_byte_in_a_remembered_memory_is_validation_naming_the_memory_and_its_property() {
    let data = temp_data("nul-memory");
    let err = with_store_write(&data, |conn| {
        remember(conn, "a\0b", Some("key"), NOW).map(|_| ())
    })
    .expect_err("refused");
    match &err {
        Error::Validation(msg) => {
            assert!(msg.contains("body: NUL byte in body text"), "{msg}");
            assert!(msg.contains("Memory/"), "the record is named: {msg}");
            assert!(msg.contains("description"), "{msg}");
        }
        other => panic!("expected Validation, got {other:?}"),
    }
    assert_eq!(err.exit_code(), 6);

    // The refused memory was not stored and the store stays usable.
    with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "after".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            NOW,
        )
        .map(|_| ())
    })
    .expect("a later create succeeds");
    with_store_read(&data, |conn| {
        assert!(matches!(recall(conn, "key"), Err(Error::NotFound(_))));
        Ok(())
    })
    .expect("a read works after the refusal");
}

/// ADR 0023: a note that already carries a duplicated body section (a
/// hand-edited note, or one written by a tool that did not escape) is relate's
/// body refusal when the loader parses the note at open, not only at a
/// checkpoint. rbd maps it to `Error::Validation` (exit 6) through the one
/// body-error mapping in `store.rs`, naming the note; both a read and a write
/// open report it the same way.
#[test]
fn a_duplicated_body_section_in_a_note_is_validation_at_open() {
    let data = fresh("open-dup-section");
    let id = "rbd-a1b2";
    // The bare body (description) carries a `## notes` marker heading while
    // the note also carries a `## notes` section, so the loader sees the
    // section twice.
    let note = format!(
        "---\ntype: Issue\ntype_property: task\ncreated_at: {NOW}\nname: {id}\npriority: 2\n\
         status: open\ntitle: \"Duplicated section\"\nupdated_at: {NOW}\n---\n\n\
         a\n## notes\nb\n\n## notes\n\nn\n"
    );
    std::fs::create_dir_all(data.join("Issue")).expect("create the Issue folder");
    let path = data.join("Issue").join(format!("{id}.md"));
    std::fs::write(&path, &note).expect("write the hand-edited note");

    let err = with_store_read(&data, |conn| show_issue(conn, id, false).map(|_| ()))
        .expect_err("the duplicated section refuses the read open");
    match &err {
        Error::Validation(msg) => {
            assert!(
                msg.contains("body:"),
                "the refusal carries relate's text: {msg}"
            );
            assert!(
                msg.contains(&format!("Issue/{id}.md")),
                "the note is named: {msg}"
            );
        }
        other => panic!("expected Validation, got {other:?}"),
    }
    assert_eq!(err.exit_code(), 6);

    let err = with_store_write(&data, |conn| show_issue(conn, id, false).map(|_| ()))
        .expect_err("the duplicated section refuses the write open");
    match &err {
        Error::Validation(msg) => {
            assert!(
                msg.contains("body:"),
                "the refusal carries relate's text: {msg}"
            );
            assert!(
                msg.contains(&format!("Issue/{id}.md")),
                "the note is named: {msg}"
            );
        }
        other => panic!("expected Validation, got {other:?}"),
    }
    assert_eq!(err.exit_code(), 6);
    assert_eq!(
        std::fs::read_to_string(&path).expect("read the hand-edited note"),
        note,
        "the refused open wrote no note"
    );
}
