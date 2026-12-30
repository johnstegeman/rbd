//! Gate types beyond `human` (`docs/superpowers/specs/2026-12-30-gate-types-design.md`):
//! the four types, the `timeout` duration grammar, the `await_id` rules, the
//! per-type table in `validate_fields`, and the Gate note's two properties,
//! written only when set.
mod common;

use common::fresh;
use rbd_core::{
    add_gate, add_gate_fields, create_issue, list_gates, validate_fields, with_store_read,
    with_store_write, GateFields, NewIssue,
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
    for refused in ["", "   ", "a\u{0007}b", "a\nb", long_bad.as_str()] {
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
    let gate_id = with_store_write(&data, |conn| {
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
        Ok(gate.id)
    })
    .expect("add a human gate");
    let note = std::fs::read_to_string(data.join("Gate").join(format!("{gate_id}.md")))
        .expect("read the gate note");
    assert!(note.contains(&gate_id), "{note:?}");
    assert!(!note.contains("timeout"), "{note:?}");
    assert!(!note.contains("await_id"), "{note:?}");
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
