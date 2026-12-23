//! CLI integration tests for comments (step 7a, task 4):
//! `docs/design/remaining-commands.md` section 2 — `comment add`, `comment
//! list` and `show --comments`, driven through the built `rbd` binary against
//! a temporary store.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread::sleep;
use std::time::Duration;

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

/// Add a comment through the CLI and return its id.
fn add_comment(f: &Fixture, cwd: &Path, issue: &str, text: &str, actor: &str) -> String {
    let run = run_as(f, cwd, &["comment", "add", issue, text], actor);
    run.ok();
    run.stdout.trim().to_string()
}

/// The comment ids of `rbd --json comment list <issue>`, in order.
fn listed_ids(f: &Fixture, cwd: &Path, issue: &str) -> Vec<String> {
    let run = run_as(f, cwd, &["--json", "comment", "list", issue], "ada");
    run.ok();
    run.json()["data"]
        .as_array()
        .expect("array")
        .iter()
        .map(|comment| comment["id"].as_str().expect("id").to_string())
        .collect()
}

#[test]
fn comment_add_works_on_an_open_and_a_closed_issue_and_leaves_updated_at() {
    let (f, cwd) = store("cmt-open-closed");
    let issue = create_issue(&f, &cwd, "Has comments", "ada");
    let before = common::show(&f, &cwd, &issue);
    let updated_at = before["updated_at"]
        .as_str()
        .expect("updated_at")
        .to_string();
    assert_eq!(before["comment_count"], 0);
    assert!(
        before.get("comments").is_none(),
        "the field is absent without --comments: {before}"
    );

    // An open issue accepts a comment; the text form prints the comment id.
    let run = run_as(&f, &cwd, &["comment", "add", &issue, "first note"], "ada");
    run.ok();
    let first = run.stdout.trim().to_string();
    assert!(first.starts_with("cmt-"), "{first}");
    assert_eq!(first.len(), "cmt-".len() + 8, "{first}");
    assert!(
        first["cmt-".len()..]
            .chars()
            .all(|ch| ch.is_ascii_digit() || ch.is_ascii_lowercase()),
        "{first}"
    );

    // `--json` carries the comment object.
    sleep(Duration::from_millis(5));
    let run = run_as(
        &f,
        &cwd,
        &["--json", "comment", "add", &issue, "second note"],
        "grace",
    );
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["issue"], issue.as_str());
    assert_eq!(data["author"], "grace");
    assert_eq!(data["text"], "second note");
    let created_at = data["created_at"].as_str().expect("created_at");
    assert_eq!(created_at.len(), 24, "{created_at}");
    assert!(created_at.ends_with('Z'), "{created_at}");
    let second = data["id"].as_str().expect("id").to_string();
    assert_ne!(first, second);

    // The issue is untouched: `updated_at` is the same, the count moved.
    let shown = common::show(&f, &cwd, &issue);
    assert_eq!(shown["updated_at"], updated_at.as_str());
    assert_eq!(shown["comment_count"], 2);

    // A closed issue accepts a comment too, and the close's `updated_at` stays.
    run_as(&f, &cwd, &["close", &issue, "--reason", "done"], "ada").ok();
    let closed = common::show(&f, &cwd, &issue);
    assert_eq!(closed["status"], "closed");
    let closed_updated_at = closed["updated_at"]
        .as_str()
        .expect("updated_at")
        .to_string();
    sleep(Duration::from_millis(5));
    let third = add_comment(&f, &cwd, &issue, "after close", "ada");
    assert_ne!(third, first);
    assert_ne!(third, second);
    let shown = common::show(&f, &cwd, &issue);
    assert_eq!(shown["status"], "closed");
    assert_eq!(shown["comment_count"], 3);
    assert_eq!(shown["updated_at"], closed_updated_at.as_str());
}

#[test]
fn a_wisp_id_is_exit_6() {
    let (f, cwd) = store("cmt-wisp");
    for args in [
        vec!["--json", "comment", "add", "rbd-w-abcd", "hello"],
        vec!["--json", "comment", "list", "rbd-w-abcd"],
    ] {
        let run = run_as(&f, &cwd, &args, "ada");
        run.failed(6);
        let envelope = run.json();
        assert_eq!(envelope["ok"], false, "{envelope}");
        assert_eq!(envelope["error"]["code"], "validation");
        assert_eq!(envelope["error"]["message"], "comments are for issues");
    }
    let run = run_as(&f, &cwd, &["comment", "add", "rbd-w-abcd", "hello"], "ada");
    run.failed(6);
    assert_eq!(run.error_message(), "comments are for issues");
}

#[test]
fn empty_and_oversized_text_are_exit_6() {
    let (f, cwd) = store("cmt-limits");
    let issue = create_issue(&f, &cwd, "Limited", "ada");

    for empty in ["", "   ", " \n\t "] {
        let run = run_as(
            &f,
            &cwd,
            &["--json", "comment", "add", &issue, empty],
            "ada",
        );
        run.failed(6);
        assert_eq!(run.json()["error"]["code"], "validation");
    }

    // Exactly 65,536 bytes is accepted (through stdin, so no argument limit).
    let ok_text = "a".repeat(65536);
    let run = run_with_stdin(&f, &cwd, &["comment", "add", &issue, "-"], "ada", &ok_text);
    run.ok();
    let id = run.stdout.trim().to_string();
    let run = run_as(&f, &cwd, &["--json", "comment", "list", &issue], "ada");
    run.ok();
    let list = run.json()["data"].as_array().expect("array").clone();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["id"], id.as_str());
    assert_eq!(list[0]["text"].as_str().expect("text").len(), 65536);

    // 65,537 bytes is exit 6.
    let too_long = "a".repeat(65537);
    let run = run_with_stdin(
        &f,
        &cwd,
        &["--json", "comment", "add", &issue, "-"],
        "ada",
        &too_long,
    );
    run.failed(6);
    let envelope = run.json();
    assert_eq!(envelope["error"]["code"], "validation");
    let message = envelope["error"]["message"].as_str().expect("message");
    assert!(message.contains("65536"), "{message}");
    assert_eq!(listed_ids(&f, &cwd, &issue), vec![id]);
}

#[test]
fn a_dash_reads_the_text_from_stdin_keeping_the_trailing_newline() {
    let (f, cwd) = store("cmt-stdin");
    let issue = create_issue(&f, &cwd, "Stdin comment", "ada");

    let run = run_with_stdin(
        &f,
        &cwd,
        &["comment", "add", &issue, "-"],
        "ada",
        "line one\nline two\n",
    );
    run.ok();
    let id = run.stdout.trim().to_string();
    assert!(id.starts_with("cmt-"), "{id}");

    let run = run_as(&f, &cwd, &["--json", "comment", "list", &issue], "ada");
    run.ok();
    let list = run.json()["data"].as_array().expect("array").clone();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["id"], id.as_str());
    assert_eq!(list[0]["text"], "line one\nline two\n");
}

#[test]
fn show_carries_comments_only_with_the_flag_and_counts_them() {
    let (f, cwd) = store("cmt-show");
    let issue = create_issue(&f, &cwd, "Shown with comments", "ada");

    // Without the flag the field is absent; `comment_count` is always filled.
    let without = common::show(&f, &cwd, &issue);
    assert!(without.get("comments").is_none(), "{without}");
    assert_eq!(without["comment_count"], 0);

    // With the flag and no comments yet: an empty array.
    let run = run_as(&f, &cwd, &["--json", "show", &issue, "--comments"], "ada");
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["comments"], serde_json::json!([]));
    assert_eq!(data["comment_count"], 0);

    // The text form adds no blank line when there are no comments.
    let plain = run_as(&f, &cwd, &["show", &issue], "ada");
    plain.ok();
    let empty_with_flag = run_as(&f, &cwd, &["show", &issue, "--comments"], "ada");
    empty_with_flag.ok();
    assert_eq!(
        empty_with_flag.stdout, plain.stdout,
        "no comments adds no blank line to the text form"
    );

    let first = add_comment(&f, &cwd, &issue, "first comment", "ada");
    sleep(Duration::from_millis(5));
    let second = add_comment(&f, &cwd, &issue, "second comment", "grace");

    let without = common::show(&f, &cwd, &issue);
    assert!(without.get("comments").is_none(), "{without}");
    assert_eq!(without["comment_count"], 2);

    let run = run_as(&f, &cwd, &["--json", "show", &issue, "--comments"], "ada");
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["comment_count"], 2);
    let comments = data["comments"].as_array().expect("comments array").clone();
    assert_eq!(comments.len(), 2, "{comments:?}");
    assert_eq!(comments[0]["id"], first.as_str());
    assert_eq!(comments[0]["issue"], issue.as_str());
    assert_eq!(comments[0]["author"], "ada");
    assert_eq!(comments[0]["text"], "first comment");
    let created_at = comments[0]["created_at"].as_str().expect("created_at");
    assert_eq!(created_at.len(), 24, "{created_at}");
    assert!(created_at.ends_with('Z'), "{created_at}");
    assert_eq!(comments[1]["id"], second.as_str());
    assert_eq!(comments[1]["issue"], issue.as_str());
    assert_eq!(comments[1]["author"], "grace");
    assert_eq!(comments[1]["text"], "second comment");

    // The text form shows each comment as a blank line, its header line and
    // the indented text.
    let text = run_as(&f, &cwd, &["show", &issue, "--comments"], "ada");
    text.ok();
    let second_created = comments[1]["created_at"].as_str().expect("created_at");
    let expected = format!(
        "\n\n{created_at} ada: first comment\n  first comment\n\n{second_created} grace: second comment\n  second comment\n"
    );
    assert!(
        text.stdout.contains(&expected),
        "comment blocks in the text form: {:?}",
        text.stdout
    );
}

#[test]
fn comment_list_orders_by_created_at_then_id() {
    let (f, cwd) = store("cmt-order");
    let issue = create_issue(&f, &cwd, "Ordered comments", "ada");
    let data = cwd.join(".rbd").join("data");
    let (oldest, tie_a, tie_b) = rbd_core::with_store_write(&data, |conn| {
        let oldest =
            rbd_core::add_comment(conn, &issue, "oldest", "ada", "2026-01-01T00:00:01.000Z")?;
        let tie_a =
            rbd_core::add_comment(conn, &issue, "tie a", "ada", "2026-01-01T00:00:02.000Z")?;
        let tie_b =
            rbd_core::add_comment(conn, &issue, "tie b", "ada", "2026-01-01T00:00:02.000Z")?;
        Ok((oldest, tie_a, tie_b))
    })
    .expect("seed comments with fixed timestamps");

    let mut ties = [tie_a.id.clone(), tie_b.id.clone()];
    ties.sort();
    assert_ne!(ties[0], ties[1], "the two ties got distinct ids");
    let expected = vec![oldest.id.clone(), ties[0].clone(), ties[1].clone()];

    assert_eq!(listed_ids(&f, &cwd, &issue), expected);

    // `show --comments` embeds the same order.
    let run = run_as(&f, &cwd, &["--json", "show", &issue, "--comments"], "ada");
    run.ok();
    let ids: Vec<String> = run.json()["data"]["comments"]
        .as_array()
        .expect("comments array")
        .iter()
        .map(|comment| comment["id"].as_str().expect("id").to_string())
        .collect();
    assert_eq!(ids, expected);
}

#[test]
fn comment_list_text_output_and_id_rules() {
    let (f, cwd) = store("cmt-text");
    let issue = create_issue(&f, &cwd, "Commented", "ada");
    let first = add_comment(
        &f,
        &cwd,
        &issue,
        "first line\nsecond line\nthird line",
        "ada",
    );
    sleep(Duration::from_millis(5));
    let second = add_comment(&f, &cwd, &issue, "a one-liner", "grace");

    // Read rules: a unique abbreviation of the hash resolves.
    let hash = issue
        .split_once('-')
        .expect("an issue id has a prefix and a hash")
        .1;
    let abbreviation = &hash[..2];
    let run = run_as(
        &f,
        &cwd,
        &["--json", "comment", "list", abbreviation],
        "ada",
    );
    run.ok();
    let list = run.json()["data"].as_array().expect("array").clone();
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["id"], first.as_str());
    assert_eq!(list[0]["issue"], issue.as_str());
    assert_eq!(list[0]["author"], "ada");
    assert_eq!(list[1]["id"], second.as_str());
    assert_eq!(list[1]["author"], "grace");

    // Write rules: an abbreviation is refused by `comment add`.
    let run = run_as(&f, &cwd, &["comment", "add", abbreviation, "nope"], "ada");
    run.failed(3);

    // Text form: `<created_at> <author>: <first line>`, then the full text
    // indented by two spaces.
    let run = run_as(&f, &cwd, &["comment", "list", &issue], "ada");
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(lines.len(), 7, "{lines:?}");
    let first_created = list[0]["created_at"].as_str().expect("created_at");
    let second_created = list[1]["created_at"].as_str().expect("created_at");
    assert_eq!(
        lines,
        vec![
            format!("{first_created} ada: first line"),
            "  first line".to_string(),
            "  second line".to_string(),
            "  third line".to_string(),
            String::new(),
            format!("{second_created} grace: a one-liner"),
            "  a one-liner".to_string(),
        ]
    );
}

#[test]
fn the_comment_note_is_stored_under_comment_with_an_on_edge() {
    let (f, cwd) = store("cmt-note");
    let issue = create_issue(&f, &cwd, "Noted", "ada");
    let id = add_comment(&f, &cwd, &issue, "The comment body", "ada");

    let path = cwd
        .join(".rbd")
        .join("data")
        .join("Comment")
        .join(format!("{id}.md"));
    let note = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
    for expected in [
        "type: Comment".to_string(),
        format!("name: {id}"),
        "author: ada".to_string(),
        "created_at: ".to_string(),
        "ON:".to_string(),
        format!("[[Issue/{issue}]]"),
        "The comment body".to_string(),
    ] {
        assert!(note.contains(&expected), "missing {expected:?} in:\n{note}");
    }
}

/// Two processes commenting on one issue at once: the exclusive lock queues
/// them, both comments are written, and neither result is lost
/// (remaining-commands.md section 14, 7a: concurrent `comment add`).
#[test]
fn two_processes_commenting_at_once_keep_both_comments() {
    let (f, cwd) = store("cmt-race");
    let issue = create_issue(&f, &cwd, "Contended comments", "ada");

    let spawn = |text: &str, actor: &str| {
        let args: Vec<String> = ["--json", "comment", "add", &issue, text]
            .iter()
            .map(|arg| arg.to_string())
            .collect();
        let env = [
            ("RBD_ACTOR".to_string(), actor.to_string()),
            ("RBD_LOCK_WAIT_MS".to_string(), "60000".to_string()),
        ];
        f.rbd_command(&args, &cwd, &f.home, &env)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn rbd comment add")
    };
    let children = [
        spawn("first from ada", "ada"),
        spawn("second from grace", "grace"),
    ];

    let mut ids: Vec<String> = Vec::new();
    for child in children {
        let output = child.wait_with_output().expect("wait for rbd comment add");
        let run = Run::from_output(output);
        run.ok();
        let value = run.json();
        assert_eq!(value["ok"], true, "{value}");
        assert_eq!(value["data"]["issue"], issue.as_str());
        ids.push(
            value["data"]["id"]
                .as_str()
                .expect("the comment id")
                .to_string(),
        );
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 2, "two distinct comment ids: {ids:?}");

    // Both comments are listed, each under its author, and each has its note.
    let mut listed = listed_ids(&f, &cwd, &issue);
    listed.sort();
    assert_eq!(listed, ids);
    let run = run_as(&f, &cwd, &["--json", "comment", "list", &issue], "ada");
    run.ok();
    let listed = run.json()["data"]
        .as_array()
        .expect("comments array")
        .clone();
    let mut authors: Vec<String> = listed
        .iter()
        .map(|comment| comment["author"].as_str().expect("author").to_string())
        .collect();
    authors.sort();
    assert_eq!(
        authors,
        vec!["ada".to_string(), "grace".to_string()],
        "both authors are kept"
    );
    let mut texts: Vec<String> = listed
        .iter()
        .map(|comment| comment["text"].as_str().expect("text").to_string())
        .collect();
    texts.sort();
    assert_eq!(
        texts,
        vec![
            "first from ada".to_string(),
            "second from grace".to_string()
        ],
        "both comment texts are kept"
    );
    let dir = cwd.join(".rbd").join("data").join("Comment");
    for id in &ids {
        assert!(
            dir.join(format!("{id}.md")).is_file(),
            "missing note for {id}"
        );
    }
}
