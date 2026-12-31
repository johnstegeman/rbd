//! ADR 0023 through the commands: a body text carrying a section-marker
//! heading is escaped with one leading space on every write and returned as
//! stored (one-way, idempotent), and a body value relate refuses (a NUL byte)
//! is `Error::Validation` (exit 6) with the JSON envelope's error code
//! `validation`, driven through the built `rbd` binary against a temporary
//! store.
//!
//! A NUL byte cannot travel through argv (it terminates every C string), so
//! the description is fed through stdin with `--description -`, the documented
//! way a body text reaches `create` without the command-line limit.

mod common;

use std::path::{Path, PathBuf};

use common::{create_issue, ok_json, run_as, run_with_stdin, Fixture};

/// A fresh store in `ws/` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

#[test]
fn a_nul_byte_in_a_body_property_is_exit_6_with_validation_code() {
    let (f, cwd) = store("nul-body");
    let run = run_with_stdin(
        &f,
        &cwd,
        &[
            "--json",
            "create",
            "nul",
            "--description",
            "-",
            "--acceptance",
            "acc",
        ],
        "ada",
        "a\0b",
    );
    run.failed(6);
    let envelope = run.json();
    assert_eq!(envelope["ok"], false, "{envelope}");
    assert_eq!(envelope["error"]["code"], "validation", "{envelope}");
    let message = envelope["error"]["message"].as_str().expect("message");
    assert!(message.contains("body: NUL byte in body text"), "{message}");
    assert!(message.contains("Issue/"), "the record is named: {message}");
    assert!(
        message.contains("description") && message.contains("acceptance"),
        "{message}"
    );

    // The store stays usable after the refusal: a later create succeeds and
    // the refused one is absent.
    let run = run_as(&f, &cwd, &["--json", "create", "after"], "ada");
    run.ok();
    let run = run_as(&f, &cwd, &["--json", "list"], "ada");
    run.ok();
    let listed = run.json()["data"].as_array().expect("array").clone();
    let titles: Vec<&str> = listed
        .iter()
        .map(|issue| issue["title"].as_str().expect("title"))
        .collect();
    assert_eq!(titles, vec!["after"]);
}

// --- ADR 0023: escaped marker lines through the commands ----------------
//
// Every write of a body property escapes a `## <body name>` line with one
// leading space, the stored text is what `show` and `export` return (one-way),
// and writing that stored text back leaves it unchanged (idempotent).

/// The stored text of `"## Acceptance criteria\nbody"` after the escape.
const ESCAPED_ACCEPTANCE: &str = " ## Acceptance criteria\nbody";

/// The JSONL rows `rbd export` prints, parsed.
fn export_rows(f: &Fixture, cwd: &Path) -> Vec<serde_json::Value> {
    let run = run_as(f, cwd, &["export"], "ada");
    run.ok();
    run.stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("an export jsonl line"))
        .collect()
}

#[test]
fn create_escapes_a_marker_heading() {
    let (f, cwd) = store("create-marker");
    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "create",
            "markers",
            "--description",
            "## Acceptance criteria\nbody",
            "--acceptance",
            "acc",
        ],
        "ada",
    );
    run.ok();
    let id = run.json()["data"]["id"].as_str().expect("id").to_string();

    let shown = common::show(&f, &cwd, &id);
    assert_eq!(shown["description"], ESCAPED_ACCEPTANCE, "{shown}");
    assert_eq!(shown["acceptance"], "acc", "{shown}");

    // `export` returns the stored text too: no reader undoes the space.
    let rows = export_rows(&f, &cwd);
    let issue = rows
        .iter()
        .find(|row| row["kind"] == "issue" && row["id"] == id.as_str())
        .unwrap_or_else(|| panic!("the issue's export row: {rows:?}"));
    assert_eq!(issue["description"], ESCAPED_ACCEPTANCE, "{issue}");
    assert_eq!(issue["acceptance_criteria"], "acc", "{issue}");
}

#[test]
fn escape_is_idempotent_through_show_and_update() {
    let (f, cwd) = store("escape-idempotent");
    let issue = create_issue(&f, &cwd, "idempotent", "ada");
    let run = run_as(
        &f,
        &cwd,
        &[
            "update",
            &issue,
            "--description",
            "## Acceptance criteria\nbody",
        ],
        "ada",
    );
    run.ok();
    let shown = common::show(&f, &cwd, &issue);
    assert_eq!(shown["description"], ESCAPED_ACCEPTANCE, "{shown}");

    // Writing the stored text straight back changes nothing: no second space.
    let run = run_as(
        &f,
        &cwd,
        &["update", &issue, "--description", ESCAPED_ACCEPTANCE],
        "ada",
    );
    run.ok();
    let again = common::show(&f, &cwd, &issue);
    assert_eq!(again["description"], ESCAPED_ACCEPTANCE, "{again}");
}

#[test]
fn crlf_text_keeps_its_endings_and_gets_one_space() {
    let (f, cwd) = store("crlf-marker");
    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "create",
            "crlf",
            "--description",
            "a\r\n## notes\r\nb",
        ],
        "ada",
    );
    run.ok();
    let id = run.json()["data"]["id"].as_str().expect("id").to_string();

    let shown = common::show(&f, &cwd, &id);
    assert_eq!(shown["description"], "a\r\n ## notes\r\nb", "{shown}");
}

#[test]
fn update_comment_and_remember_escape_marker_lines() {
    let (f, cwd) = store("escape-others");
    let issue = create_issue(&f, &cwd, "target", "ada");

    // `rbd update --notes`.
    let run = run_as(
        &f,
        &cwd,
        &["update", &issue, "--notes", "## notes\nrow"],
        "ada",
    );
    run.ok();
    let shown = common::show(&f, &cwd, &issue);
    assert_eq!(shown["notes"], " ## notes\nrow", "{shown}");

    // `rbd comment add` (a comment's whole text is its description).
    let run = run_as(
        &f,
        &cwd,
        &["comment", "add", &issue, "## Notes\nrow"],
        "ada",
    );
    run.ok();
    let comments = ok_json(&f, &cwd, &["comment", "list", &issue]);
    let comment = comments["data"]
        .as_array()
        .and_then(|rows| rows.last())
        .unwrap_or_else(|| panic!("a comment row: {comments}"));
    assert_eq!(comment["text"], " ## Notes\nrow", "{comment}");

    // `rbd remember` (a memory's whole text is its description).
    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "remember",
            "## description\nrow",
            "--key",
            "marker-memory",
        ],
        "ada",
    );
    run.ok();
    let recalled = ok_json(&f, &cwd, &["recall", "marker-memory"]);
    assert_eq!(
        recalled["data"]["text"], " ## description\nrow",
        "{recalled}"
    );
}

#[test]
fn mol_pour_escapes_a_substituted_marker_heading() {
    let (f, cwd) = store("mol-pour-marker");
    // The formula's step description carries a marker heading as its first
    // line, and the variable substitution fills the second.
    // The TOML basic string's `\n` is the newline after the marker heading,
    // and `{{who}}` is the variable the pour substitutes.
    const FORMULA: &str = concat!(
        "formula = \"marker\"\n",
        "version = 2\n",
        "\n",
        "[vars.who]\n",
        "required = true\n",
        "\n",
        "[[steps]]\n",
        "id = \"a\"\n",
        "title = \"A\"\n",
        "description = \"## Acceptance criteria\\n{{who}} says\"\n",
    );
    f.write("formulas/marker.formula.toml", FORMULA)
        .expect("write the formula");
    let file = f.path("formulas/marker.formula.toml");
    let file = file.to_str().expect("the formula path is UTF-8");

    let poured = ok_json(
        &f,
        &cwd,
        &["mol", "pour", "marker", "--file", file, "--var", "who=ada"],
    );
    let step_id = poured["data"]["steps"]
        .as_array()
        .and_then(|steps| steps.first())
        .and_then(|step| step["id"].as_str())
        .expect("the first step's id")
        .to_string();

    let shown = common::show(&f, &cwd, &step_id);
    assert_eq!(
        shown["description"], " ## Acceptance criteria\nada says",
        "{shown}"
    );
}

/// A marker line that arrives through a `--var` value is escaped too: the pour
/// substitutes the variables first and escapes the substituted description (in
/// `create_note`), so the escape sees a heading the formula itself never had.
#[test]
fn mol_pour_escapes_a_marker_heading_from_a_variable_value() {
    let (f, cwd) = store("mol-pour-var-marker");
    const FORMULA: &str = concat!(
        "formula = \"var-marker\"\n",
        "version = 2\n",
        "\n",
        "[vars.who]\n",
        "required = true\n",
        "\n",
        "[[steps]]\n",
        "id = \"a\"\n",
        "title = \"A\"\n",
        "description = \"{{who}} says\"\n",
    );
    f.write("formulas/var-marker.formula.toml", FORMULA)
        .expect("write the formula");
    let file = f.path("formulas/var-marker.formula.toml");
    let file = file.to_str().expect("the formula path is UTF-8");

    let poured = ok_json(
        &f,
        &cwd,
        &[
            "mol",
            "pour",
            "var-marker",
            "--file",
            file,
            "--var",
            "who=## Acceptance criteria\nada",
        ],
    );
    let step_id = poured["data"]["steps"]
        .as_array()
        .and_then(|steps| steps.first())
        .and_then(|step| step["id"].as_str())
        .expect("the first step's id")
        .to_string();

    let shown = common::show(&f, &cwd, &step_id);
    assert_eq!(
        shown["description"], " ## Acceptance criteria\nada says",
        "{shown}"
    );
}

#[test]
fn update_escapes_design_and_acceptance_markers() {
    let (f, cwd) = store("update-design-acceptance");
    let issue = create_issue(&f, &cwd, "body sections", "ada");
    let run = run_as(
        &f,
        &cwd,
        &[
            "update",
            &issue,
            "--design",
            "## Design decisions\nd",
            "--acceptance",
            "## Acceptance criteria\na",
        ],
        "ada",
    );
    run.ok();
    let shown = common::show(&f, &cwd, &issue);
    assert_eq!(shown["design"], " ## Design decisions\nd", "{shown}");
    assert_eq!(shown["acceptance"], " ## Acceptance criteria\na", "{shown}");
}
