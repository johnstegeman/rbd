//! Issue and gate metadata (`docs/superpowers/specs/2026-12-29-issue-write-path-design.md`):
//! a flat string map stored one `meta.<key>` property per key, the key regex
//! and byte limits, the 256-key rule, the no-op write rule and the reader
//! that skips what it cannot read as a string.
mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::{build_graph, fresh, params, temp_data, text, Graph};
use rbd_core::metadata::{self, MAX_KEYS, MAX_KEY_BYTES, MAX_VALUE_BYTES};
use rbd_core::{
    add_gate, close_issue, create_issue, create_wisp, list_gates, list_issues, resolve_gate,
    show_issue, update_gate_metadata, update_issue, update_routed, with_store_read,
    with_store_write, Error, IssueUpdate, ListFilter, NewIssue, UpdateOutcome,
};

const AT: &str = "2026-12-29T12:00:00.000Z";
const LATER: &str = "2026-12-29T12:05:00.000Z";

fn new_issue(title: &str) -> NewIssue {
    NewIssue {
        title: title.to_string(),
        ..NewIssue::default()
    }
}

fn set(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn keys(values: &[&str]) -> Vec<String> {
    values.iter().map(|key| key.to_string()).collect()
}

/// Open the store read-only and `show` the issue's metadata, so the answer
/// has come back through the note file.
fn shown_metadata(data: &Path, id: &str) -> BTreeMap<String, String> {
    with_store_read(data, |conn| Ok(show_issue(conn, id, false)?.metadata))
        .expect("show the issue's metadata")
}

fn issue_note(data: &Path, id: &str) -> std::path::PathBuf {
    data.join("Issue").join(format!("{id}.md"))
}

#[test]
fn set_and_remove_round_trip_and_remove_is_truly_absent() {
    let data = fresh("metadata-roundtrip");
    let id = with_store_write(&data, |conn| {
        let id = create_issue(conn, &new_issue("cost tracking"), "rbd", "tester", AT)?.id;
        let digest = update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: set(&[("cost.total", "0.12")]),
                ..IssueUpdate::default()
            },
            AT,
        )?;
        assert_eq!(digest.id, id);
        Ok(id)
    })
    .expect("set metadata");

    assert_eq!(
        shown_metadata(&data, &id),
        BTreeMap::from([("cost.total".to_string(), "0.12".to_string())])
    );

    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                remove_metadata: keys(&["cost.total"]),
                ..IssueUpdate::default()
            },
            LATER,
        )?;
        Ok(())
    })
    .expect("remove metadata");

    assert!(
        shown_metadata(&data, &id).is_empty(),
        "the removed key is gone from show"
    );
    let note = std::fs::read_to_string(issue_note(&data, &id)).expect("read the note");
    assert!(!note.contains("cost.total"), "{note}");
    with_store_read(&data, |conn| {
        let rows = conn
            .query_with_params(
                "MATCH (i:Issue {name: $id}) RETURN properties(i)",
                params(&[("id", text(&id))]),
            )
            .map_err(|err| Error::Unexpected(err.to_string()))?;
        let props = rows
            .rows
            .first()
            .and_then(|row| row.first())
            .cloned()
            .expect("the properties map");
        match props {
            relate::Value::Map(map) => {
                let leftover: Vec<&String> =
                    map.keys().filter(|key| key.starts_with("meta.")).collect();
                assert!(
                    leftover.is_empty(),
                    "leftover meta properties: {leftover:?}"
                );
            }
            other => panic!("properties(i) is a map, got {other:?}"),
        }
        Ok(())
    })
    .expect("no meta properties remain");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn mixed_case_dotted_key_and_value_with_equals_round_trip() {
    let data = fresh("metadata-utf8");
    let key = "cost.agents.Abc.tokens.cacheRead";
    let equals = "a=b=c";
    let utf8_value = "é".repeat(500); // 1000 bytes, 500 characters
    assert_eq!(utf8_value.len(), 1000);
    let id = with_store_write(&data, |conn| {
        let id = create_issue(conn, &new_issue("mixed case"), "rbd", "tester", AT)?.id;
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: vec![
                    (key.to_string(), equals.to_string()),
                    ("note.utf8".to_string(), utf8_value.clone()),
                ],
                ..IssueUpdate::default()
            },
            AT,
        )?;
        Ok(id)
    })
    .expect("set metadata");

    let shown = shown_metadata(&data, &id);
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert_eq!(shown.get(key).map(String::as_str), Some(equals));
    assert_eq!(
        shown.get("note.utf8").map(String::as_str),
        Some(utf8_value.as_str())
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn no_op_metadata_call_writes_nothing() {
    let data = fresh("metadata-noop");
    let id = with_store_write(&data, |conn| {
        let id = create_issue(conn, &new_issue("no-op"), "rbd", "tester", AT)?.id;
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: set(&[("k", "v")]),
                ..IssueUpdate::default()
            },
            AT,
        )?;
        Ok(id)
    })
    .expect("set metadata");
    let note = issue_note(&data, &id);
    let before = std::fs::read(&note).expect("read the note");
    assert_eq!(
        shown_metadata(&data, &id).get("k").map(String::as_str),
        Some("v")
    );

    // Removing a key that is absent is a no-op.
    let digest = with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                remove_metadata: keys(&["absent.key"]),
                ..IssueUpdate::default()
            },
            LATER,
        )
    })
    .expect("remove an absent key");
    assert_eq!(digest.updated_at, AT, "updated_at must not move");
    assert_eq!(
        std::fs::read(&note).expect("read the note"),
        before,
        "the note bytes must be identical"
    );

    // Setting a key to the value it already holds is a no-op.
    let digest = with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: set(&[("k", "v")]),
                ..IssueUpdate::default()
            },
            LATER,
        )
    })
    .expect("set a key to its current value");
    assert_eq!(digest.updated_at, AT, "updated_at must not move");
    assert_eq!(
        std::fs::read(&note).expect("read the note"),
        before,
        "the note bytes must be identical"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_title_and_metadata_update_land_together() {
    let data = fresh("metadata-title-and-metadata");
    let id = with_store_write(&data, |conn| {
        create_issue(conn, &new_issue("old title"), "rbd", "tester", AT).map(|digest| digest.id)
    })
    .expect("create the issue");
    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                title: Some("new title".to_string()),
                set_metadata: set(&[("cost.total", "0.12")]),
                ..IssueUpdate::default()
            },
            LATER,
        )?;
        Ok(())
    })
    .expect("update the title and the metadata in one call");

    let shown = with_store_read(&data, |conn| show_issue(conn, &id, false)).expect("show");
    assert_eq!(shown.title, "new title", "the title clause landed");
    assert_eq!(
        shown.metadata,
        BTreeMap::from([("cost.total".to_string(), "0.12".to_string())]),
        "the metadata clause landed"
    );
    assert_eq!(shown.updated_at, LATER);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn limits_are_counted_in_bytes() {
    // A key of 128 bytes is fine; 129 is exit 6.
    metadata::validate_key(&"k".repeat(MAX_KEY_BYTES)).expect("a 128-byte key");
    let err = metadata::validate_key(&"k".repeat(MAX_KEY_BYTES + 1)).unwrap_err();
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert_eq!(err.exit_code(), 6);

    // A value of 1,024 bytes is fine; 1,025 is exit 6. Bytes, not characters:
    // the accepted value is 512 two-byte characters.
    let ok_value = "é".repeat(512);
    assert_eq!(ok_value.len(), MAX_VALUE_BYTES);
    assert_eq!(ok_value.chars().count(), 512);
    metadata::validate_value(&ok_value).expect("a 1024-byte value");
    for too_long in ["é".repeat(513), "a".repeat(MAX_VALUE_BYTES + 1)] {
        let err = metadata::validate_value(&too_long).unwrap_err();
        assert!(matches!(err, Error::Validation(_)), "{err:?}");
        assert_eq!(err.exit_code(), 6);
    }

    // 256 keys are fine; a 257th is exit 6.
    let full: Vec<(String, String)> = (0..MAX_KEYS)
        .map(|index| (format!("k{index}"), "v".to_string()))
        .collect();
    let desired = metadata::apply(&BTreeMap::new(), &full, &[]).expect("256 keys are allowed");
    assert_eq!(desired.len(), MAX_KEYS);
    let err = metadata::apply(&desired, &set(&[("one.too.many", "v")]), &[]).unwrap_err();
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert_eq!(err.exit_code(), 6);
}

#[test]
fn removing_a_key_and_adding_one_on_a_full_node_is_allowed() {
    // The pure rule: removing a key and adding one does not grow the count.
    let full: BTreeMap<String, String> = (0..MAX_KEYS)
        .map(|index| (format!("k{index}"), "v".to_string()))
        .collect();
    let desired = metadata::apply(&full, &set(&[("new.key", "v")]), &keys(&["k0"]))
        .expect("removing one and adding one on a full node is allowed");
    assert_eq!(desired.len(), MAX_KEYS);
    assert_eq!(desired.get("new.key").map(String::as_str), Some("v"));
    assert!(!desired.contains_key("k0"));

    // And through the store: the same call on a 256-key issue succeeds, a new
    // key with no removal is refused, and an overwrite is allowed.
    let data = fresh("metadata-full");
    let pairs: Vec<(String, String)> = (0..MAX_KEYS)
        .map(|index| (format!("k{index}"), "v".to_string()))
        .collect();
    let id = with_store_write(&data, |conn| {
        let id = create_issue(conn, &new_issue("full"), "rbd", "tester", AT)?.id;
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: pairs.clone(),
                ..IssueUpdate::default()
            },
            AT,
        )?;
        Ok(id)
    })
    .expect("fill the node to 256 keys");

    let digest = with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: set(&[("new.key", "v")]),
                remove_metadata: keys(&["k0"]),
                ..IssueUpdate::default()
            },
            LATER,
        )
    })
    .expect("remove one and add one");
    assert_eq!(digest.updated_at, LATER);
    let shown = shown_metadata(&data, &id);
    assert_eq!(shown.len(), MAX_KEYS);
    assert!(!shown.contains_key("k0"));
    assert_eq!(shown.get("new.key").map(String::as_str), Some("v"));

    let err = with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: set(&[("another", "v")]),
                ..IssueUpdate::default()
            },
            LATER,
        )
    })
    .unwrap_err();
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert_eq!(err.exit_code(), 6);

    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: set(&[("new.key", "w")]),
                ..IssueUpdate::default()
            },
            LATER,
        )?;
        Ok(())
    })
    .expect("overwriting an existing key on a full node is allowed");
    assert_eq!(
        shown_metadata(&data, &id)
            .get("new.key")
            .map(String::as_str),
        Some("w")
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn setting_and_removing_the_same_key_is_usage() {
    let err = metadata::apply(
        &BTreeMap::new(),
        &set(&[("same.key", "v")]),
        &keys(&["same.key"]),
    )
    .unwrap_err();
    assert!(matches!(err, Error::Usage(_)), "{err:?}");
    assert_eq!(err.exit_code(), 2);

    let data = fresh("metadata-usage");
    let id = with_store_write(&data, |conn| {
        create_issue(conn, &new_issue("same key"), "rbd", "tester", AT).map(|digest| digest.id)
    })
    .expect("create the issue");
    let err = with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: set(&[("same.key", "v")]),
                remove_metadata: keys(&["same.key"]),
                ..IssueUpdate::default()
            },
            LATER,
        )
    })
    .unwrap_err();
    assert!(matches!(err, Error::Usage(_)), "{err:?}");
    assert_eq!(err.exit_code(), 2);
    assert!(shown_metadata(&data, &id).is_empty());
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn key_regex_is_enforced() {
    for good in [
        "a",
        "cost.total",
        "cost.agents.Abc.tokens.cacheRead",
        "A_b-1",
        "a.b-c_D.9",
    ] {
        metadata::validate_key(good).unwrap_or_else(|err| panic!("{good}: {err:?}"));
    }
    for bad in [
        "",
        ".a",
        "a.",
        "a..b",
        "a b",
        "a=b",
        "cost/agents",
        "kéy",
        "a\nb",
        "cost.*",
        "cost:total",
    ] {
        let err = metadata::validate_key(bad).unwrap_err();
        assert!(matches!(err, Error::Validation(_)), "{bad:?}: {err:?}");
        assert_eq!(err.exit_code(), 6);
    }
}

#[test]
fn unreadable_meta_properties_are_skipped() {
    let data = fresh("metadata-unreadable");
    let id = "rbd-a1b2";
    let note = format!(
        "---\ntype: Issue\ntype_property: task\ncreated_at: {AT}\nname: {id}\npriority: 2\n\
         status: open\ntitle: \"Unreadable metadata\"\nupdated_at: {AT}\n\
         meta.: x\nmeta.n: 5\n---\n"
    );
    std::fs::create_dir_all(data.join("Issue")).expect("create the Issue folder");
    std::fs::write(issue_note(&data, id), note).expect("write the hand-edited note");

    let shown = with_store_read(&data, |conn| show_issue(conn, id, false)).expect("show the issue");
    assert!(
        shown.metadata.is_empty(),
        "unreadable meta properties are skipped: {:?}",
        shown.metadata
    );

    // A metadata write still works and keeps ignoring what it cannot read.
    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.to_string(),
                set_metadata: set(&[("ok.key", "1")]),
                ..IssueUpdate::default()
            },
            LATER,
        )?;
        Ok(())
    })
    .expect("set metadata on the hand-edited issue");
    let shown = shown_metadata(&data, id);
    assert_eq!(
        shown,
        BTreeMap::from([("ok.key".to_string(), "1".to_string())])
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn gate_metadata_round_trips() {
    let data = fresh("metadata-gate");
    let gate_id = with_store_write(&data, |conn| {
        let issue = create_issue(conn, &new_issue("held by a gate"), "rbd", "tester", AT)?;
        let gate = add_gate(conn, &issue.id, Some("review"), "human", "tester", AT)?;
        assert!(gate.metadata.is_empty(), "a new gate has no metadata");
        let updated = update_gate_metadata(
            conn,
            &gate.id,
            &set(&[("review.verdict", "done")]),
            &[],
            LATER,
        )?;
        assert_eq!(
            updated.metadata.get("review.verdict").map(String::as_str),
            Some("done")
        );
        Ok(gate.id)
    })
    .expect("set gate metadata");

    // A fresh read comes back through the note file.
    with_store_read(&data, |conn| {
        let gates = list_gates(conn, None, true)?;
        assert_eq!(gates.len(), 1);
        assert_eq!(gates[0].id, gate_id);
        assert_eq!(
            gates[0].metadata.get("review.verdict").map(String::as_str),
            Some("done")
        );
        Ok(())
    })
    .expect("gate rows carry metadata");
    with_store_write(&data, |conn| {
        let resolved = resolve_gate(conn, &gate_id, LATER)?;
        assert_eq!(
            resolved
                .gate
                .metadata
                .get("review.verdict")
                .map(String::as_str),
            Some("done")
        );
        Ok(())
    })
    .expect("a resolved gate row carries metadata");

    // Removing an absent key writes nothing: `updated_at` stays put.
    let gate_updated_at = |conn: &mut relate::Connection| -> rbd_core::Result<String> {
        let rows = conn
            .query_with_params(
                "MATCH (g:Gate {name: $id}) RETURN g.updated_at",
                params(&[("id", text(&gate_id))]),
            )
            .map_err(|err| Error::Unexpected(err.to_string()))?;
        Ok(rows
            .rows
            .first()
            .and_then(|row| row.first())
            .and_then(|value| match value {
                relate::Value::String(stamp) => Some(stamp.to_string()),
                _ => None,
            })
            .unwrap_or_default())
    };
    let before = with_store_read(&data, gate_updated_at).expect("read the gate's updated_at");
    assert_eq!(before, LATER);
    with_store_write(&data, |conn| {
        let same = update_gate_metadata(
            conn,
            &gate_id,
            &[],
            &keys(&["absent.key"]),
            "2026-12-29T12:10:00.000Z",
        )?;
        assert_eq!(
            same.metadata.get("review.verdict").map(String::as_str),
            Some("done")
        );
        Ok(())
    })
    .expect("removing an absent key is a no-op");
    let after = with_store_read(&data, gate_updated_at).expect("read the gate's updated_at");
    assert_eq!(
        after, before,
        "a no-op gate metadata call must not move updated_at"
    );

    // A missing gate is exit 3.
    let err = with_store_write(&data, |conn| {
        update_gate_metadata(conn, "gate-missing0", &set(&[("k", "v")]), &[], LATER)
    })
    .unwrap_err();
    assert!(matches!(err, Error::NotFound(_)), "{err:?}");
    assert_eq!(err.exit_code(), 3);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_missing_gate_with_a_bad_metadata_key_is_validation() {
    let data = fresh("metadata-gate-bad-key");
    let err = with_store_write(&data, |conn| {
        update_gate_metadata(conn, "gate-missing0", &set(&[("bad key", "v")]), &[], LATER)
    })
    .unwrap_err();
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert_eq!(
        err.exit_code(),
        6,
        "the request is validated before the lookup"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn create_writes_metadata_after_the_note_and_refuses_a_bad_key() {
    let data = fresh("metadata-create");
    let id = with_store_write(&data, |conn| {
        let digest = create_issue(
            conn,
            &NewIssue {
                title: "born with metadata".to_string(),
                set_metadata: set(&[("cost.total", "0.12"), ("a.b", "x")]),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            AT,
        )?;
        Ok(digest.id)
    })
    .expect("create with metadata");
    assert_eq!(
        shown_metadata(&data, &id),
        BTreeMap::from([
            ("a.b".to_string(), "x".to_string()),
            ("cost.total".to_string(), "0.12".to_string()),
        ])
    );

    // A bad key refuses the whole create: nothing is written.
    let err = with_store_write(&data, |conn| {
        create_issue(
            conn,
            &NewIssue {
                title: "never created".to_string(),
                set_metadata: set(&[("bad key", "v")]),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            LATER,
        )
    })
    .unwrap_err();
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert_eq!(err.exit_code(), 6);
    let issues = with_store_read(&data, |conn| list_issues(conn, &ListFilter::default()))
        .expect("list issues");
    assert_eq!(
        issues.len(),
        1,
        "the refused create wrote nothing: {issues:?}"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn wisps_refuse_metadata() {
    let data = fresh("metadata-wisp");
    let err = with_store_write(&data, |conn| {
        create_wisp(
            conn,
            &NewIssue {
                title: "a wisp".to_string(),
                set_metadata: set(&[("cost.total", "0.12")]),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            AT,
        )
    })
    .unwrap_err();
    assert!(matches!(err, Error::Usage(_)), "{err:?}");
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.message(), "wisps have no metadata");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn update_routed_on_a_gate_id_touches_metadata_only() {
    let data = fresh("metadata-routed-gate");
    let gate_id = with_store_write(&data, |conn| {
        let issue = create_issue(conn, &new_issue("held by a gate"), "rbd", "tester", AT)?;
        let gate = add_gate(conn, &issue.id, Some("review"), "human", "tester", AT)?;
        let outcome = update_routed(
            conn,
            &IssueUpdate {
                id: gate.id.clone(),
                set_metadata: set(&[("review.verdict", "done")]),
                ..IssueUpdate::default()
            },
            "rbd",
            LATER,
        )?;
        match outcome {
            UpdateOutcome::Gate(gate) => {
                assert_eq!(
                    gate.metadata.get("review.verdict").map(String::as_str),
                    Some("done")
                );
                Ok(gate.id)
            }
            other => panic!("expected a gate row, got {other:?}"),
        }
    })
    .expect("a gate id routes to update_gate_metadata");
    with_store_read(&data, |conn| {
        let gates = list_gates(conn, None, true)?;
        assert_eq!(gates.len(), 1);
        assert_eq!(gates[0].id, gate_id);
        assert_eq!(
            gates[0].metadata.get("review.verdict").map(String::as_str),
            Some("done")
        );
        Ok(())
    })
    .expect("the gate row carries the metadata");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn update_routed_on_a_gate_id_refuses_a_non_metadata_field() {
    let data = fresh("metadata-routed-gate-title");
    let err = with_store_write(&data, |conn| {
        let issue = create_issue(conn, &new_issue("held by a gate"), "rbd", "tester", AT)?;
        let gate = add_gate(conn, &issue.id, Some("review"), "human", "tester", AT)?;
        update_routed(
            conn,
            &IssueUpdate {
                id: gate.id,
                title: Some("x".to_string()),
                set_metadata: set(&[("review.verdict", "done")]),
                ..IssueUpdate::default()
            },
            "rbd",
            LATER,
        )
    })
    .unwrap_err();
    assert!(matches!(err, Error::Usage(_)), "{err:?}");
    assert_eq!(err.exit_code(), 2);
    assert!(err.message().starts_with("gate gate-"), "{}", err.message());
    assert!(
        err.message().ends_with(" takes metadata only"),
        "{}",
        err.message()
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn update_routed_on_a_wisp_id_refuses_metadata() {
    let data = fresh("metadata-routed-wisp");
    let err = with_store_write(&data, |conn| {
        let wisp = create_wisp(conn, &new_issue("a wisp"), "rbd", "tester", AT)?;
        update_routed(
            conn,
            &IssueUpdate {
                id: wisp.id,
                set_metadata: set(&[("cost.total", "0.12")]),
                ..IssueUpdate::default()
            },
            "rbd",
            LATER,
        )
    })
    .unwrap_err();
    assert!(matches!(err, Error::Usage(_)), "{err:?}");
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.message(), "wisps have no metadata");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn update_routed_on_an_issue_id_returns_its_digest() {
    let data = fresh("metadata-routed-issue");
    let id = with_store_write(&data, |conn| {
        let issue = create_issue(conn, &new_issue("ordinary issue"), "rbd", "tester", AT)?;
        let outcome = update_routed(
            conn,
            &IssueUpdate {
                id: issue.id.clone(),
                set_metadata: set(&[("cost.total", "0.12")]),
                ..IssueUpdate::default()
            },
            "rbd",
            LATER,
        )?;
        match outcome {
            UpdateOutcome::Issue(digest) => {
                assert_eq!(digest.id, issue.id);
                Ok(digest.id)
            }
            other => panic!("expected an issue digest, got {other:?}"),
        }
    })
    .expect("an issue id routes to update_issue");
    assert_eq!(
        shown_metadata(&data, &id),
        BTreeMap::from([("cost.total".to_string(), "0.12".to_string())])
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn update_routed_on_a_gate_id_with_no_flags_is_a_usage_error() {
    let data = fresh("metadata-routed-gate-no-flags");
    let err = with_store_write(&data, |conn| {
        let issue = create_issue(conn, &new_issue("held by a gate"), "rbd", "tester", AT)?;
        let gate = add_gate(conn, &issue.id, Some("review"), "human", "tester", AT)?;
        update_routed(
            conn,
            &IssueUpdate {
                id: gate.id,
                ..IssueUpdate::default()
            },
            "rbd",
            LATER,
        )
    })
    .unwrap_err();
    assert!(matches!(err, Error::Usage(_)), "{err:?}");
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.message(), "no changes given to update");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn update_routed_lowercases_a_gate_id() {
    let data = fresh("metadata-routed-gate-case");
    let gate_id = with_store_write(&data, |conn| {
        let issue = create_issue(conn, &new_issue("held by a gate"), "rbd", "tester", AT)?;
        let gate = add_gate(conn, &issue.id, Some("review"), "human", "tester", AT)?;
        let outcome = update_routed(
            conn,
            &IssueUpdate {
                id: gate.id.to_ascii_uppercase(),
                set_metadata: set(&[("review.verdict", "done")]),
                ..IssueUpdate::default()
            },
            "rbd",
            LATER,
        )?;
        match outcome {
            UpdateOutcome::Gate(gate) => Ok(gate.id),
            other => panic!("expected a gate row, got {other:?}"),
        }
    })
    .expect("an uppercased gate id routes to update_gate_metadata");
    let gates = with_store_read(&data, |conn| list_gates(conn, None, true))
        .expect("list the gates after the update");
    assert_eq!(gates.len(), 1, "{gates:?}");
    assert_eq!(gates[0].id, gate_id);
    assert_eq!(
        gates[0].metadata.get("review.verdict").map(String::as_str),
        Some("done")
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn update_routed_propagates_an_ambiguous_wisp_reference() {
    let data = temp_data("metadata-routed-wisp-ambiguous");
    // Two wisps whose ids both end `-w-abcd`: the bare suffix `w-abcd` names
    // neither of them alone.
    build_graph(
        &data,
        &Graph {
            wisps: vec!["rbd-w-abcd".to_string(), "bd-w-abcd".to_string()],
            ..Graph::default()
        },
    )
    .expect("two wisps sharing a hash suffix");
    let err = with_store_write(&data, |conn| {
        update_routed(
            conn,
            &IssueUpdate {
                id: "w-abcd".to_string(),
                set_metadata: set(&[("k", "v")]),
                ..IssueUpdate::default()
            },
            "rbd",
            LATER,
        )
    })
    .expect_err("an ambiguous wisp reference is reported, not read as an issue id");
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert_eq!(err.exit_code(), 6);
    assert!(err.message().contains("ambiguous"), "{}", err.message());
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_yaml_quoted_value_round_trips_through_the_note_and_show() {
    let data = fresh("metadata-yaml-quoted");
    let value = "a: \"b\"\nc";
    let id = with_store_write(&data, |conn| {
        let id = create_issue(conn, &new_issue("awkward value"), "rbd", "tester", AT)?.id;
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: set(&[("note.yaml", value)]),
                ..IssueUpdate::default()
            },
            AT,
        )?;
        Ok(id)
    })
    .expect("set metadata");
    // `shown_metadata` reopens the store, so the value has been through the
    // note file and back.
    assert_eq!(
        shown_metadata(&data, &id)
            .get("note.yaml")
            .map(String::as_str),
        Some(value)
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// Close an issue through the guarded close, so the test exercises the real
/// closed state (status, closed_at and close_reason all set).
fn closed_issue(data: &Path, at: &str, reason: &str) -> String {
    with_store_write(data, |conn| {
        let id = create_issue(conn, &new_issue("closed one"), "rbd", "tester", AT)?.id;
        close_issue(conn, &id, Some(reason), false, at)?;
        Ok(id)
    })
    .expect("create and close an issue")
}

#[test]
fn metadata_only_updates_are_allowed_on_a_closed_issue() {
    let data = fresh("metadata-closed");
    let id = closed_issue(&data, LATER, "finished");
    let note = issue_note(&data, &id);
    let closed = with_store_read(&data, |conn| show_issue(conn, &id, false)).expect("show");
    assert_eq!(closed.status, "closed");
    let closed_at = closed.closed_at.clone().expect("closed_at");
    let close_reason = closed.close_reason.clone().expect("close_reason");

    // Setting metadata on a closed issue succeeds: the issue stays closed and
    // its close fields are untouched.
    let digest = with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                set_metadata: set(&[("cost.total", "0.12")]),
                ..IssueUpdate::default()
            },
            "2026-12-29T12:10:00.000Z",
        )
    })
    .expect("set metadata on a closed issue");
    assert_eq!(digest.status, "closed");
    assert_eq!(digest.updated_at, "2026-12-29T12:10:00.000Z");
    let shown = with_store_read(&data, |conn| show_issue(conn, &id, false)).expect("show");
    assert_eq!(shown.status, "closed", "the issue stays closed");
    assert_eq!(shown.closed_at.as_deref(), Some(closed_at.as_str()));
    assert_eq!(shown.close_reason.as_deref(), Some(close_reason.as_str()));
    assert_eq!(
        shown.metadata,
        BTreeMap::from([("cost.total".to_string(), "0.12".to_string())])
    );

    // Removing it on a closed issue succeeds too.
    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                remove_metadata: keys(&["cost.total"]),
                ..IssueUpdate::default()
            },
            "2026-12-29T12:15:00.000Z",
        )
    })
    .expect("remove metadata on a closed issue");
    assert!(shown_metadata(&data, &id).is_empty());
    let shown = with_store_read(&data, |conn| show_issue(conn, &id, false)).expect("show");
    assert_eq!(shown.status, "closed");
    assert_eq!(shown.closed_at.as_deref(), Some(closed_at.as_str()));
    assert_eq!(shown.close_reason.as_deref(), Some(close_reason.as_str()));

    // Every other field on a closed issue is still a conflict.
    let err = with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                title: Some("nope".to_string()),
                ..IssueUpdate::default()
            },
            "2026-12-29T12:20:00.000Z",
        )
    })
    .expect_err("a title on a closed issue is a conflict");
    assert!(matches!(err, Error::Conflict(_)), "{err:?}");
    assert_eq!(err.exit_code(), 4);
    assert_eq!(
        err.message(),
        format!("issue {id} is closed; run `rbd reopen {id}` first")
    );

    // Metadata plus another field on a closed issue is a conflict and writes
    // nothing at all, not even the metadata.
    let before_combined = std::fs::read(&note).expect("read the note");
    let err = with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                title: Some("nope".to_string()),
                set_metadata: set(&[("cost.total", "9.99")]),
                ..IssueUpdate::default()
            },
            "2026-12-29T12:25:00.000Z",
        )
    })
    .expect_err("metadata plus a title on a closed issue is a conflict");
    assert!(matches!(err, Error::Conflict(_)), "{err:?}");
    assert_eq!(err.exit_code(), 4);
    assert!(
        shown_metadata(&data, &id).is_empty(),
        "the metadata was not written"
    );
    assert_eq!(
        std::fs::read(&note).expect("read the note"),
        before_combined,
        "the note bytes are unchanged"
    );

    // A no-op metadata call on a closed issue writes nothing either: no
    // updated_at bump and identical note bytes.
    let before_updated = with_store_read(&data, |conn| show_issue(conn, &id, false))
        .expect("show")
        .updated_at;
    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: id.clone(),
                remove_metadata: keys(&["absent.key"]),
                ..IssueUpdate::default()
            },
            "2026-12-29T12:30:00.000Z",
        )
    })
    .expect("removing an absent key on a closed issue is a no-op");
    assert_eq!(
        with_store_read(&data, |conn| show_issue(conn, &id, false))
            .expect("show")
            .updated_at,
        before_updated,
        "updated_at must not move"
    );
    assert_eq!(
        std::fs::read(&note).expect("read the note"),
        before_combined,
        "the note bytes must be identical"
    );
    let _ = std::fs::remove_dir_all(&data);
}
