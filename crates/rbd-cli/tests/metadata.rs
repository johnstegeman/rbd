//! CLI integration tests for issue and gate metadata (rbd-wcly): the
//! `--set-metadata K=V` and `--remove-metadata K` flags on `create` and
//! `update`, the gate-id and wisp-id routing in `update`, and the flat
//! `metadata` object `show` carries.

mod common;

use std::path::{Path, PathBuf};

use common::{
    create_issue, create_with_metadata, gate_list, ok_json, run_as, show, Fixture, ACTOR_A,
};
use serde_json::json;

/// A fresh store at `ws` (prefix `rbd`), initialised as `ada`.
fn store(tag: &str) -> (Fixture, PathBuf) {
    let f = Fixture::new(tag).expect("fixture");
    f.mkdir("ws").expect("mkdir ws");
    let cwd = f.path("ws");
    run_as(&f, &cwd, &["init", "--local", "--prefix", "rbd"], "ada").ok();
    (f, cwd)
}

/// `rbd --json gate add <issue>` and return the gate id.
fn add_gate(f: &Fixture, cwd: &Path, issue: &str) -> String {
    let gate = ok_json(f, cwd, &["gate", "add", issue, "--reason", "Owner review"]);
    gate["data"]["id"].as_str().expect("gate id").to_string()
}

#[test]
fn create_and_update_set_metadata() {
    let (f, cwd) = store("metadata-create-update");
    let id = create_with_metadata(
        &f,
        &cwd,
        "Costly",
        &[
            "--set-metadata",
            "cost.total=0.12",
            "--set-metadata",
            "other=1",
        ],
        ACTOR_A,
    );
    let shown = show(&f, &cwd, &id);
    assert_eq!(
        shown["metadata"],
        json!({"cost.total": "0.12", "other": "1"}),
        "{shown}"
    );

    let updated = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "update",
            &id,
            "--set-metadata",
            "cost.total=0.13",
            "--remove-metadata",
            "other",
        ],
        "ada",
    );
    updated.ok();
    let shown = show(&f, &cwd, &id);
    assert_eq!(
        shown["metadata"],
        json!({"cost.total": "0.13"}),
        "the removed key is absent and the set key changed: {shown}"
    );
}

#[test]
fn set_metadata_splits_at_the_first_equals() {
    let (f, cwd) = store("metadata-split");
    let id = create_with_metadata(&f, &cwd, "Equals", &["--set-metadata", "k=a=b"], ACTOR_A);
    let shown = show(&f, &cwd, &id);
    assert_eq!(shown["metadata"], json!({"k": "a=b"}), "{shown}");
}

#[test]
fn set_metadata_without_equals_is_exit_2() {
    let (f, cwd) = store("metadata-no-equals");
    let run = run_as(
        &f,
        &cwd,
        &["--json", "create", "Broken", "--set-metadata", "novalue"],
        "ada",
    );
    run.failed(2);
    let value = run.json();
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["code"], "usage", "{value}");
    assert_eq!(
        value["error"]["message"], "--set-metadata needs K=V",
        "{value}"
    );
}

#[test]
fn create_takes_no_remove_metadata_flag() {
    let (f, cwd) = store("metadata-create-remove");
    let run = run_as(
        &f,
        &cwd,
        &["--json", "create", "Refused", "--remove-metadata", "k"],
        "ada",
    );
    run.failed(2);
    let value = run.json();
    assert_eq!(value["error"]["code"], "usage", "{value}");
}

#[test]
fn empty_value_is_allowed() {
    let (f, cwd) = store("metadata-empty-value");
    let id = create_with_metadata(&f, &cwd, "Empty", &["--set-metadata", "k="], ACTOR_A);
    let shown = show(&f, &cwd, &id);
    assert_eq!(shown["metadata"], json!({"k": ""}), "{shown}");
}

#[test]
fn limits_are_bytes_not_characters() {
    let (f, cwd) = store("metadata-bytes");
    // `é` is two UTF-8 bytes: 512 of them are 1,024 bytes and accepted.
    let at_limit = format!("k={}", "é".repeat(512));
    let id = create_with_metadata(
        &f,
        &cwd,
        "At the limit",
        &["--set-metadata", &at_limit],
        ACTOR_A,
    );
    let shown = show(&f, &cwd, &id);
    assert_eq!(
        shown["metadata"]["k"].as_str().map(str::len),
        Some(1024),
        "{shown}"
    );

    // One more byte is 1,025 bytes: the limit counts bytes, not characters.
    let over_limit = format!("k={}a", "é".repeat(512));
    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "create",
            "Over the limit",
            "--set-metadata",
            &over_limit,
        ],
        "ada",
    );
    run.failed(6);
    let value = run.json();
    assert_eq!(value["error"]["code"], "validation", "{value}");
}

#[test]
fn set_and_remove_of_one_key_in_a_call_is_exit_2() {
    let (f, cwd) = store("metadata-set-and-remove");
    let id = create_issue(&f, &cwd, "Both", "ada");
    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "update",
            &id,
            "--set-metadata",
            "same.key=v",
            "--remove-metadata",
            "same.key",
        ],
        "ada",
    );
    run.failed(2);
    let value = run.json();
    assert_eq!(value["error"]["code"], "usage", "{value}");
    assert!(
        value["error"]["message"]
            .as_str()
            .expect("message")
            .contains("both set and removed"),
        "the message names the clash: {value}"
    );
    assert!(show(&f, &cwd, &id)["metadata"].is_object());
    assert_eq!(
        show(&f, &cwd, &id)["metadata"],
        json!({}),
        "nothing was written"
    );
}

#[test]
fn removing_an_absent_key_is_a_noop() {
    let (f, cwd) = store("metadata-remove-absent");
    let id = create_issue(&f, &cwd, "Absent", "ada");
    let before = show(&f, &cwd, &id);
    let run = run_as(
        &f,
        &cwd,
        &["update", &id, "--remove-metadata", "absent.key"],
        "ada",
    );
    run.ok();
    let after = show(&f, &cwd, &id);
    assert_eq!(
        after["updated_at"], before["updated_at"],
        "removing an absent key does not move updated_at"
    );
    assert_eq!(after["metadata"], json!({}), "{after}");
}

#[test]
fn update_on_a_gate_id_touches_metadata_only() {
    let (f, cwd) = store("metadata-gate");
    let issue = create_issue(&f, &cwd, "Gated", "ada");
    let gate_id = add_gate(&f, &cwd, &issue);

    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "update",
            &gate_id,
            "--set-metadata",
            "review.verdict=done",
        ],
        "ada",
    );
    run.ok();
    let value = run.json();
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["data"]["id"], json!(gate_id), "{value}");
    assert_eq!(value["data"]["state"], json!("pending"), "{value}");
    assert_eq!(
        value["data"]["metadata"],
        json!({"review.verdict": "done"}),
        "{value}"
    );

    // The gate row is now visible through `gate list`, metadata included.
    let gates = gate_list(&f, &cwd, &[]);
    assert_eq!(gates[0]["id"], json!(gate_id), "{gates:?}");
    assert_eq!(
        gates[0]["metadata"],
        json!({"review.verdict": "done"}),
        "{gates:?}"
    );

    // `--remove-metadata` on a gate id works too.
    let removed = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "update",
            &gate_id,
            "--remove-metadata",
            "review.verdict",
        ],
        "ada",
    );
    removed.ok();
    assert_eq!(
        removed.json()["data"]["metadata"],
        json!({}),
        "the gate's metadata key is gone"
    );

    // Any other field on a gate id is a usage error naming the gate.
    let refused = run_as(
        &f,
        &cwd,
        &["--json", "update", &gate_id, "--title", "x"],
        "ada",
    );
    refused.failed(2);
    let body = refused.json();
    assert_eq!(body["error"]["code"], "usage", "{body}");
    assert_eq!(
        body["error"]["message"],
        json!(format!("gate {gate_id} takes metadata only")),
        "{body}"
    );

    // The text form says which gate was updated.
    let text = run_as(
        &f,
        &cwd,
        &["update", &gate_id, "--set-metadata", "review.verdict=done"],
        "ada",
    );
    text.ok();
    assert_eq!(text.stdout.trim(), format!("updated {gate_id}"));
}

#[test]
fn update_on_a_wisp_id_refuses_metadata() {
    let (f, cwd) = store("metadata-wisp");
    let created = run_as(&f, &cwd, &["wisp", "create", "Scratch"], "ada");
    created.ok();
    let wisp_id = created.stdout.trim().to_string();

    let run = run_as(
        &f,
        &cwd,
        &["--json", "update", &wisp_id, "--set-metadata", "k=v"],
        "ada",
    );
    run.failed(2);
    let value = run.json();
    assert_eq!(value["error"]["code"], "usage", "{value}");
    assert_eq!(
        value["error"]["message"],
        json!("wisps have no metadata"),
        "{value}"
    );

    let text = run_as(
        &f,
        &cwd,
        &["update", &wisp_id, "--set-metadata", "k=v"],
        "ada",
    );
    text.failed(2);
    assert_eq!(text.error_message(), "wisps have no metadata");
}

#[test]
fn show_carries_a_flat_metadata_object() {
    let (f, cwd) = store("metadata-show");
    let id = create_with_metadata(
        &f,
        &cwd,
        "Shown",
        &[
            "--label",
            "alpha",
            "--set-metadata",
            "cost.total=0.12",
            "--set-metadata",
            "review.verdict=done",
        ],
        ACTOR_A,
    );
    let run = run_as(&f, &cwd, &["--json", "show", &id], "ada");
    run.ok();
    let value = run.json();
    let metadata = &value["data"]["metadata"];
    assert_eq!(
        *metadata,
        json!({"cost.total": "0.12", "review.verdict": "done"}),
        "{value}"
    );
    assert!(metadata.get("cost").is_none(), "the map is flat: {value}");
    assert!(
        run.stdout
            .contains("\"labels\":[\"alpha\"],\"metadata\":{\"cost.total\":\"0.12\""),
        "metadata sits right after labels: {}",
        run.stdout
    );

    // An issue with no metadata still carries `{}` in the same position.
    let bare = create_issue(&f, &cwd, "Bare", "ada");
    let run = run_as(&f, &cwd, &["--json", "show", &bare], "ada");
    run.ok();
    let value = run.json();
    assert_eq!(value["data"]["metadata"], json!({}), "{value}");
    assert!(
        run.stdout.contains("\"labels\":[],\"metadata\":{}"),
        "the empty metadata object sits right after labels: {}",
        run.stdout
    );
}

#[test]
fn show_metadata_round_trips_a_yaml_quoted_value() {
    let (f, cwd) = store("metadata-show-yaml-quoted");
    // A colon-space, a double quote and a newline: written into the note's
    // YAML frontmatter and read back byte-exact.
    let value = "a: \"b\"\nc";
    let entry = format!("note.yaml={value}");
    let id = create_with_metadata(
        &f,
        &cwd,
        "Quoted",
        &["--set-metadata", entry.as_str()],
        ACTOR_A,
    );
    let shown = show(&f, &cwd, &id);
    assert_eq!(shown["metadata"], json!({"note.yaml": value}), "{shown}");
}

#[test]
fn metadata_only_update_is_allowed_on_a_closed_issue() {
    let (f, cwd) = store("metadata-closed-issue");
    let id = create_issue(&f, &cwd, "Closed and costly", "ada");
    run_as(&f, &cwd, &["close", &id, "--reason", "finished"], "ada").ok();
    let closed = show(&f, &cwd, &id);
    assert_eq!(closed["status"], "closed", "{closed}");
    let closed_at = closed["closed_at"].clone();
    let close_reason = closed["close_reason"].clone();

    // Setting metadata on a closed issue succeeds and leaves it closed.
    let run = run_as(
        &f,
        &cwd,
        &["--json", "update", &id, "--set-metadata", "cost.total=0.12"],
        "ada",
    );
    run.ok();
    let shown = show(&f, &cwd, &id);
    assert_eq!(shown["metadata"], json!({"cost.total": "0.12"}), "{shown}");
    assert_eq!(shown["status"], "closed", "{shown}");
    assert_eq!(shown["closed_at"], closed_at, "{shown}");
    assert_eq!(shown["close_reason"], close_reason, "{shown}");

    // Removing it on a closed issue succeeds too.
    run_as(
        &f,
        &cwd,
        &["--json", "update", &id, "--remove-metadata", "cost.total"],
        "ada",
    )
    .ok();
    let shown = show(&f, &cwd, &id);
    assert_eq!(shown["metadata"], json!({}), "{shown}");
    assert_eq!(shown["status"], "closed", "{shown}");
    assert_eq!(shown["closed_at"], closed_at, "{shown}");

    // A title on a closed issue is still a conflict.
    let run = run_as(
        &f,
        &cwd,
        &["--json", "update", &id, "--title", "Nope"],
        "ada",
    );
    run.failed(4);
    let value = run.json();
    assert_eq!(value["error"]["code"], "conflict", "{value}");
    assert_eq!(
        value["error"]["message"],
        json!(format!("issue {id} is closed; run `rbd reopen {id}` first")),
        "{value}"
    );

    // Metadata plus a title on a closed issue is a conflict and writes nothing.
    let run = run_as(
        &f,
        &cwd,
        &[
            "--json",
            "update",
            &id,
            "--title",
            "Nope",
            "--set-metadata",
            "cost.total=9.99",
        ],
        "ada",
    );
    run.failed(4);
    let value = run.json();
    assert_eq!(value["error"]["code"], "conflict", "{value}");
    let unchanged = show(&f, &cwd, &id);
    assert_eq!(unchanged["metadata"], json!({}), "{unchanged}");
    assert_eq!(unchanged["updated_at"], shown["updated_at"], "{unchanged}");

    // A no-op metadata call on a closed issue writes nothing: updated_at stays.
    run_as(
        &f,
        &cwd,
        &["--json", "update", &id, "--remove-metadata", "absent.key"],
        "ada",
    )
    .ok();
    let after_noop = show(&f, &cwd, &id);
    assert_eq!(
        after_noop["updated_at"], shown["updated_at"],
        "removing an absent key on a closed issue does not move updated_at"
    );
    assert_eq!(after_noop["status"], "closed", "{after_noop}");
}
