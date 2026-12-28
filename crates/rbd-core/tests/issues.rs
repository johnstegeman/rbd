//! Issue operations against a real markdown store: the round-trip property for
//! hostile text in titles and bodies, and the note's canonical form.

use std::path::PathBuf;

use rbd_core::{create_issue, show_issue, with_store_read, with_store_write, Error, NewIssue};

/// The `data` directory of a fresh store directory, so the store's lock file
/// (`<root>/lock`) belongs to this test alone.
fn temp_data(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("rbd-issues-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("create the temp vault");
    data
}

fn text(value: &str) -> &str {
    value
}

/// Text that is awkward for markdown, YAML frontmatter and the note format.
const HOSTILE: &[&str] = &[
    "plain",
    "with: a colon",
    "with # a hash",
    "double \"quotes\" and single 'quotes'",
    "---",
    "- leading dash",
    "a\n- dash line after a newline",
    "unicode héllo ☃ 日本語",
    "trailing spaces   ",
    "back\\slash and \ttab",
    "  leading spaces",
    "colon: at the start",
    "#hash at the start",
    "> quoted",
    "key: value\nkey2: value2",
    "[[a wikilink]]",
    "%percent & ampersand * star",
];

#[test]
fn hostile_text_round_trips_through_title_and_body() {
    let data = temp_data("hostile");
    let now = "2026-12-22T17:52:01.123Z";

    let mut made: Vec<(String, NewIssue)> = Vec::new();
    with_store_write(&data, |conn| {
        for (index, fragment) in HOSTILE.iter().enumerate() {
            let new = NewIssue {
                title: format!("{fragment} title {index}"),
                description: Some(format!("{fragment}\nsecond line of body {index}")),
                design: Some(format!("design {fragment}")),
                acceptance: Some(format!("acceptance {fragment}")),
                notes: Some(format!("notes {fragment}")),
                external_ref: Some(format!("https://example.test/{index}?a=1&b=2#frag")),
                labels: vec![format!("label-{index}"), "common".to_string()],
                ..NewIssue::default()
            };
            let digest = create_issue(conn, &new, "rbd", "tester", now)?;
            made.push((digest.id, new));
        }
        // Very long title and body.
        let long_title = format!("{} end", "long title ".repeat(400));
        let long_body = format!("{} end", "long body line\n".repeat(5_000));
        let new = NewIssue {
            title: long_title,
            description: Some(long_body.clone()),
            ..NewIssue::default()
        };
        let digest = create_issue(conn, &new, "rbd", "tester", now)?;
        made.push((digest.id, new));
        Ok(())
    })
    .expect("create the hostile issues");

    for (id, new) in &made {
        let issue = with_store_read(&data, |conn| show_issue(conn, id, false))
            .unwrap_or_else(|err| panic!("show {id}: {err}"));
        assert_eq!(&issue.title, &new.title, "title round trip for {id}");
        assert_eq!(issue.description, new.description, "description for {id}");
        assert_eq!(issue.design, new.design, "design for {id}");
        assert_eq!(issue.acceptance, new.acceptance, "acceptance for {id}");
        assert_eq!(issue.notes, new.notes, "notes for {id}");
        assert_eq!(
            issue.external_ref, new.external_ref,
            "external_ref for {id}"
        );
        let mut expected_labels = new.labels.clone();
        expected_labels.sort();
        assert_eq!(issue.labels, expected_labels, "labels for {id}");
        assert_eq!(issue.status, "open");
        assert_eq!(issue.type_, "task");
        assert_eq!(issue.priority, 2);
        assert_eq!(issue.created_by, "tester");
        assert_eq!(issue.created_at, now);
        assert_eq!(issue.updated_at, now);
    }

    // Every issue produced a note file under Issue/.
    for (id, _) in &made {
        assert!(
            data.join("Issue").join(format!("{id}.md")).is_file(),
            "missing note for {id}"
        );
    }
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_newline_in_a_title_round_trips_because_relate_encodes_it() {
    // Verified on relate 1.7.0: a newline is written to the note as a YAML
    // double-quoted `\n` escape and read back unchanged, so titles may contain
    // newlines (implementation spec section 4).
    let data = temp_data("newline-title");
    let title = "first line\nsecond line";
    let id = with_store_write(&data, |conn| {
        let new = NewIssue {
            title: title.to_string(),
            ..NewIssue::default()
        };
        Ok(create_issue(conn, &new, "rbd", "tester", "2026-12-22T17:52:01.123Z")?.id)
    })
    .expect("create");
    let note = std::fs::read_to_string(data.join("Issue").join(format!("{id}.md"))).expect("note");
    assert!(
        note.contains(r#"title: "first line\nsecond line""#),
        "the newline is written as a YAML escape:\n{note}"
    );
    let issue = with_store_read(&data, |conn| show_issue(conn, &id, false)).expect("show");
    assert_eq!(issue.title, title);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn an_empty_title_is_a_validation_error() {
    let data = temp_data("empty-title");
    let err = with_store_write(&data, |conn| {
        let new = NewIssue {
            title: "   ".to_string(),
            ..NewIssue::default()
        };
        create_issue(conn, &new, "rbd", "tester", "2026-12-22T17:52:01.123Z")
    })
    .expect_err("an empty title is refused");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert!(matches!(err, Error::Validation(_)));
    let _ = std::fs::remove_dir_all(&data);
}
#[test]
fn labels_are_sorted_deduplicated_and_never_empty() {
    let data = temp_data("labels");
    let now = "2026-12-22T17:52:01.123Z";
    let id = with_store_write(&data, |conn| {
        let new = NewIssue {
            title: "Labelled".to_string(),
            labels: vec!["beta".to_string(), "alpha".to_string(), "beta".to_string()],
            ..NewIssue::default()
        };
        Ok(create_issue(conn, &new, "rbd", "tester", now)?.id)
    })
    .expect("create");
    let issue = with_store_read(&data, |conn| show_issue(conn, &id, false)).expect("show");
    assert_eq!(issue.labels, vec!["alpha".to_string(), "beta".to_string()]);

    let err = with_store_write(&data, |conn| {
        let new = NewIssue {
            title: "Empty label".to_string(),
            labels: vec!["  ".to_string()],
            ..NewIssue::default()
        };
        create_issue(conn, &new, "rbd", "tester", now)
    })
    .expect_err("an empty label is refused");
    assert_eq!(err.exit_code(), 6, "{err:?}");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn two_creates_in_a_row_survive_a_reopen() {
    let data = temp_data("two-creates");
    let now = "2026-12-22T17:52:01.123Z";
    let (first, second) = with_store_write(&data, |conn| {
        let a = create_issue(
            conn,
            &NewIssue {
                title: text("First").to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            now,
        )?;
        let b = create_issue(
            conn,
            &NewIssue {
                title: text("Second").to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            now,
        )?;
        Ok((a.id, b.id))
    })
    .expect("two creates");
    assert_ne!(first, second);
    let reopened = with_store_read(&data, |conn| {
        let a = show_issue(conn, &first, false)?;
        let b = show_issue(conn, &second, false)?;
        Ok((a.title, b.title))
    })
    .expect("reopen and show");
    assert_eq!(reopened, ("First".to_string(), "Second".to_string()));
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn the_note_for_a_created_issue_is_already_canonical() {
    // A note that is not in relate's canonical form is rewritten at the next
    // checkpoint that writes anything (ADR 0002). Create one issue, snapshot
    // its note bytes, create a second issue (so the checkpoint writes) and
    // assert the first note's bytes did not change.
    let data = temp_data("canonical");
    let now = "2026-12-22T17:52:01.123Z";
    let first = with_store_write(&data, |conn| {
        let new = NewIssue {
            title: "A canonical: note with # marks & \"quotes\"".to_string(),
            description: Some("Line one.\n\nLine two.".to_string()),
            design: Some("Design text.".to_string()),
            acceptance: Some("Acceptance text.".to_string()),
            notes: Some("Notes text.".to_string()),
            labels: vec!["beta".to_string(), "alpha".to_string()],
            ..NewIssue::default()
        };
        Ok(create_issue(conn, &new, "rbd", "tester", now)?.id)
    })
    .expect("create the first issue");
    let note_path = data.join("Issue").join(format!("{first}.md"));
    let before = std::fs::read(&note_path).expect("read the first note");
    let before_text = String::from_utf8(before.clone()).expect("utf-8");

    with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "A second issue".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            now,
        )?;
        Ok(())
    })
    .expect("create the second issue");
    let after = std::fs::read(&note_path).expect("re-read the first note");
    assert_eq!(
        before, after,
        "the first note was rewritten, so it was not canonical"
    );

    // The shape of the note: label first, properties sorted by name, the
    // `type` property mirrored as `type_property`, body then `##` sections.
    assert!(
        before_text.starts_with("---\ntype: Issue\ntype_property: task\n"),
        "{before_text}"
    );
    for expected in [
        "name: ",
        "title: ",
        "status: open",
        "priority: 2",
        "created_by: tester",
        "created_at: 2026-12-22T17:52:01.123Z",
        "updated_at: 2026-12-22T17:52:01.123Z",
        "\nLine one.\n\nLine two.\n",
        "## design",
        "## acceptance",
        "## notes",
    ] {
        assert!(
            before_text.contains(expected),
            "missing {expected:?} in:\n{before_text}"
        );
    }
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_three_character_hash_resolves_by_full_id_and_bare_hash() {
    // ADR 0014: an existing bd id carries a 3-character hash. Resolution is
    // not widened for it: the full id matches exactly and the bare hash
    // matches the hash part.
    let data = temp_data("three-char-hash");
    let now = "2026-12-22T17:52:01.123Z";
    with_store_write(&data, |conn| {
        let mut bound = std::collections::BTreeMap::new();
        bound.insert("name".to_string(), relate::Value::String("bd-lci".into()));
        bound.insert(
            "title".to_string(),
            relate::Value::String("A bd issue".into()),
        );
        bound.insert("now".to_string(), relate::Value::String(now.into()));
        conn.query_with_params(
            "CREATE (n:Issue {name: $name, title: $title, status: 'open', \
             priority: 2, type: 'task', created_at: $now, updated_at: $now, \
             created_by: 'tester'})",
            bound,
        )
        .map_err(|err| Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("seed bd-lci");

    let full =
        with_store_read(&data, |conn| show_issue(conn, "bd-lci", false)).expect("show by full id");
    assert_eq!(full.id, "bd-lci");
    assert_eq!(full.title, "A bd issue");
    let bare =
        with_store_read(&data, |conn| show_issue(conn, "lci", false)).expect("show by bare hash");
    assert_eq!(bare.id, "bd-lci");
    assert_eq!(bare.title, "A bd issue");
    let _ = std::fs::remove_dir_all(&data);
}
