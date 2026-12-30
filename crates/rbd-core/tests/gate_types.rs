//! Gate types beyond `human` (`docs/superpowers/specs/2026-12-30-gate-types-design.md`):
//! the four types, the `timeout` duration grammar, the `await_id` rules, the
//! per-type table in `validate_fields`, and the Gate note's two properties,
//! written only when set.
mod common;

use std::collections::BTreeSet;
use std::path::Path;

use common::fresh;
use rbd_core::{
    add_gate, add_gate_fields, create_issue, list_gates, read_note, validate_fields,
    with_store_read, with_store_write, Error, GateFields, NewIssue, Prop,
};

const AT: &str = "2026-12-30T12:00:00.000Z";

fn new_issue(title: &str) -> NewIssue {
    NewIssue {
        title: title.to_string(),
        ..NewIssue::default()
    }
}

fn fields(type_: &str, timeout: Option<&str>, await_id: Option<&str>) -> GateFields {
    GateFields {
        type_: type_.to_string(),
        timeout: timeout.map(str::to_string),
        await_id: await_id.map(str::to_string),
    }
}

#[test]
fn validate_duration_grammar_table() {
    for accepted in ["90s", "30m", "2h", "1h30m", "1d", "30s1d", "0m30s"] {
        assert!(
            validate_fields(&fields("timer", Some(accepted), None)).is_ok(),
            "timeout {accepted:?} should be accepted"
        );
    }
    for refused in [
        "",
        "90",
        "1H",
        "1h1h",
        "-5s",
        "1.5h",
        "0s",
        "0m",
        "1 h",
        "1000000000d",
        "1234567890s",
    ] {
        let err = validate_fields(&fields("timer", Some(refused), None))
            .expect_err(&format!("timeout {refused:?} should be refused"));
        assert!(!err.to_string().is_empty(), "{err:?}");
    }
}

#[test]
fn validate_await_id_table() {
    let long_ok = "a".repeat(256);
    let long_bad = "a".repeat(257);
    for accepted in ["a", long_ok.as_str(), "  a b  "] {
        assert!(
            validate_fields(&fields("gh:run", None, Some(accepted))).is_ok(),
            "await_id {accepted:?} should be accepted"
        );
    }
    for refused in [
        "",
        "   ",
        "a\u{0007}b",
        "a\u{000A}b",
        "a\u{0085}b",
        long_bad.as_str(),
    ] {
        let err = validate_fields(&fields("gh:run", None, Some(refused)))
            .expect_err(&format!("await_id {refused:?} should be refused"));
        assert!(!err.to_string().is_empty(), "{err:?}");
    }
}

#[test]
fn validate_refuses_timeout_or_await_id_on_the_wrong_type() {
    let cases: &[(&str, Option<&str>, Option<&str>, bool)] = &[
        ("human", None, None, true),
        ("human", Some("30m"), None, false),
        ("human", None, Some("x"), false),
        ("human", Some("30m"), Some("x"), false),
        ("timer", Some("30m"), None, true),
        ("timer", None, None, false),
        ("timer", Some("30m"), Some("x"), false),
        ("timer", None, Some("x"), false),
        ("gh:run", None, Some("1700000"), true),
        ("gh:run", None, None, false),
        ("gh:run", Some("30m"), Some("1700000"), false),
        ("gh:run", Some("30m"), None, false),
        ("gh:pr", None, Some("1700000"), true),
        ("gh:pr", None, None, false),
        ("gh:pr", Some("30m"), Some("1700000"), false),
        ("gh:pr", Some("30m"), None, false),
        ("gh:merge", None, None, false),
        ("gh:merge", None, Some("x"), false),
    ];
    for (type_, timeout, await_id, ok) in cases {
        let result = validate_fields(&fields(type_, *timeout, *await_id));
        assert_eq!(
            result.is_ok(),
            *ok,
            "type {type_:?} timeout {timeout:?} await_id {await_id:?}: {result:?}"
        );
    }
}

#[test]
fn human_gate_note_has_no_timeout_or_await_id_property() {
    let data = fresh("gate-types-human-note");
    let (gate_id, issue_id) = with_store_write(&data, |conn| {
        let issue = create_issue(
            conn,
            &new_issue("held by a human gate"),
            "rbd",
            "tester",
            AT,
        )?;
        let gate = add_gate(conn, &issue.id, Some("review"), "human", "tester", AT)?;
        assert_eq!(gate.timeout, None);
        assert_eq!(gate.await_id, None);
        Ok((gate.id, issue.id))
    })
    .expect("add a human gate");
    let path = data.join("Gate").join(format!("{gate_id}.md"));
    let note = std::fs::read_to_string(&path).expect("read the gate note");
    assert!(note.contains(&gate_id), "{note:?}");
    assert!(!note.contains("timeout"), "{note:?}");
    assert!(!note.contains("await_id"), "{note:?}");

    // The note's exact property set, read back the way the merge driver reads
    // it: a human gate carries no other property than the ones gates had
    // before the types existed (`type` is `type_property` on disk, and `name`
    // is the note's identity), and its one edge is the bare `GATES` edge.
    let rel = format!("Gate/{gate_id}.md");
    let parsed = read_note(&path, Path::new(&rel)).expect("read the gate note through relate");
    assert_eq!(parsed.label, "Gate");
    assert_eq!(parsed.name, gate_id);
    let keys: BTreeSet<&str> = parsed.props.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "created_at",
            "created_by",
            "reason",
            "state",
            "type",
            "updated_at",
        ]),
        "{parsed:?}"
    );
    assert_eq!(
        parsed.props.get("type"),
        Some(&Prop::Text("human".to_string())),
        "{parsed:?}"
    );
    assert_eq!(
        parsed.props.get("state"),
        Some(&Prop::Text("pending".to_string())),
        "{parsed:?}"
    );
    assert_eq!(
        parsed.props.get("reason"),
        Some(&Prop::Text("review".to_string())),
        "{parsed:?}"
    );
    let edges: Vec<(&str, &String)> = parsed
        .edges
        .keys()
        .map(|(kind, target)| (kind.as_str(), target))
        .collect();
    let expected_target = format!("Issue/{issue_id}");
    assert_eq!(edges, vec![("GATES", &expected_target)], "{parsed:?}");
    assert!(
        parsed.edges.values().next().expect("one edge").is_empty(),
        "the GATES edge carries no properties: {parsed:?}"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn typed_gate_round_trips_through_list_gates() {
    let data = fresh("gate-types-roundtrip");
    let issue_id = with_store_write(&data, |conn| {
        let issue = create_issue(conn, &new_issue("held by typed gates"), "rbd", "tester", AT)?;
        let timer = add_gate_fields(
            conn,
            &issue.id,
            Some("wake me"),
            &fields("timer", Some("30m"), None),
            "tester",
            AT,
        )?;
        assert_eq!(timer.timeout.as_deref(), Some("30m"));
        assert_eq!(timer.await_id, None);
        let run = add_gate_fields(
            conn,
            &issue.id,
            None,
            &fields("gh:run", None, Some("1700000")),
            "tester",
            AT,
        )?;
        assert_eq!(run.timeout, None);
        assert_eq!(run.await_id.as_deref(), Some("1700000"));
        Ok(issue.id)
    })
    .expect("add the typed gates");

    let gates = with_store_read(&data, |conn| list_gates(conn, Some(&issue_id), false))
        .expect("list the gates");
    assert_eq!(gates.len(), 2, "{gates:?}");
    let timer = gates
        .iter()
        .find(|gate| gate.type_ == "timer")
        .expect("the timer gate");
    assert_eq!(timer.timeout.as_deref(), Some("30m"));
    assert_eq!(timer.await_id, None);
    let run = gates
        .iter()
        .find(|gate| gate.type_ == "gh:run")
        .expect("the gh:run gate");
    assert_eq!(run.timeout, None);
    assert_eq!(run.await_id.as_deref(), Some("1700000"));

    // The JSON order: `timeout` and `await_id` sit after `reason` and before
    // `checked_at`, and the unset one is null.
    let timer_json = serde_json::to_string(timer).expect("serialize the timer gate");
    assert!(
        timer_json
            .contains(r#""reason":"wake me","timeout":"30m","await_id":null,"checked_at":null"#),
        "{timer_json}"
    );
    let run_json = serde_json::to_string(run).expect("serialize the gh:run gate");
    assert!(
        run_json.contains(r#""reason":null,"timeout":null,"await_id":"1700000","checked_at":null"#),
        "{run_json}"
    );
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn add_gate_fields_maps_a_field_refusal_to_a_usage_error() {
    let data = fresh("gate-types-usage");
    // `0m` is refused by the duration grammar (total must be > 0); `gate add`
    // turns that refusal into `Error::Usage` (exit 2), and the message names
    // the flagged value.
    let err = with_store_write(&data, |conn| {
        let issue = create_issue(conn, &new_issue("held by a bad timer"), "rbd", "tester", AT)?;
        add_gate_fields(
            conn,
            &issue.id,
            None,
            &fields("timer", Some("0m"), None),
            "tester",
            AT,
        )
    })
    .expect_err("a timer with a zero timeout is refused");
    match &err {
        Error::Usage(message) => assert!(
            message.contains("\"0m\""),
            "message {message:?} should name the flagged value"
        ),
        other => panic!("expected a usage error (exit 2), got {other:?}"),
    }
    assert_eq!(err.exit_code(), 2, "{err:?}");
    let _ = std::fs::remove_dir_all(&data);
}
