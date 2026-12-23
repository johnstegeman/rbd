//! CLI integration tests for memories (step 7a, task 3):
//! `docs/design/remaining-commands.md` section 5 — remember, recall, memories
//! and forget, driven through the built `rbd` binary against a temporary store.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread::sleep;
use std::time::Duration;

mod common;

use common::{run_as, Fixture, Run};

/// A fresh store in `ws/` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

/// The path of a memory note under the store's data work tree.
fn note_path(cwd: &Path, key: &str) -> PathBuf {
    cwd.join(".rbd")
        .join("data")
        .join("Memory")
        .join(format!("{key}.md"))
}

/// Read a memory note's bytes as text.
fn note(cwd: &Path, key: &str) -> String {
    let path = note_path(cwd, key);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()))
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

#[test]
fn remember_recall_memories_forget_round_trip() {
    let (f, cwd) = store("mem-round-trip");

    let run = run_as(&f, &cwd, &["remember", "Fix the flaky test"], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), "fix-the-flaky-test");

    sleep(Duration::from_millis(5));
    let run = run_as(
        &f,
        &cwd,
        &["--json", "remember", "Another fact about the build"],
        "ada",
    );
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["key"], "another-fact-about-the-build");
    assert_eq!(data["changed"], true);

    let run = run_as(&f, &cwd, &["recall", "fix-the-flaky-test"], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), "Fix the flaky test");

    let run = run_as(&f, &cwd, &["--json", "recall", "fix-the-flaky-test"], "ada");
    run.ok();
    let memory = run.json()["data"].clone();
    assert_eq!(memory["key"], "fix-the-flaky-test");
    assert_eq!(memory["text"], "Fix the flaky test");
    let updated_at = memory["updated_at"].as_str().expect("updated_at");
    assert_eq!(updated_at.len(), 24, "{updated_at}");
    assert!(updated_at.ends_with('Z'), "{updated_at}");

    // Newest `updated_at` first, then key.
    let run = run_as(&f, &cwd, &["--json", "memories"], "ada");
    run.ok();
    let list = run.json()["data"].as_array().expect("array").clone();
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["key"], "another-fact-about-the-build");
    assert_eq!(list[1]["key"], "fix-the-flaky-test");

    let run = run_as(&f, &cwd, &["memories"], "ada");
    run.ok();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines,
        vec![
            "another-fact-about-the-build: Another fact about the build",
            "fix-the-flaky-test: Fix the flaky test",
        ]
    );

    let run = run_as(&f, &cwd, &["--json", "forget", "fix-the-flaky-test"], "ada");
    run.ok();
    assert!(run.json()["data"].is_null(), "{}", run.json());
    assert!(!note_path(&cwd, "fix-the-flaky-test").exists());

    run_as(&f, &cwd, &["recall", "fix-the-flaky-test"], "ada").failed(3);
    run_as(&f, &cwd, &["forget", "fix-the-flaky-test"], "ada").failed(3);
}

#[test]
fn the_memory_note_has_updated_at_and_no_author() {
    let (f, cwd) = store("mem-note-shape");
    run_as(&f, &cwd, &["remember", "Fix the flaky test"], "ada").ok();
    let text = note(&cwd, "fix-the-flaky-test");
    assert!(text.contains("type: Memory"), "{text}");
    assert!(text.contains("name: fix-the-flaky-test"), "{text}");
    assert!(text.contains("updated_at: "), "{text}");
    assert!(text.contains("Fix the flaky test"), "{text}");
    assert!(!text.contains("created_by"), "{text}");
    assert!(!text.contains("created_at"), "{text}");
}

#[test]
fn derived_keys_follow_the_derivation_table() {
    let (f, cwd) = store("mem-derive");

    let run = run_as(&f, &cwd, &["remember", "Ünïcode — ok"], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), "unicode-ok");

    let nine = "one two three four five six seven eight nine";
    let run = run_as(&f, &cwd, &["remember", nine], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), "one-two-three-four-five-six-seven-eight");

    let long = "a".repeat(70);
    let run = run_as(&f, &cwd, &["remember", &long], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), "a".repeat(60));
}

#[test]
fn text_limits_are_2048_bytes() {
    let (f, cwd) = store("mem-limits");

    // Exactly 2,048 bytes is accepted.
    let ok_text = format!("{} x", "a".repeat(2046));
    assert_eq!(ok_text.len(), 2048);
    run_as(&f, &cwd, &["remember", &ok_text], "ada").ok();

    // 2,049 bytes is exit 6.
    let too_long = format!("{} x", "a".repeat(2047));
    assert_eq!(too_long.len(), 2049);
    let run = run_as(&f, &cwd, &["--json", "remember", &too_long], "ada");
    run.failed(6);
    let envelope = run.json();
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "validation");

    // Empty text is exit 6.
    run_as(&f, &cwd, &["remember", ""], "ada").failed(6);
    run_as(&f, &cwd, &["remember", "   "], "ada").failed(6);
}

#[test]
fn a_single_word_without_a_key_is_exit_2() {
    let (f, cwd) = store("mem-single-word");

    let run = run_as(&f, &cwd, &["remember", "word"], "ada");
    run.failed(2);
    assert_eq!(
        run.error_message(),
        "give an explicit --key to store a single word"
    );
    let run = run_as(&f, &cwd, &["--json", "remember", "word"], "ada");
    run.failed(2);
    assert_eq!(run.json()["error"]["code"], "usage");

    // An explicit key stores the single word.
    let run = run_as(
        &f,
        &cwd,
        &["remember", "word", "--key", "custom-key"],
        "ada",
    );
    run.ok();
    assert_eq!(run.stdout.trim(), "custom-key");
    let run = run_as(&f, &cwd, &["recall", "custom-key"], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), "word");

    // A single word that does not already look like a key derives one.
    let run = run_as(&f, &cwd, &["remember", "Word"], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), "word");
}

#[test]
fn an_invalid_explicit_key_is_exit_6() {
    let (f, cwd) = store("mem-bad-key");

    let run = run_as(
        &f,
        &cwd,
        &["--json", "remember", "some text", "--key", "Bad Key"],
        "ada",
    );
    run.failed(6);
    assert_eq!(run.json()["error"]["code"], "validation");
    run_as(
        &f,
        &cwd,
        &["remember", "some text", "--key", "trailing-"],
        "ada",
    )
    .failed(6);
    run_as(
        &f,
        &cwd,
        &["remember", "some text", "--key", "two--dashes"],
        "ada",
    )
    .failed(6);
    let too_long = "a".repeat(61);
    run_as(
        &f,
        &cwd,
        &["remember", "some text", "--key", &too_long],
        "ada",
    )
    .failed(6);

    // A 60-character key is accepted.
    let max_key = "a".repeat(60);
    let run = run_as(
        &f,
        &cwd,
        &["remember", "some text", "--key", &max_key],
        "ada",
    );
    run.ok();
    assert_eq!(run.stdout.trim(), max_key);
}

#[test]
fn an_explicit_key_overwrites_the_existing_memory() {
    let (f, cwd) = store("mem-overwrite");

    let run = run_as(
        &f,
        &cwd,
        &["--json", "remember", "first text", "--key", "shared"],
        "ada",
    );
    run.ok();
    assert_eq!(run.json()["data"]["key"], "shared");
    assert_eq!(run.json()["data"]["changed"], true);
    let first_updated = {
        let run = run_as(&f, &cwd, &["--json", "recall", "shared"], "ada");
        run.ok();
        run.json()["data"]["updated_at"]
            .as_str()
            .expect("updated_at")
            .to_string()
    };

    sleep(Duration::from_millis(5));
    let run = run_as(
        &f,
        &cwd,
        &["--json", "remember", "second text", "--key", "shared"],
        "ada",
    );
    run.ok();
    assert_eq!(run.json()["data"]["key"], "shared");
    assert_eq!(run.json()["data"]["changed"], true);

    let run = run_as(&f, &cwd, &["--json", "recall", "shared"], "ada");
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["text"], "second text");
    let second_updated = data["updated_at"].as_str().expect("updated_at");
    assert!(
        second_updated > first_updated.as_str(),
        "{second_updated} <= {first_updated}"
    );
}

#[test]
fn a_derived_key_no_op_and_the_suffix_chain() {
    let (f, cwd) = store("mem-suffix");

    let run = run_as(&f, &cwd, &["--json", "remember", "Alpha beta"], "ada");
    run.ok();
    assert_eq!(run.json()["data"]["key"], "alpha-beta");
    assert_eq!(run.json()["data"]["changed"], true);

    // Identical text under the existing derived key is a no-op.
    let run = run_as(&f, &cwd, &["--json", "remember", "Alpha beta"], "ada");
    run.ok();
    assert_eq!(run.json()["data"]["key"], "alpha-beta");
    assert_eq!(run.json()["data"]["changed"], false);

    // Different text with the same derived key takes the -2..-9 suffixes.
    for n in 2..=9u32 {
        let text = format!("Alpha beta{}", "!".repeat(n as usize));
        let run = run_as(&f, &cwd, &["--json", "remember", &text], "ada");
        run.ok();
        let data = run.json()["data"].clone();
        assert_eq!(data["key"], format!("alpha-beta-{n}"));
        assert_eq!(data["changed"], true);
    }

    // Remembering the text stored under -2 again is a no-op with changed: false.
    let text = format!("Alpha beta{}", "!".repeat(2));
    let run = run_as(&f, &cwd, &["--json", "remember", &text], "ada");
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["key"], "alpha-beta-2");
    assert_eq!(data["changed"], false);

    // No suffix left: exit 6.
    let text = format!("Alpha beta{}", "!".repeat(10));
    let run = run_as(&f, &cwd, &["--json", "remember", &text], "ada");
    run.failed(6);
    assert_eq!(run.json()["error"]["code"], "validation");
}

#[test]
fn a_long_base_collision_uses_a_58_character_base() {
    let (f, cwd) = store("mem-58");

    let base_text = "a".repeat(70);
    let run = run_as(&f, &cwd, &["remember", &base_text], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), "a".repeat(60));

    // Different text, same derived key: the base is truncated to 58 and the
    // suffix appended, so the key stays within 60 characters.
    let colliding = format!("{base_text}!");
    let run = run_as(&f, &cwd, &["--json", "remember", &colliding], "ada");
    run.ok();
    let key = run.json()["data"]["key"].as_str().expect("key").to_string();
    assert_eq!(key, format!("{}-2", "a".repeat(58)));
    assert_eq!(key.chars().count(), 60, "{key}");

    let run = run_as(&f, &cwd, &["recall", &key], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), colliding);
}

#[test]
fn a_long_hyphenated_key_truncates_at_a_word_boundary() {
    let (f, cwd) = store("mem-boundary");
    let token = "abcdefghi"; // 9 characters
    let text: String = (0..8).map(|_| token).collect::<Vec<_>>().join(" ");
    // At 79 characters the 60-character limit cuts at the last dash before
    // character 60 (index 59), keeping six whole tokens (59 characters).
    let run = run_as(&f, &cwd, &["remember", &text], "ada");
    run.ok();
    let key = run.stdout.trim().to_string();
    let six = (0..6).map(|_| token).collect::<Vec<_>>().join("-");
    assert_eq!(key, six);
    assert_eq!(key.chars().count(), 59);

    // The collision base is truncated to 58 with the same rule: the dash at
    // index 59 is past the 58 limit, so the last dash inside it is at 49.
    let colliding = format!("{text}!");
    let run = run_as(&f, &cwd, &["--json", "remember", &colliding], "ada");
    run.ok();
    let key2 = run.json()["data"]["key"].as_str().expect("key").to_string();
    let five = (0..5).map(|_| token).collect::<Vec<_>>().join("-");
    assert_eq!(key2, format!("{five}-2"));
    assert!(key2.chars().count() <= 60, "{key2}");
}
#[test]
fn an_explicit_key_with_identical_text_is_a_no_op() {
    let (f, cwd) = store("mem-explicit-noop");

    let run = run_as(
        &f,
        &cwd,
        &["--json", "remember", "same text", "--key", "shared"],
        "ada",
    );
    run.ok();
    assert_eq!(run.json()["data"]["key"], "shared");
    assert_eq!(run.json()["data"]["changed"], true);
    let first_note = note(&cwd, "shared");

    sleep(Duration::from_millis(5));
    let run = run_as(
        &f,
        &cwd,
        &["--json", "remember", "same text", "--key", "shared"],
        "ada",
    );
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["key"], "shared");
    assert_eq!(data["changed"], false);
    assert_eq!(note(&cwd, "shared"), first_note);

    // Differing text under the same explicit key overwrites and bumps updated_at.
    sleep(Duration::from_millis(5));
    let run = run_as(
        &f,
        &cwd,
        &["--json", "remember", "other text", "--key", "shared"],
        "ada",
    );
    run.ok();
    let data = run.json()["data"].clone();
    assert_eq!(data["key"], "shared");
    assert_eq!(data["changed"], true);

    let run = run_as(&f, &cwd, &["--json", "memories"], "ada");
    run.ok();
    let list = run.json()["data"].as_array().expect("array").clone();
    let memory = list
        .iter()
        .find(|memory| memory["key"] == "shared")
        .expect("shared memory");
    assert_eq!(memory["text"], "other text");
    assert!(
        note(&cwd, "shared").contains(memory["updated_at"].as_str().expect("updated_at")),
        "{memory:?}"
    );
    assert_ne!(note(&cwd, "shared"), first_note);
}

#[test]
fn a_missing_key_is_exit_3() {
    let (f, cwd) = store("mem-missing");
    run_as(&f, &cwd, &["remember", "Alpha beta"], "ada").ok();

    // Exact key only: an abbreviation is not found.
    let run = run_as(&f, &cwd, &["--json", "recall", "alpha"], "ada");
    run.failed(3);
    assert_eq!(run.json()["error"]["code"], "not_found");

    let run = run_as(&f, &cwd, &["--json", "recall", "nope"], "ada");
    run.failed(3);
    assert_eq!(run.json()["error"]["code"], "not_found");

    let run = run_as(&f, &cwd, &["--json", "forget", "nope"], "ada");
    run.failed(3);
    assert_eq!(run.json()["error"]["code"], "not_found");
}

#[test]
fn memories_filters_case_insensitively_and_truncates_the_first_line() {
    let (f, cwd) = store("mem-query");
    run_as(&f, &cwd, &["remember", "Build uses cargo"], "ada").ok();
    run_as(
        &f,
        &cwd,
        &["remember", "Tests use cargo nextest", "--key", "test-notes"],
        "ada",
    )
    .ok();

    let run = run_as(&f, &cwd, &["--json", "memories", "CARGO"], "ada");
    run.ok();
    assert_eq!(run.json()["data"].as_array().expect("array").len(), 2);

    let run = run_as(&f, &cwd, &["--json", "memories", "NEXTEST"], "ada");
    run.ok();
    let list = run.json()["data"].as_array().expect("array").clone();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["key"], "test-notes");

    let run = run_as(&f, &cwd, &["memories", "zzz"], "ada");
    run.ok();
    assert_eq!(run.stdout.trim(), "");

    // The text line is `key: <first line, 80 characters>`.
    let first = format!("{}end", "word ".repeat(20)); // 103 characters
    let text = format!("{first}\nsecond line");
    run_as(
        &f,
        &cwd,
        &["--json", "remember", &text, "--key", "long-first-line"],
        "ada",
    )
    .ok();
    let run = run_as(&f, &cwd, &["memories", "long-first-line"], "ada");
    run.ok();
    let line = run.stdout.trim_end_matches('\n');
    let shown: String = first.chars().take(80).collect();
    assert_eq!(line, format!("long-first-line: {shown}"));
}

#[test]
fn a_dash_reads_the_text_from_stdin() {
    let (f, cwd) = store("mem-stdin");

    let run = run_with_stdin(&f, &cwd, &["remember", "-"], "ada", "line one\nline two\n");
    run.ok();
    let key = run.stdout.trim().to_string();
    assert_eq!(key, "line-one-line-two");

    let run = run_as(&f, &cwd, &["--json", "recall", &key], "ada");
    run.ok();
    assert_eq!(run.json()["data"]["text"], "line one\nline two\n");
}
