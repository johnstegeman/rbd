//! CLI integration tests for gates (step 7a, task 6):
//! `docs/design/remaining-commands.md` section 3 — `gate add`, `gate list`
//! and `gate resolve`, driven through the built `rbd` binary against a
//! temporary store.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread::sleep;
use std::time::Duration;

use relate::Value;

mod common;

use common::{create_issue, run_as, Fixture, Run};

/// A fresh store in `ws/` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

/// Run `rbd` as `actor` with `input` on stdin.
fn run_with_stdin(f: &Fixture, cwd: &Path, args: &[&str], actor: &str, input: &str) -> Run {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let env = [("RBD_ACTOR".to_string(), actor.to_string())];
    let mut child = f
        .rbd_command(&args, cwd, &f.home, &env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rbd");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    Run::from_output(child.wait_with_output().expect("wait rbd"))
}

/// Add a gate through the CLI (`--json`) and return the gate object.
fn add_gate_json(f: &Fixture, cwd: &Path, args: &[&str], actor: &str) -> serde_json::Value {
    let mut full = vec!["--json", "gate", "add"];
    full.extend_from_slice(args);
    let run = run_as(f, cwd, &full, actor);
    run.ok();
    run.json()["data"].clone()
}

/// The gate objects of `rbd --json gate list <extra...>`, in order.
fn listed_gates(f: &Fixture, cwd: &Path, extra: &[&str]) -> Vec<serde_json::Value> {
    common::gate_list(f, cwd, extra)
}

/// The gate ids of `rbd --json gate list <extra...>`, in order.
fn listed_gate_ids(f: &Fixture, cwd: &Path, extra: &[&str]) -> Vec<String> {
    listed_gates(f, cwd, extra)
        .iter()
        .map(|gate| gate["id"].as_str().expect("id").to_string())
        .collect()
}

/// True when a digest array (from `ready` or `blocked`) holds this issue id.
fn has_id(data: &serde_json::Value, id: &str) -> bool {
    data.as_array()
        .expect("array")
        .iter()
        .any(|entry| entry["id"] == id)
}

/// The `(kind, id)` reasons `blocked --json` gives the named issue.
fn blocked_reasons(f: &Fixture, cwd: &Path, id: &str) -> Vec<(String, String)> {
    let blocked = run_as(f, cwd, &["--json", "blocked"], "ada");
    blocked.ok();
    let data = blocked.json()["data"].clone();
    let entry = data
        .as_array()
        .expect("array")
        .iter()
        .find(|entry| entry["id"] == id)
        .unwrap_or_else(|| panic!("{id} is blocked: {data:?}"));
    entry["reasons"]
        .as_array()
        .expect("reasons")
        .iter()
        .map(|reason| {
            (
                reason["kind"].as_str().expect("kind").to_string(),
                reason["id"].as_str().expect("id").to_string(),
            )
        })
        .collect()
}

/// Run one raw property assignment on the named node, straight into the graph:
/// the way a crafted mixed gate (a combination `gate add` would refuse, as a
/// merged gate can hold after an id collision) gets written.
fn set_property(f: &Fixture, cypher: &str, id: &str) {
    let data = f.path("ws/.rbd/data");
    rbd_core::with_store_write(&data, |conn| {
        let mut params = BTreeMap::new();
        params.insert("id".to_string(), Value::String(id.to_string().into()));
        conn.query_with_params(cypher, params)
            .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("craft the graph by raw Cypher");
}

#[test]
fn a_pending_gate_blocks_the_issue_and_resolving_releases_it() {
    let (f, cwd) = store("gate-block");
    let issue = create_issue(&f, &cwd, "Gated work", "ada");
    let before = common::show(&f, &cwd, &issue);
    let updated_at = before["updated_at"]
        .as_str()
        .expect("updated_at")
        .to_string();

    // Before any gate: the issue is ready and not blocked.
    let ready = run_as(&f, &cwd, &["--json", "ready"], "ada");
    ready.ok();
    assert!(has_id(&ready.json()["data"], &issue));

    // The text form of `gate add` prints the gate id: gate-<8 base 36>.
    let run = run_as(
        &f,
        &cwd,
        &["gate", "add", &issue, "--reason", "review the API"],
        "ada",
    );
    run.ok();
    let first = run.stdout.trim().to_string();
    assert!(first.starts_with("gate-"), "{first}");
    assert_eq!(first.len(), "gate-".len() + 8, "{first}");
    assert!(
        first["gate-".len()..]
            .chars()
            .all(|ch| ch.is_ascii_digit() || ch.is_ascii_lowercase()),
        "{first}"
    );

    // `--json` returns the full gate object (owner ruling).
    sleep(Duration::from_millis(5));
    let data = add_gate_json(&f, &cwd, &[&issue, "--reason", "second look"], "grace");
    assert_eq!(data["issue"], issue.as_str());
    assert_eq!(data["type"], "human");
    assert_eq!(data["state"], "pending");
    assert_eq!(data["reason"], "second look");
    assert!(data["checked_at"].is_null(), "{data}");
    assert_eq!(data["created_by"], "grace");
    let created_at = data["created_at"].as_str().expect("created_at");
    assert_eq!(created_at.len(), 24, "{created_at}");
    assert!(created_at.ends_with('Z'), "{created_at}");
    let second = data["id"].as_str().expect("id").to_string();
    assert_ne!(first, second);

    // `blocked --json` carries a `gate` reason for the open issue, and `ready`
    // skips it.
    let blocked = run_as(&f, &cwd, &["--json", "blocked"], "ada");
    blocked.ok();
    let blocked = blocked.json()["data"].as_array().expect("array").clone();
    let entry = blocked
        .iter()
        .find(|entry| entry["id"] == issue.as_str())
        .unwrap_or_else(|| panic!("the gated issue is blocked: {blocked:?}"));
    let reasons: Vec<(String, String)> = entry["reasons"]
        .as_array()
        .expect("reasons")
        .iter()
        .map(|reason| {
            (
                reason["kind"].as_str().expect("kind").to_string(),
                reason["id"].as_str().expect("id").to_string(),
            )
        })
        .collect();
    for gate in [&first, &second] {
        assert!(
            reasons.contains(&("gate".to_string(), gate.clone())),
            "{reasons:?} must hold the gate reason for {gate}"
        );
    }
    let ready = run_as(&f, &cwd, &["--json", "ready"], "ada");
    ready.ok();
    assert!(!has_id(&ready.json()["data"], &issue));

    // Resolving one of two gates leaves the issue blocked: `issue_ready` false.
    let run = run_as(&f, &cwd, &["--json", "gate", "resolve", &first], "ada");
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["id"], first.as_str());
    assert_eq!(data["issue"], issue.as_str());
    assert_eq!(data["type"], "human");
    assert_eq!(data["state"], "passed");
    assert_eq!(data["reason"], "review the API");
    assert_eq!(data["changed"], true);
    assert_eq!(data["issue_ready"], false, "{data}");
    assert_eq!(data["created_by"], "ada");
    let checked_at = data["checked_at"].as_str().expect("checked_at");
    assert_eq!(checked_at.len(), 24, "{checked_at}");
    assert!(checked_at.ends_with('Z'), "{checked_at}");

    // The last gate releases the issue: `issue_ready` true, `ready` lists it.
    let run = run_as(&f, &cwd, &["--json", "gate", "resolve", &second], "grace");
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["state"], "passed");
    assert_eq!(data["changed"], true);
    assert_eq!(data["issue_ready"], true, "{data}");
    let ready = run_as(&f, &cwd, &["--json", "ready"], "ada");
    ready.ok();
    assert!(has_id(&ready.json()["data"], &issue));
    let blocked = run_as(&f, &cwd, &["--json", "blocked"], "ada");
    blocked.ok();
    assert!(!has_id(&blocked.json()["data"], &issue));

    // The issue note was never touched and `show` lists both GATES edges
    // inbound, with no edge properties (spec section 5).
    let after = common::show(&f, &cwd, &issue);
    assert_eq!(after["updated_at"], updated_at.as_str());
    let edges = after["edges"]["GATES"]["in"]
        .as_array()
        .expect("GATES in")
        .clone();
    let mut gates: Vec<String> = edges
        .iter()
        .map(|edge| edge["id"].as_str().expect("id").to_string())
        .collect();
    gates.sort();
    let mut expected = vec![first.clone(), second.clone()];
    expected.sort();
    assert_eq!(gates, expected);
    for edge in &edges {
        assert!(edge["created_at"].is_null(), "{edge}");
        assert!(edge["created_by"].is_null(), "{edge}");
        assert!(edge["metadata"].is_null(), "{edge}");
    }
}

/// The spec's "Readiness with each type": a pending gate of any type holds
/// its issue in `blocked` with the `gate` reason and keeps it out of `ready`,
/// and `gate resolve` releases it. Nothing reads the clock: a `timer` whose
/// `created_at` is far in the past holds just the same (ADR 0020).
#[test]
fn pending_gates_of_every_type_hold_until_resolved() {
    let (f, cwd) = store("gate-types-readiness");
    // One issue per typed gate; `gh:run` and `gh:pr` differ only in their
    // `await_id`'s meaning, so both are exercised.
    let timer_issue = create_issue(&f, &cwd, "Held by a timer", "ada");
    let run_issue = create_issue(&f, &cwd, "Held by a gh:run", "ada");
    let pr_issue = create_issue(&f, &cwd, "Held by a gh:pr", "ada");

    let timer = add_gate_json(
        &f,
        &cwd,
        &[&timer_issue, "--type", "timer", "--timeout", "30m"],
        "ada",
    )["id"]
        .as_str()
        .expect("id")
        .to_string();
    let run_gate = add_gate_json(
        &f,
        &cwd,
        &[&run_issue, "--type", "gh:run", "--await-id", "1700000"],
        "ada",
    )["id"]
        .as_str()
        .expect("id")
        .to_string();
    let pr_gate = add_gate_json(
        &f,
        &cwd,
        &[&pr_issue, "--type", "gh:pr", "--await-id", "42"],
        "ada",
    )["id"]
        .as_str()
        .expect("id")
        .to_string();

    // An expired `timeout` changes nothing: a timer gate created long ago
    // still holds its issue, because nothing reads the clock.
    set_property(
        &f,
        "MATCH (g:Gate {name: $id}) SET g.created_at = '2000-01-01T00:00:00.000Z'",
        &timer,
    );

    let cases = [
        (&timer_issue, &timer),
        (&run_issue, &run_gate),
        (&pr_issue, &pr_gate),
    ];
    for (issue, gate) in cases {
        assert!(
            blocked_reasons(&f, &cwd, issue).contains(&("gate".to_string(), gate.clone())),
            "{issue} is held by {gate} in `blocked`"
        );
        let ready = run_as(&f, &cwd, &["--json", "ready"], "ada");
        ready.ok();
        assert!(
            !has_id(&ready.json()["data"], issue),
            "{issue} must not be ready while its gate is pending"
        );
    }

    // `gate resolve` releases each one: `issue_ready` true, the issue back in
    // `ready` and no longer in `blocked`.
    for (issue, gate) in cases {
        let resolved = run_as(&f, &cwd, &["--json", "gate", "resolve", gate], "ada");
        resolved.ok();
        let data = resolved.json()["data"].clone();
        assert_eq!(data["state"], "passed", "{data}");
        assert_eq!(data["changed"], true, "{data}");
        assert_eq!(data["issue_ready"], true, "{data}");
        let ready = run_as(&f, &cwd, &["--json", "ready"], "ada");
        ready.ok();
        assert!(
            has_id(&ready.json()["data"], issue),
            "{issue} is ready once its gate passed"
        );
        let blocked = run_as(&f, &cwd, &["--json", "blocked"], "ada");
        blocked.ok();
        assert!(
            !has_id(&blocked.json()["data"], issue),
            "{issue} is no longer blocked once its gate passed"
        );
    }
}

#[test]
fn gate_add_refuses_a_closed_issue_and_a_wisp_id() {
    let (f, cwd) = store("gate-refuse");
    let issue = create_issue(&f, &cwd, "Closed before gating", "ada");
    run_as(&f, &cwd, &["close", &issue, "--reason", "done"], "ada").ok();

    // A closed issue is exit 6 (`gate add` needs a non-closed issue).
    let run = run_as(
        &f,
        &cwd,
        &["--json", "gate", "add", &issue, "--reason", "too late"],
        "ada",
    );
    run.failed(6);
    let envelope = run.json();
    assert_eq!(envelope["error"]["code"], "validation", "{envelope}");
    let message = envelope["error"]["message"].as_str().expect("message");
    assert!(message.contains("closed"), "{message}");

    // A Wisp id is exit 6 for both `gate add` and `gate list`.
    for args in [
        vec!["--json", "gate", "add", "rbd-w-abcd"],
        vec!["--json", "gate", "list", "rbd-w-abcd"],
    ] {
        let run = run_as(&f, &cwd, &args, "ada");
        run.failed(6);
        let envelope = run.json();
        assert_eq!(envelope["error"]["code"], "validation", "{envelope}");
        assert_eq!(envelope["error"]["message"], "gates are for issues");
    }
    let run = run_as(&f, &cwd, &["gate", "add", "rbd-w-abcd"], "ada");
    run.failed(6);
    assert_eq!(run.error_message(), "gates are for issues");

    // A missing issue is exit 3; nothing was gated by any of the failures.
    let run = run_as(&f, &cwd, &["--json", "gate", "add", "rbd-ffff"], "ada");
    run.failed(3);
    assert_eq!(run.json()["error"]["code"], "not_found");
    assert!(listed_gates(&f, &cwd, &["--all"]).is_empty());
}

#[test]
fn gate_add_a_gh_pr_without_await_id_is_exit_2() {
    let (f, cwd) = store("gate-type");
    let issue = create_issue(&f, &cwd, "Typed gate", "ada");

    let run = run_as(
        &f,
        &cwd,
        &["--json", "gate", "add", &issue, "--type", "gh:pr"],
        "ada",
    );
    run.failed(2);
    let envelope = run.json();
    assert_eq!(envelope["error"]["code"], "usage", "{envelope}");
    let message = envelope["error"]["message"].as_str().expect("message");
    assert!(message.contains("await_id"), "{message}");
    let run = run_as(&f, &cwd, &["gate", "add", &issue, "--type", "gh:pr"], "ada");
    run.failed(2);
    assert!(
        run.error_message().contains("await_id"),
        "{}",
        run.error_message()
    );
    assert!(
        listed_gates(&f, &cwd, &["--all"]).is_empty(),
        "the refused gate was not written"
    );
}

#[test]
fn gate_add_accepts_each_type() {
    let (f, cwd) = store("gate-each-type");
    let issue = create_issue(&f, &cwd, "Every gate type", "ada");

    // The flags after the issue, then the type and the two fields expected.
    struct Case {
        extra: &'static [&'static str],
        type_: &'static str,
        timeout: Option<&'static str>,
        await_id: Option<&'static str>,
    }
    let cases = [
        Case {
            extra: &[],
            type_: "human",
            timeout: None,
            await_id: None,
        },
        Case {
            extra: &["--timeout", "30m"],
            type_: "timer",
            timeout: Some("30m"),
            await_id: None,
        },
        Case {
            extra: &["--await-id", "1700000"],
            type_: "gh:run",
            timeout: None,
            await_id: Some("1700000"),
        },
        Case {
            extra: &["--await-id", "42"],
            type_: "gh:pr",
            timeout: None,
            await_id: Some("42"),
        },
    ];
    for Case {
        extra,
        type_,
        timeout,
        await_id,
    } in cases
    {
        let mut args: Vec<&str> = vec![&issue, "--type", type_];
        args.extend_from_slice(extra);
        let mut full = vec!["--json", "gate", "add"];
        full.extend_from_slice(&args);
        let run = run_as(&f, &cwd, &full, "ada");
        run.ok();
        let data = run.json()["data"].clone();
        assert_eq!(data["type"], type_, "{data}");
        assert_eq!(data["state"], "pending", "{data}");
        assert_eq!(data["issue"], issue.as_str(), "{data}");
        assert_eq!(data["timeout"].as_str(), timeout, "{data}");
        assert_eq!(data["await_id"].as_str(), await_id, "{data}");
        assert!(data.get("blocks").is_none(), "no blocks field: {data}");
    }

    // The default `--type` is `human`, with both new fields null.
    let data = add_gate_json(&f, &cwd, &[&issue], "ada");
    assert_eq!(data["type"], "human", "{data}");
    assert!(data["timeout"].is_null(), "{data}");
    assert!(data["await_id"].is_null(), "{data}");

    // `--type`'s help names all four types and both flags are listed.
    let run = run_as(&f, &cwd, &["gate", "add", "--help"], "ada");
    run.ok();
    for expected in [
        "human",
        "timer",
        "gh:run",
        "gh:pr",
        "--timeout",
        "--await-id",
    ] {
        assert!(
            run.stdout.contains(expected),
            "{expected:?} missing from `gate add --help`:\n{}",
            run.stdout
        );
    }
}

#[test]
fn gate_add_refuses_each_bad_combination() {
    let (f, cwd) = store("gate-refusals");
    let issue = create_issue(&f, &cwd, "Refused gates", "ada");

    // (args after the issue, a substring the refusal message must name)
    let mut cases: Vec<(Vec<String>, String)> = vec![
        (vec!["--type".into(), "gh:merge".into()], "gh:merge".into()),
        (
            vec![
                "--type".into(),
                "human".into(),
                "--timeout".into(),
                "30m".into(),
            ],
            "timeout".into(),
        ),
        (
            vec![
                "--type".into(),
                "human".into(),
                "--await-id".into(),
                "x".into(),
            ],
            "await_id".into(),
        ),
        (vec!["--type".into(), "timer".into()], "timeout".into()),
        (
            vec![
                "--type".into(),
                "timer".into(),
                "--timeout".into(),
                "30m".into(),
                "--await-id".into(),
                "x".into(),
            ],
            "await_id".into(),
        ),
        (
            vec![
                "--type".into(),
                "gh:run".into(),
                "--timeout".into(),
                "30m".into(),
                "--await-id".into(),
                "x".into(),
            ],
            "timeout".into(),
        ),
        (
            vec![
                "--type".into(),
                "gh:pr".into(),
                "--timeout".into(),
                "30m".into(),
                "--await-id".into(),
                "x".into(),
            ],
            "timeout".into(),
        ),
        (vec!["--type".into(), "gh:run".into()], "await_id".into()),
        (vec!["--type".into(), "gh:pr".into()], "await_id".into()),
    ];
    // The whole refused duration grammar table (the same list the core
    // `gate_types` test drives): each refusal names the value as typed. The
    // `--flag=value` form keeps a leading hyphen or a space a value, not a
    // flag or two arguments.
    for value in [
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
        cases.push((
            vec![
                "--type".into(),
                "timer".into(),
                format!("--timeout={value}"),
            ],
            if value.is_empty() {
                // The empty timeout's refusal reads `timeout "" is empty; ...`:
                // a bare `""` needle would match any quoted empty string.
                "is empty".to_string()
            } else {
                format!("{value:?}")
            },
        ));
    }
    // The whole refused `await_id` table: empty, whitespace only, a C0
    // control, a C1 control and 257 bytes. The empty and blank refusals name
    // `await_id`; the control refusals name the code point.
    let long_bad = "a".repeat(257);
    for (value, needle) in [
        (String::new(), "await_id"),
        ("   ".to_string(), "await_id"),
        ("a\u{0007}b".to_string(), "U+0007"),
        ("a\nb".to_string(), "U+000A"),
        ("a\u{0085}b".to_string(), "U+0085"),
        (long_bad, "257"),
    ] {
        cases.push((
            vec![
                "--type".into(),
                "gh:run".into(),
                format!("--await-id={value}"),
            ],
            needle.to_string(),
        ));
    }
    for (extra, needle) in &cases {
        let mut full = vec!["--json", "gate", "add", &issue];
        full.extend(extra.iter().map(String::as_str));
        let run = run_as(&f, &cwd, &full, "ada");
        run.failed(2);
        let envelope = run.json();
        assert_eq!(envelope["error"]["code"], "usage", "{extra:?}: {envelope}");
        let message = envelope["error"]["message"].as_str().expect("message");
        assert!(
            message.contains(needle.as_str()),
            "{extra:?}: {message:?} must name {needle:?}"
        );
        // The text form reports the same refusal, also exit 2.
        let mut full = vec!["gate", "add", &issue];
        full.extend(extra.iter().map(String::as_str));
        let run = run_as(&f, &cwd, &full, "ada");
        run.failed(2);
        assert!(
            run.error_message().contains(needle.as_str()),
            "{extra:?}: {}",
            run.error_message()
        );
    }
    assert!(
        listed_gates(&f, &cwd, &["--all"]).is_empty(),
        "no refused gate was written"
    );
}

/// The same refusal kinds through a formula: `mol pour` parses the formula
/// before writing anything and exits 6 naming the formula and the step id,
/// because `formula.rs` calls the one shared gate validator (spec ruling 2).
#[test]
fn formula_gate_refusals_are_exit_6_naming_the_step() {
    let (f, cwd) = store("gate-formula-refusals");
    // (the `[steps.gate]` body, a substring the message must name)
    let cases: [(&str, &str); 6] = [
        ("type = \"timer\"", "timeout"),
        ("type = \"human\"\ntimeout = \"30m\"", "timeout"),
        ("type = \"timer\"\ntimeout = \"1h1h\"", "1h1h"),
        ("type = \"gh:run\"", "await_id"),
        ("type = \"gh:run\"\nawait_id = \"\"", "await_id"),
        (
            "type = \"timer\"\ntimeout = \"30m\"\nawait_id = \"x\"",
            "await_id",
        ),
    ];
    for (gate, needle) in cases {
        let text = format!(
            "formula = \"demo\"\n\n[[steps]]\nid = \"a\"\ntitle = \"A\"\n\n[steps.gate]\n{gate}\n"
        );
        f.write("formulas/demo.formula.toml", &text)
            .expect("write the formula");
        let file = f
            .path("formulas/demo.formula.toml")
            .to_str()
            .expect("the formula path is UTF-8")
            .to_string();
        let run = run_as(
            &f,
            &cwd,
            &["--json", "mol", "pour", "demo", "--file", &file],
            "ada",
        );
        run.failed(6);
        let envelope = run.json();
        assert_eq!(
            envelope["error"]["code"], "validation",
            "{gate}: {envelope}"
        );
        let message = envelope["error"]["message"].as_str().expect("message");
        assert!(
            message.contains("\"a\""),
            "{gate}: {message:?} must name the step id"
        );
        assert!(
            message.contains(needle),
            "{gate}: {message:?} must name {needle:?}"
        );
    }
    assert!(
        listed_gates(&f, &cwd, &["--all"]).is_empty(),
        "no refused formula wrote a gate"
    );
    assert!(
        common::list_all(&f, &cwd)
            .as_array()
            .expect("array")
            .is_empty(),
        "no refused formula wrote an issue"
    );
}

#[test]
fn gate_list_text_prints_timeout_and_quoted_await_id() {
    let (f, cwd) = store("gate-list-text");
    let issue = create_issue(&f, &cwd, "Typed text gates", "ada");

    let human = add_gate_json(&f, &cwd, &[&issue], "ada")["id"]
        .as_str()
        .expect("id")
        .to_string();
    sleep(Duration::from_millis(5));
    let timer = add_gate_json(
        &f,
        &cwd,
        &[&issue, "--type", "timer", "--timeout", "30m"],
        "ada",
    )["id"]
        .as_str()
        .expect("id")
        .to_string();
    sleep(Duration::from_millis(5));
    let run_gate = add_gate_json(
        &f,
        &cwd,
        &[&issue, "--type", "gh:run", "--await-id", "a \"b\" c"],
        "ada",
    )["id"]
        .as_str()
        .expect("id")
        .to_string();

    let run = run_as(&f, &cwd, &["gate", "list", &issue], "ada");
    run.ok();
    let expected = format!(
        "{human} pending human {issue}\n\
         {timer} pending timer {issue} timeout=30m\n\
         {run_gate} pending gh:run {issue} await_id=\"a \\\"b\\\" c\"\n"
    );
    assert_eq!(run.stdout, expected);

    // With reasons the `await_id` sits last, right before `: <reason>`.
    let (f, cwd) = store("gate-list-reason");
    let issue = create_issue(&f, &cwd, "Typed reasoned gates", "ada");
    let timer = add_gate_json(
        &f,
        &cwd,
        &[
            &issue,
            "--type",
            "timer",
            "--timeout",
            "30m",
            "--reason",
            "wait",
        ],
        "ada",
    )["id"]
        .as_str()
        .expect("id")
        .to_string();
    sleep(Duration::from_millis(5));
    let run_gate = add_gate_json(
        &f,
        &cwd,
        &[
            &issue,
            "--type",
            "gh:run",
            "--await-id",
            "a \"b\" c",
            "--reason",
            "check the run",
        ],
        "ada",
    )["id"]
        .as_str()
        .expect("id")
        .to_string();
    let run = run_as(&f, &cwd, &["gate", "list", &issue], "ada");
    run.ok();
    let expected = format!(
        "{timer} pending timer {issue} timeout=30m: wait\n\
         {run_gate} pending gh:run {issue} await_id=\"a \\\"b\\\" c\": check the run\n"
    );
    assert_eq!(run.stdout, expected);
}

#[test]
fn gate_resolve_text_form_is_unchanged() {
    let (f, cwd) = store("gate-resolve-text");
    let issue = create_issue(&f, &cwd, "Resolved typed gate", "ada");
    let gate = add_gate_json(
        &f,
        &cwd,
        &[&issue, "--type", "timer", "--timeout", "30m"],
        "ada",
    )["id"]
        .as_str()
        .expect("id")
        .to_string();

    let run = run_as(&f, &cwd, &["gate", "resolve", &gate], "ada");
    run.ok();
    assert_eq!(
        run.stdout,
        format!("resolved {gate}; issue {issue} is ready\n")
    );
}

#[test]
fn a_dash_reason_reads_the_reason_from_stdin() {
    let (f, cwd) = store("gate-stdin");
    let issue = create_issue(&f, &cwd, "Stdin gate", "ada");

    let run = run_with_stdin(
        &f,
        &cwd,
        &["--json", "gate", "add", &issue, "--reason", "-"],
        "ada",
        "line one\nline two\n",
    );
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["reason"], "line one\nline two\n");
    let id = data["id"].as_str().expect("id").to_string();

    let listed = listed_gates(&f, &cwd, &[&issue]);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["id"], id.as_str());
    assert_eq!(listed[0]["reason"], "line one\nline two\n");
}

#[test]
fn gate_resolve_twice_is_a_no_op_and_an_unknown_gate_is_exit_3() {
    let (f, cwd) = store("gate-resolve");
    let issue = create_issue(&f, &cwd, "Resolved twice", "ada");
    let gate = add_gate_json(&f, &cwd, &[&issue, "--reason", "check"], "ada")["id"]
        .as_str()
        .expect("id")
        .to_string();
    let note = cwd
        .join(".rbd")
        .join("data")
        .join("Gate")
        .join(format!("{gate}.md"));

    let first = run_as(&f, &cwd, &["--json", "gate", "resolve", &gate], "ada");
    first.ok();
    let first = first.json()["data"].clone();
    assert_eq!(first["changed"], true);
    assert_eq!(first["state"], "passed");
    assert_eq!(first["issue_ready"], true);
    let checked_at = first["checked_at"]
        .as_str()
        .expect("checked_at")
        .to_string();
    let bytes = std::fs::read(&note).expect("read the gate note");
    assert!(
        String::from_utf8_lossy(&bytes).contains("checked_at: "),
        "{}",
        String::from_utf8_lossy(&bytes)
    );

    // A second resolve changes nothing and writes nothing (another actor
    // resolving does not even move `created_by`).
    sleep(Duration::from_millis(5));
    let again = run_as(&f, &cwd, &["--json", "gate", "resolve", &gate], "grace");
    again.ok();
    let again = again.json()["data"].clone();
    assert_eq!(again["changed"], false, "{again}");
    assert_eq!(again["state"], "passed");
    assert_eq!(again["issue_ready"], true);
    assert_eq!(again["checked_at"], checked_at.as_str());
    assert_eq!(again["created_by"], "ada");
    assert_eq!(std::fs::read(&note).expect("read the gate note"), bytes);

    // A gate id resolves exactly: a truncated hash of a real gate and an
    // unknown id are both exit 3.
    let hash = gate.strip_prefix("gate-").expect("a gate id");
    let abbreviation = format!("gate-{}", &hash[..4]);
    for bad in ["gate-00000000".to_string(), abbreviation] {
        let run = run_as(&f, &cwd, &["--json", "gate", "resolve", &bad], "ada");
        run.failed(3);
        assert_eq!(run.json()["error"]["code"], "not_found", "{bad}");
    }
    let run = run_as(&f, &cwd, &["gate", "resolve", "gate-zzzzzzzz"], "ada");
    run.failed(3);
    assert!(
        run.error_message().contains("gate-zzzzzzzz"),
        "{}",
        run.error_message()
    );
}

#[test]
fn gate_list_orders_by_created_at_then_id() {
    let (f, cwd) = store("gate-order");
    let issue = create_issue(&f, &cwd, "Ordered gates", "ada");
    let data = cwd.join(".rbd").join("data");
    let (oldest, tie_a, tie_b) = rbd_core::with_store_write(&data, |conn| {
        let oldest = rbd_core::add_gate(
            conn,
            &issue,
            Some("first"),
            "human",
            "ada",
            "2026-01-01T00:00:01.000Z",
        )?;
        let tie_a = rbd_core::add_gate(
            conn,
            &issue,
            None,
            "human",
            "ada",
            "2026-01-01T00:00:02.000Z",
        )?;
        let tie_b = rbd_core::add_gate(
            conn,
            &issue,
            None,
            "human",
            "ada",
            "2026-01-01T00:00:02.000Z",
        )?;
        Ok((oldest, tie_a, tie_b))
    })
    .expect("seed gates with fixed timestamps");

    let mut ties = [tie_a.id.clone(), tie_b.id.clone()];
    ties.sort();
    assert_ne!(ties[0], ties[1], "the two ties got distinct ids");
    let expected = vec![oldest.id.clone(), ties[0].clone(), ties[1].clone()];

    assert_eq!(listed_gate_ids(&f, &cwd, &[&issue]), expected);
    assert_eq!(listed_gate_ids(&f, &cwd, &[]), expected);
}

#[test]
fn closing_a_gated_issue_hides_its_pending_gate_and_reopen_brings_it_back() {
    let (f, cwd) = store("gate-closed");
    let issue = create_issue(&f, &cwd, "Closed with a gate", "ada");
    let pending = add_gate_json(&f, &cwd, &[&issue, "--reason", "still to check"], "ada")["id"]
        .as_str()
        .expect("id")
        .to_string();
    sleep(Duration::from_millis(5));
    let passed = add_gate_json(&f, &cwd, &[&issue], "ada")["id"]
        .as_str()
        .expect("id")
        .to_string();
    run_as(&f, &cwd, &["gate", "resolve", &passed], "ada").ok();

    let both = vec![pending.clone(), passed.clone()];
    // Without `--all`: only the pending gate; `--all`: every gate.
    assert_eq!(listed_gate_ids(&f, &cwd, &[]), vec![pending.clone()]);
    assert_eq!(listed_gate_ids(&f, &cwd, &[&issue]), vec![pending.clone()]);
    assert_eq!(listed_gate_ids(&f, &cwd, &["--all"]), both);
    assert_eq!(listed_gate_ids(&f, &cwd, &["--all", &issue]), both);

    // Closing the issue hides its pending gate from the default list; `--all`
    // still lists every gate. The pending gate makes plain `close` refuse, so
    // the close goes through `--force` (ADR 0016).
    run_as(
        &f,
        &cwd,
        &["close", &issue, "--reason", "done", "--force"],
        "ada",
    )
    .ok();
    assert!(
        listed_gate_ids(&f, &cwd, &[]).is_empty(),
        "a pending gate on a closed issue is not listed"
    );
    assert!(listed_gate_ids(&f, &cwd, &[&issue]).is_empty());
    assert_eq!(listed_gate_ids(&f, &cwd, &["--all"]), both);
    assert_eq!(listed_gate_ids(&f, &cwd, &["--all", &issue]), both);

    // Reopen: the pending gate holds the issue again.
    run_as(&f, &cwd, &["reopen", &issue], "ada").ok();
    assert_eq!(listed_gate_ids(&f, &cwd, &[]), vec![pending.clone()]);
    assert_eq!(listed_gate_ids(&f, &cwd, &[&issue]), vec![pending.clone()]);
    let blocked = run_as(&f, &cwd, &["--json", "blocked"], "ada");
    blocked.ok();
    assert!(has_id(&blocked.json()["data"], &issue));
}

#[test]
fn gate_list_and_gate_resolve_text_forms() {
    let (f, cwd) = store("gate-text");
    let issue = create_issue(&f, &cwd, "Text gates", "ada");

    // An empty list prints nothing.
    let run = run_as(&f, &cwd, &["gate", "list", &issue], "ada");
    run.ok();
    assert_eq!(run.stdout, "");

    let run = run_as(
        &f,
        &cwd,
        &["gate", "add", &issue, "--reason", "first line\nsecond line"],
        "ada",
    );
    run.ok();
    let first = run.stdout.trim().to_string();
    sleep(Duration::from_millis(5));
    let run = run_as(&f, &cwd, &["gate", "add", &issue], "ada");
    run.ok();
    let second = run.stdout.trim().to_string();

    // One line per gate: `<id> <state> <type> <issue>`, then `: <first line
    // of the reason>` when the gate has one.
    let run = run_as(&f, &cwd, &["gate", "list", &issue], "ada");
    run.ok();
    assert_eq!(
        run.stdout,
        format!("{first} pending human {issue}: first line\n{second} pending human {issue}\n")
    );

    // Resolve says the gate id and whether the issue is ready: the second gate
    // still holds it until it passes too.
    let run = run_as(&f, &cwd, &["gate", "resolve", &first], "ada");
    run.ok();
    assert_eq!(
        run.stdout,
        format!("resolved {first}; issue {issue} is not ready\n")
    );
    let run = run_as(&f, &cwd, &["gate", "resolve", &second], "ada");
    run.ok();
    assert_eq!(
        run.stdout,
        format!("resolved {second}; issue {issue} is ready\n")
    );
    let run = run_as(&f, &cwd, &["gate", "resolve", &second], "ada");
    run.ok();
    assert_eq!(
        run.stdout,
        format!("already passed {second}; issue {issue} is ready\n")
    );

    // The default list is empty now; `--all` shows the passed gates.
    let run = run_as(&f, &cwd, &["gate", "list"], "ada");
    run.ok();
    assert_eq!(run.stdout, "");
    let run = run_as(&f, &cwd, &["gate", "list", "--all"], "ada");
    run.ok();
    assert_eq!(
        run.stdout,
        format!("{first} passed human {issue}: first line\n{second} passed human {issue}\n")
    );
}

#[test]
fn the_gate_note_is_stored_under_gate_with_a_gates_edge() {
    let (f, cwd) = store("gate-note");
    let issue = create_issue(&f, &cwd, "Noted gate", "ada");
    let gate = add_gate_json(&f, &cwd, &[&issue, "--reason", "The gate body"], "ada")["id"]
        .as_str()
        .expect("id")
        .to_string();

    let path = cwd
        .join(".rbd")
        .join("data")
        .join("Gate")
        .join(format!("{gate}.md"));
    let note = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
    for expected in [
        "type: Gate".to_string(),
        "type_property: human".to_string(),
        format!("name: {gate}"),
        "state: pending".to_string(),
        "reason: The gate body".to_string(),
        "created_at: ".to_string(),
        "updated_at: ".to_string(),
        "created_by: ada".to_string(),
        "GATES:".to_string(),
        format!("[[Issue/{issue}]]"),
    ] {
        assert!(note.contains(&expected), "missing {expected:?} in:\n{note}");
    }
    assert!(
        !note.contains("checked_at"),
        "a pending gate has no checked_at:\n{note}"
    );

    // Resolving the gate writes `state: passed` and `checked_at`.
    run_as(&f, &cwd, &["gate", "resolve", &gate], "ada").ok();
    let note = std::fs::read_to_string(&path).expect("read the gate note");
    assert!(note.contains("state: passed"), "{note}");
    assert!(note.contains("checked_at: "), "{note}");
    assert!(note.contains("updated_at: "), "{note}");
}

#[test]
fn gate_add_drops_a_blank_reason() {
    let (f, cwd) = store("gate-blank-reason");
    let issue = create_issue(&f, &cwd, "Blank reasons", "ada");

    for blank in ["", " ", "  \t\n"] {
        let data = add_gate_json(&f, &cwd, &[&issue, "--reason", blank], "ada");
        assert!(
            data["reason"].is_null(),
            "a blank reason is dropped: {blank:?}: {data}"
        );
    }
    let listed = listed_gates(&f, &cwd, &["--all"]);
    assert_eq!(listed.len(), 3, "{listed:?}");
    assert!(listed.iter().all(|gate| gate["reason"].is_null()));
}

#[test]
fn orphan_gate_resolve_is_exit_6() {
    let (f, cwd) = store("gate-orphan");
    let issue = create_issue(&f, &cwd, "Orphan gate target", "ada");
    let gate_id = add_gate_json(&f, &cwd, &[&issue], "ada")["id"]
        .as_str()
        .expect("gate id")
        .to_string();
    let data = cwd.join(".rbd").join("data");
    let mut params = std::collections::BTreeMap::new();
    params.insert(
        "id".to_string(),
        relate::Value::String(gate_id.as_str().into()),
    );
    rbd_core::with_store_write(&data, |conn| {
        conn.query_with_params(
            "MATCH (g:Gate {name: $id})-[r:GATES]->(i) DELETE r",
            params.clone(),
        )
        .map_err(|err| rbd_core::Error::Unexpected(err.to_string()))?;
        Ok(())
    })
    .expect("remove the GATES edge");

    let run = run_as(&f, &cwd, &["--json", "gate", "resolve", &gate_id], "ada");
    run.failed(6);
    let envelope = run.json();
    assert_eq!(envelope["ok"], false, "{envelope}");
    assert_eq!(envelope["error"]["code"], "validation", "{envelope}");
    assert_eq!(
        envelope["error"]["message"],
        format!("gate {gate_id} has no issue")
    );
    let run = run_as(&f, &cwd, &["gate", "resolve", &gate_id], "ada");
    run.failed(6);
    assert_eq!(run.error_message(), format!("gate {gate_id} has no issue"));
}

#[test]
fn gate_resolve_reports_not_ready_for_a_closed_issue() {
    let (f, cwd) = store("gate-closed-ready");
    let issue = create_issue(&f, &cwd, "Closed under a gate", "ada");
    let gate_id = add_gate_json(&f, &cwd, &[&issue], "ada")["id"]
        .as_str()
        .expect("gate id")
        .to_string();
    // The pending gate makes plain `close` refuse; `--force` leaves the gate
    // pending (ADR 0016).
    run_as(
        &f,
        &cwd,
        &["close", &issue, "--reason", "done", "--force"],
        "ada",
    )
    .ok();

    let run = run_as(&f, &cwd, &["--json", "gate", "resolve", &gate_id], "ada");
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["state"], "passed", "{data}");
    assert_eq!(data["changed"], true, "{data}");
    assert_eq!(
        data["issue_ready"], false,
        "a closed issue is not ready: {data}"
    );
    let run = run_as(&f, &cwd, &["gate", "resolve", &gate_id], "ada");
    run.ok();
    assert_eq!(
        run.stdout.trim(),
        format!("already passed {gate_id}; issue {issue} is not ready")
    );
}

/// A formula whose one step carries a human gate.
const GATED_FORMULA: &str = r#"
formula = "gated"

[[steps]]
id = "a"
title = "A"

[steps.gate]
type = "human"
"#;

#[test]
fn a_mixed_gate_is_handled() {
    // ADR 0020: after an id collision a merged gate can hold `type: human`
    // with a `timeout` set. It still holds and resolves, and `gate list`,
    // `export` and `mol show` handle it as it stands.
    let (f, cwd) = store("gate-mixed");
    let issue = create_issue(&f, &cwd, "Mixed gate", "ada");
    let gate = add_gate_json(
        &f,
        &cwd,
        &[
            &issue,
            "--type",
            "timer",
            "--timeout",
            "30m",
            "--reason",
            "wait",
        ],
        "ada",
    )["id"]
        .as_str()
        .expect("gate id")
        .to_string();
    set_property(&f, "MATCH (g:Gate {name: $id}) SET g.type = 'human'", &gate);

    // `gate list --json` reports the mix as it stands: type human, timeout 30m.
    let listed = listed_gates(&f, &cwd, &["--all"]);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["id"], gate.as_str(), "{listed:?}");
    assert_eq!(listed[0]["type"], "human", "{listed:?}");
    assert_eq!(listed[0]["timeout"], "30m", "{listed:?}");
    assert!(listed[0]["await_id"].is_null(), "{listed:?}");

    // The text form prints it the same way any gate is printed.
    let text = run_as(&f, &cwd, &["gate", "list", &issue], "ada");
    text.ok();
    assert_eq!(
        text.stdout,
        format!("{gate} pending human {issue} timeout=30m: wait\n")
    );

    // `export` carries both fields.
    let export = run_as(&f, &cwd, &["export"], "ada");
    export.ok();
    let raw_gate = export
        .stdout
        .lines()
        .find(|line| line.contains("\"kind\":\"gate\""))
        .expect("one gate line");
    let line: serde_json::Value = serde_json::from_str(raw_gate).expect("json line");
    assert_eq!(line["id"], gate.as_str(), "{line}");
    assert_eq!(line["type"], "human", "{line}");
    assert_eq!(line["timeout"], "30m", "{line}");
    assert!(line["await_id"].is_null(), "{line}");

    // `gate resolve` works for it like any other gate.
    let resolved = run_as(&f, &cwd, &["--json", "gate", "resolve", &gate], "ada");
    resolved.ok();
    let data = &resolved.json()["data"];
    assert_eq!(data["state"], "passed", "{data}");
    assert_eq!(data["type"], "human", "{data}");
    assert_eq!(data["timeout"], "30m", "{data}");
    assert!(data["await_id"].is_null(), "{data}");

    // `mol show` lists a mixed gate on a molecule step without complaint: the
    // formula's human gate, given a timeout straight in the graph.
    let (f, cwd) = store("gate-mixed-mol");
    f.write("formulas/gated.formula.toml", GATED_FORMULA)
        .expect("write the formula");
    let file = f
        .path("formulas/gated.formula.toml")
        .to_str()
        .expect("the formula path is UTF-8")
        .to_string();
    let poured = run_as(
        &f,
        &cwd,
        &["--json", "mol", "pour", "gated", "--file", &file],
        "ada",
    );
    poured.ok();
    let root = poured.json()["data"]["root"]
        .as_str()
        .expect("the poured root id")
        .to_string();
    let shown = run_as(&f, &cwd, &["--json", "mol", "show", &root], "ada");
    shown.ok();
    let gate_id = shown.json()["data"]["steps"][0]["gate"]["id"]
        .as_str()
        .expect("the step's gate id")
        .to_string();
    set_property(
        &f,
        "MATCH (g:Gate {name: $id}) SET g.timeout = '30m'",
        &gate_id,
    );
    let shown = run_as(&f, &cwd, &["--json", "mol", "show", &root], "ada");
    shown.ok();
    assert_eq!(
        shown.json()["data"]["steps"][0]["gate"],
        serde_json::json!({"id": gate_id, "state": "pending"}),
        "mol show lists the mixed gate"
    );
    let listed = listed_gates(&f, &cwd, &["--all"]);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["type"], "human", "{listed:?}");
    assert_eq!(listed[0]["timeout"], "30m", "{listed:?}");
}
