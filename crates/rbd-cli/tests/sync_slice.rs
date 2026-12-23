//! Step 6 thin slice (`docs/design/sync.md` section 8; step 6 design
//! acceptances 1 to 5): two clones, one local bare remote, one field conflict
//! settled by the merge driver and carried to both clones.
//!
//! Every check is made from outside rbd where it can be: the two data work
//! trees are compared byte for byte with [`read_tree`], the data repository's
//! git state and config are read with git, and the conflict records are read
//! with `rbd_core::read_conflicts`.
//!
//! `RBD_SYNC_RUNS` repeats the whole slice in fresh fixtures (default 1); the
//! `sync20` mise task runs it 20 times.

mod common;

use common::*;

use std::path::Path;
use std::process::Output;
use std::thread::sleep;
use std::time::Duration;

use rbd_core::{conflicts_path, read_conflicts};
use serde_json::Value;

/// The title A writes, and the title B writes five milliseconds later: the
/// later clock, and so the later title, wins the field conflict.
const TITLE_A: &str = "Slice issue from A";
const TITLE_B: &str = "Slice issue from B";

/// The result of one finished `rbd` child.
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn from_output(output: Output) -> Run {
        Run {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        }
    }

    fn ok(&self) -> &Run {
        assert_eq!(
            self.code, 0,
            "expected exit 0, got {}\nstdout: {:?}\nstderr: {:?}",
            self.code, self.stdout, self.stderr
        );
        self
    }

    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|err| {
            panic!(
                "stdout is not JSON ({err}): {:?}; stderr {:?}",
                self.stdout, self.stderr
            )
        })
    }
}

/// How many times the slice repeats: `RBD_SYNC_RUNS` when set (the 20x check is
/// `mise run sync20`), else once.
fn sync_runs() -> u32 {
    match std::env::var("RBD_SYNC_RUNS") {
        Ok(value) => value
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|runs| *runs > 0)
            .unwrap_or_else(|| panic!("RBD_SYNC_RUNS must be a positive number, got {value:?}")),
        Err(_) => 1,
    }
}

/// Run `rbd` in `cwd` as `actor`.
fn run_as(f: &Fixture, cwd: &Path, args: &[&str], actor: &str) -> Run {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let env = [("RBD_ACTOR".to_string(), actor.to_string())];
    let output = f.rbd(&args, cwd, &f.home, &env).expect("run rbd");
    Run::from_output(output)
}

/// Create an issue in `cwd` and return its id.
fn create_issue(f: &Fixture, cwd: &Path, title: &str, actor: &str) -> String {
    let run = run_as(f, cwd, &["--json", "create", title], actor);
    run.ok();
    run.json()["data"]["id"]
        .as_str()
        .expect("the created issue id")
        .to_string()
}

/// `rbd show <id> --json` in `cwd`: the issue's data object.
fn show(f: &Fixture, cwd: &Path, id: &str) -> Value {
    let args = vec!["--json".to_string(), "show".to_string(), id.to_string()];
    let output = f.rbd(&args, cwd, &f.home, &[]).expect("run rbd show");
    let run = Run::from_output(output);
    run.ok();
    run.json()["data"].clone()
}

/// True for a note file path under one of rbd's label directories. relate's
/// generated `index.md` and `log.md` are not notes and are gitignored.
fn is_note(label: &str, path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    ["Issue", "Gate", "Comment", "Memory", "Wisp"].contains(&label)
        && path.extension().and_then(|ext| ext.to_str()) == Some("md")
        && name != "index.md"
        && name != "log.md"
}

/// The top-level keys of a note's YAML frontmatter: a line at column 0 that
/// starts a `key:`. Used only to spot a stub note — one that holds nothing but
/// `type` and `name` — never to parse a note's values.
fn frontmatter_keys(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return keys;
    }
    for line in lines {
        if line.trim_end() == "---" {
            break;
        }
        if line.starts_with(' ')
            || line.starts_with('\t')
            || line.trim().is_empty()
            || line.starts_with('#')
        {
            continue;
        }
        if let Some((key, _)) = line.split_once(':') {
            keys.push(key.trim().to_string());
        }
    }
    keys
}

/// Assert no note under the data work tree's label directories is a stub (a
/// note whose frontmatter holds only `type` and `name`): validation runs before
/// the explicit checkpoint, so a property-less node never reaches a note file.
fn assert_no_stub_notes(clone: &str, data: &Path, run: u32) {
    for label in ["Issue", "Gate", "Comment", "Memory", "Wisp"] {
        let dir = data.join(label);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.expect("a directory entry").path();
            if !is_note(label, &path) {
                continue;
            }
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
            let keys = frontmatter_keys(&text);
            let properties: Vec<&String> = keys
                .iter()
                .filter(|key| key.as_str() != "type" && key.as_str() != "name")
                .collect();
            assert!(
                !properties.is_empty(),
                "run {run}: {clone}: {} is a stub note (only `type` and `name`): {text}",
                path.display()
            );
        }
    }
}

#[test]
fn thin_slice_two_clones_one_field_conflict() {
    for run in 0..sync_runs() {
        thin_slice(run);
    }
}

/// One iteration of the slice from fresh fixtures.
fn thin_slice(run: u32) {
    let f = Fixture::new(&format!("sync-slice-{run}")).expect("fixture");
    layout_a_at(&f, "A").expect("layout A");
    layout_a_at(&f, "B").expect("layout B");
    let bare = bare_remote(&f, "remotes/data.git").expect("bare remote");
    let bare_arg = bare.display().to_string();
    let a = f.path("A/sub");
    let b = f.path("B/sub");
    let store_a = f.path("A/.rbd");
    let store_b = f.path("B/.rbd");
    let data_a = store_a.join("data");
    let data_b = store_b.join("data");

    // A creates the store with the two issues and publishes the branch; B
    // joins from the remote branch.
    run_as(
        &f,
        &a,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        "ada",
    )
    .ok();
    let id = create_issue(&f, &a, "Slice issue", "ada");
    let other = create_issue(&f, &a, "Another issue", "ada");
    run_as(&f, &a, &["sync"], "ada").ok();
    run_as(
        &f,
        &b,
        &["init", "--remote", &bare_arg, "--prefix", "rbd"],
        "grace",
    )
    .ok();
    run_as(&f, &b, &["sync"], "grace").ok();

    // Both clones edit the same issue's title, five milliseconds apart.
    run_as(&f, &a, &["update", &id, "--title", TITLE_A], "ada").ok();
    sleep(Duration::from_millis(5));
    run_as(&f, &b, &["update", &id, "--title", TITLE_B], "grace").ok();
    let a_clock = show(&f, &a, &id)["updated_at"]
        .as_str()
        .expect("A's updated_at")
        .to_string();
    let b_clock = show(&f, &b, &id)["updated_at"]
        .as_str()
        .expect("B's updated_at")
        .to_string();
    assert_ne!(
        a_clock, b_clock,
        "run {run}: the two edits carry distinct updated_at clocks"
    );
    assert!(
        b_clock > a_clock,
        "run {run}: B's edit is the later one (A {a_clock}, B {b_clock})"
    );

    // B publishes its edit; A merges it through the driver and publishes the
    // merge; B catches up.
    run_as(&f, &b, &["sync"], "grace").ok();
    run_as(&f, &a, &["sync"], "ada").ok();
    run_as(&f, &b, &["sync"], "grace").ok();

    // 1. Both clones converge on byte-identical data trees, clean work trees
    //    and the later title, with `updated_at` the max of the two edits.
    let tree_a = read_tree(&data_a);
    let tree_b = read_tree(&data_b);
    assert_eq!(
        tree_a, tree_b,
        "run {run}: the two clones' data trees must be byte-identical"
    );
    for (name, data) in [("A", &data_a), ("B", &data_b)] {
        assert_eq!(
            f.git(data, &["status", "--porcelain"]).expect("git status"),
            "",
            "run {run}: {name}'s data work tree must be clean"
        );
    }
    for (name, cwd) in [("A", &a), ("B", &b)] {
        let issue = show(&f, cwd, &id);
        assert_eq!(
            issue["title"], TITLE_B,
            "run {run}: {name} must show the later title"
        );
        assert_eq!(
            issue["updated_at"],
            b_clock.as_str(),
            "run {run}: {name}'s updated_at must be the max of the two edit clocks"
        );
    }
    let note_path = format!("Issue/{id}.md");
    let note = String::from_utf8(tree_a[&note_path].clone()).expect("the merged note is UTF-8");
    assert!(
        note.contains(&format!("updated_at: {b_clock}")),
        "run {run}: the merged note carries the max clock: {note}"
    );

    // 2. Exactly one `field` record: kept, lost and both clocks; and never one
    //    for `updated_at`.
    assert!(
        conflicts_path(&store_a).is_file(),
        "run {run}: the driver wrote A's conflicts.jsonl at {}",
        conflicts_path(&store_a).display()
    );
    let records = read_conflicts(&store_a).expect("read A's conflict records");
    assert_eq!(
        records.len(),
        1,
        "run {run}: exactly one record, got {records:?}"
    );
    let record = &records[0];
    assert_eq!(record.kind, "field", "run {run}: {record:?}");
    assert_eq!(record.id, id, "run {run}: {record:?}");
    assert_eq!(
        record.field.as_deref(),
        Some("title"),
        "run {run}: {record:?}"
    );
    assert_eq!(record.kept, Value::from(TITLE_B), "run {run}: {record:?}");
    assert_eq!(record.lost, Value::from(TITLE_A), "run {run}: {record:?}");
    assert_eq!(
        record.detail["clocks"]["ours"], a_clock,
        "run {run}: the record carries A's clock: {record:?}"
    );
    assert_eq!(
        record.detail["clocks"]["theirs"], b_clock,
        "run {run}: the record carries B's clock: {record:?}"
    );
    assert_eq!(
        record.sync, "",
        "run {run}: a driver record carries no sync sha: {record:?}"
    );
    assert_eq!(
        record.actor, "ada",
        "run {run}: sync hands its actor to the merge driver: {record:?}"
    );
    assert!(
        !records
            .iter()
            .any(|record| record.field.as_deref() == Some("updated_at")),
        "run {run}: `updated_at` is never a conflict: {records:?}"
    );

    // 3. The merged note is canonical without any later rewrite: a further
    //    sync changes nothing and adds no record, and an edit of another issue
    //    changes no other note's bytes.
    let before_sync = read_tree(&data_a);
    let head_before = f.git(&data_a, &["rev-parse", "HEAD"]).expect("A's HEAD");
    run_as(&f, &a, &["sync"], "ada").ok();
    assert_eq!(
        read_tree(&data_a),
        before_sync,
        "run {run}: a sync of already canonical notes rewrites nothing"
    );
    assert_eq!(
        f.git(&data_a, &["rev-parse", "HEAD"]).expect("A's HEAD"),
        head_before,
        "run {run}: a sync with nothing to do commits nothing"
    );
    assert_eq!(
        read_conflicts(&store_a)
            .expect("A's conflict records")
            .len(),
        1,
        "run {run}: a sync with nothing to do adds no record"
    );
    assert_eq!(
        f.git(&data_a, &["status", "--porcelain"])
            .expect("git status"),
        "",
        "run {run}: A's data work tree stays clean after the further sync"
    );

    let other_note = format!("Issue/{other}.md");
    run_as(&f, &a, &["update", &other, "--notes", "edited in A"], "ada").ok();
    let after_edit = read_tree(&data_a);
    assert_eq!(
        after_edit.keys().collect::<Vec<_>>(),
        before_sync.keys().collect::<Vec<_>>(),
        "run {run}: editing one issue adds and removes no note"
    );
    for (path, bytes) in &before_sync {
        if path == &other_note {
            assert_ne!(
                &after_edit[path], bytes,
                "run {run}: the edited note's bytes changed: {path}"
            );
        } else {
            assert_eq!(
                &after_edit[path], bytes,
                "run {run}: an edit of {other_note} must not change another note's bytes: {path}"
            );
        }
    }

    // 4. The merge ran through the driver, not around it: both sides changed
    //    `title`, so a clean merge with the later title plus the record is the
    //    proof, and the registered driver is the quoted forward-slash command.
    //    (`merge_driver_command` quotes the running executable; here the
    //    executable that registered the driver is the built `rbd` binary.)
    assert_eq!(
        f.git(&data_a, &["config", "merge.rbd.driver"])
            .expect("merge.rbd.driver"),
        format!(
            "{} merge-driver %O %A %B %P",
            rbd_core::quote_shell_word(env!("CARGO_BIN_EXE_rbd"))
        ),
        "run {run}: sync re-asserts the registered driver command"
    );
    let head = f
        .git(&data_a, &["rev-list", "--parents", "-n", "1", "HEAD"])
        .expect("A's data HEAD and its parents");
    assert_eq!(
        head.split_whitespace().count(),
        3,
        "run {run}: A's data HEAD must be a merge commit with two parents: {head}"
    );
    assert_eq!(
        f.git(&data_a, &["ls-files", "--unmerged"])
            .expect("unmerged paths"),
        "",
        "run {run}: the merge must leave no unmerged paths"
    );

    // 5. Validation ran before the explicit checkpoint: no stub note.
    assert_no_stub_notes("A", &data_a, run);
    assert_no_stub_notes("B", &data_b, run);

    // Leave both clones converged and clean: A syncs its edit of the other
    // issue over, B picks it up, and the merged note's bytes never change.
    run_as(&f, &a, &["sync"], "ada").ok();
    run_as(&f, &b, &["sync"], "grace").ok();
    let final_a = read_tree(&data_a);
    let final_b = read_tree(&data_b);
    assert_eq!(
        final_a, final_b,
        "run {run}: the clones stay converged after another edit"
    );
    for (name, data) in [("A", &data_a), ("B", &data_b)] {
        assert_eq!(
            f.git(data, &["status", "--porcelain"]).expect("git status"),
            "",
            "run {run}: {name}'s data work tree must be clean at the end"
        );
    }
    assert_eq!(
        final_a[&note_path], before_sync[&note_path],
        "run {run}: later syncs never rewrite the merged note"
    );
    assert_eq!(
        read_conflicts(&store_a)
            .expect("A's conflict records")
            .len(),
        1,
        "run {run}: later syncs add no record"
    );
}
