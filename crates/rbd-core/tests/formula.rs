//! Formula file parsing, the strict-subset validation matrix and `resolve`
//! (spec: molecules-and-formulas, "Formula files" and "Pour -> Variables").

use std::fs;
use std::path::Path;

use rbd_core::{parse_formula, resolve, validate_formula_name, Error, Formula, GateSpec};

/// A minimal valid formula: one required variable, two steps (`b` needs `a`),
/// a human gate on `b`.
fn demo() -> String {
    r#"
formula = "demo"
description = "Demo: {{topic}}"

[vars.topic]
description = "The topic"
required = true

[[steps]]
id = "a"
title = "Step A"

[[steps]]
id = "b"
title = "Step B: {{topic}}"
needs = ["a"]

[steps.gate]
type = "human"
"#
    .to_string()
}

fn validation_error(name: &str, text: &str) -> Error {
    let err = parse_formula(name, text).expect_err("expected a validation error");
    assert_eq!(err.exit_code(), 6, "expected exit 6, got {err:?}");
    err
}

fn assert_rejected(text: &str, needle: &str) {
    let err = validation_error("demo", text);
    assert!(
        err.message().contains(needle),
        "message {:?} should name {needle:?}",
        err.message()
    );
}

#[test]
fn parse_accepts_the_superpowers_formula() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/formulas/superpowers-workflow.formula.toml");
    let text = fs::read_to_string(path).expect("read the fixture");
    let formula = parse_formula("superpowers-workflow", &text).expect("parse the fixture");
    assert_eq!(formula.name, "superpowers-workflow");
    assert_eq!(formula.version, Some("3".to_string()));
    let ids: Vec<&str> = formula.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "explore",
            "conversation",
            "playback",
            "design-approved",
            "write-spec",
            "spec-review",
            "spec-approved",
            "implement",
            "wrap-up",
            "verify",
            "smoke-test-approved",
            "finish",
        ]
    );
    let gated: Vec<&str> = formula
        .steps
        .iter()
        .filter(|s| s.gate.is_some())
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(
        gated,
        ["design-approved", "spec-approved", "smoke-test-approved"]
    );
    assert_eq!(
        formula.steps[3].gate,
        Some(GateSpec {
            type_: "human".to_string(),
            timeout: None,
            await_id: None,
        })
    );
    let topic = formula.vars.get("topic").expect("topic var");
    assert!(topic.required);
    assert_eq!(
        topic.description.as_deref(),
        Some("The feature/topic being brainstormed")
    );
}

#[test]
fn parse_accepts_a_minimal_formula() {
    let formula: Formula = parse_formula("demo", &demo()).expect("parse demo");
    assert_eq!(formula.steps.len(), 2);
    assert_eq!(formula.description.as_deref(), Some("Demo: {{topic}}"));
    assert_eq!(formula.version, None);
    assert_eq!(formula.steps[1].needs, ["a"]);
}

#[test]
fn parse_rejects_an_unknown_top_level_key() {
    let text = demo().replace("formula = \"demo\"\n", "formula = \"demo\"\nbogus = 1\n");
    assert_rejected(&text, "bogus");
}

#[test]
fn parse_rejects_an_unknown_var_key() {
    let text = demo().replace("[vars.topic]\n", "[vars.topic]\nbogus = true\n");
    assert_rejected(&text, "bogus");
}

#[test]
fn parse_rejects_an_unknown_step_key() {
    let text = demo().replace("title = \"Step A\"\n", "title = \"Step A\"\nbogus = 1\n");
    let err = validation_error("demo", &text);
    assert!(
        err.message().contains("bogus") && err.message().contains("\"a\""),
        "message {:?} should name the key and the step id",
        err.message()
    );
}

#[test]
fn parse_rejects_an_unknown_gate_key() {
    let text = demo().replace(
        "[steps.gate]\ntype = \"human\"\n",
        "[steps.gate]\ntype = \"human\"\nbogus = 1\n",
    );
    let err = validation_error("demo", &text);
    assert!(
        err.message().contains("bogus") && err.message().contains("\"b\""),
        "message {:?} should name the key and the step id",
        err.message()
    );
}

#[test]
fn parse_rejects_a_blank_step_title() {
    let text = demo().replace("title = \"Step A\"", "title = \"   \"");
    let err = validation_error("demo", &text);
    assert!(
        err.message().contains("title must not be empty") && err.message().contains("\"a\""),
        "message {:?} should name the step and the blank title",
        err.message()
    );
}

#[test]
fn parse_rejects_a_non_workflow_type() {
    let text = demo().replace(
        "formula = \"demo\"\n",
        "formula = \"demo\"\ntype = \"tutorial\"\n",
    );
    assert_rejected(&text, "tutorial");
}

/// A one-step formula whose step `a` carries the given `[steps.gate]` body.
/// Both `t` and `run` are declared variables, so a `{{var}}` inside a gate
/// would substitute if gate keys were not literals.
fn gated(gate: &str) -> String {
    format!(
        r#"
formula = "demo"

[vars.t]
default = "30m"

[vars.run]
default = "1700000"

[[steps]]
id = "a"
title = "A"

[steps.gate]
{gate}
"#
    )
}

#[test]
fn formula_gate_types_are_validated_by_the_shared_rules() {
    // A timer gate needs its timeout; the refusal names the step.
    let err = validation_error("demo", &gated("type = \"timer\""));
    assert!(
        err.message().contains("\"a\""),
        "message {:?} should name the step id",
        err.message()
    );
    let formula =
        parse_formula("demo", &gated("type = \"timer\"\ntimeout = \"30m\"")).expect("timer gate");
    assert_eq!(
        formula.steps[0].gate,
        Some(GateSpec {
            type_: "timer".to_string(),
            timeout: Some("30m".to_string()),
            await_id: None,
        })
    );
    // A gh:run gate needs its await_id; the refusal names the step.
    let err = validation_error("demo", &gated("type = \"gh:run\""));
    assert!(
        err.message().contains("\"a\""),
        "message {:?} should name the step id",
        err.message()
    );
    let formula = parse_formula("demo", &gated("type = \"gh:run\"\nawait_id = \"1700000\""))
        .expect("gh:run gate");
    assert_eq!(
        formula.steps[0].gate,
        Some(GateSpec {
            type_: "gh:run".to_string(),
            timeout: None,
            await_id: Some("1700000".to_string()),
        })
    );
    // A human gate takes no timeout.
    let err = validation_error("demo", &gated("type = \"human\"\ntimeout = \"30m\""));
    assert!(
        err.message().contains("\"a\""),
        "message {:?} should name the step id",
        err.message()
    );
    // An unknown gate type is refused through the same validator.
    // An unknown gate type is refused through the same validator, which names
    // both the step and the type.
    let err = validation_error("demo", &gated("type = \"gh:merge\""));
    assert!(
        err.message().contains("gh:merge") && err.message().contains("\"a\""),
        "message {:?} should name the step id and gh:merge",
        err.message()
    );
    // A bad duration names the step.
    let err = validation_error("demo", &gated("type = \"timer\"\ntimeout = \"1h1h\""));
    assert!(
        err.message().contains("\"a\""),
        "message {:?} should name the step id",
        err.message()
    );
}

#[test]
fn formula_gate_keys_are_literals() {
    // `{{t}}` in `timeout` is not substituted: the duration grammar refuses
    // the braces, naming the step.
    let err = validation_error("demo", &gated("type = \"timer\"\ntimeout = \"{{t}}\""));
    assert!(
        err.message().contains("\"a\""),
        "message {:?} should name the step id",
        err.message()
    );
    // `{{run}}` in `await_id` is kept as the literal text it is.
    let formula = parse_formula("demo", &gated("type = \"gh:run\"\nawait_id = \"{{run}}\""))
        .expect("await_id is a literal");
    assert_eq!(
        formula.steps[0].gate,
        Some(GateSpec {
            type_: "gh:run".to_string(),
            timeout: None,
            await_id: Some("{{run}}".to_string()),
        })
    );
}

#[test]
fn formula_gate_unknown_key_still_exit_6() {
    let err = validation_error(
        "demo",
        &gated("type = \"gh:run\"\nawait_id = \"1\"\nrepo = \"x\""),
    );
    assert!(
        err.message().contains("repo") && err.message().contains("\"a\""),
        "message {:?} should name the key and the step id",
        err.message()
    );
}

#[test]
fn parse_rejects_a_duplicate_step_id() {
    let text = demo().replace("id = \"b\"", "id = \"a\"");
    // Every message carries the word "formula", so assert the duplicate text
    // itself, not a letter that any message satisfies.
    let err = validation_error("demo", &text);
    assert!(
        err.message().contains("duplicate step id \"a\""),
        "message {:?} should refuse the duplicate step id",
        err.message()
    );
}

#[test]
fn parse_rejects_a_need_of_an_unknown_step() {
    let text = demo().replace("needs = [\"a\"]", "needs = [\"ghost\"]");
    assert_rejected(&text, "ghost");
}

#[test]
fn parse_rejects_a_self_need() {
    let text = demo().replace("needs = [\"a\"]", "needs = [\"b\"]");
    assert_rejected(&text, "b");
}

#[test]
fn parse_rejects_a_two_step_cycle() {
    let text = demo().replace(
        "id = \"a\"\ntitle = \"Step A\"\n",
        "id = \"a\"\ntitle = \"Step A\"\nneeds = [\"b\"]\n",
    );
    let err = validation_error("demo", &text);
    assert!(
        err.message().contains("needs cycle: a -> b"),
        "message {:?} should name the cycle in order",
        err.message()
    );
}

#[test]
fn parse_rejects_a_three_step_cycle() {
    let text = r#"
formula = "demo"

[[steps]]
id = "a"
title = "A"
needs = ["c"]

[[steps]]
id = "b"
title = "B"
needs = ["a"]

[[steps]]
id = "c"
title = "C"
needs = ["b"]
"#;
    let err = validation_error("demo", text);
    let message = err.message();
    assert!(
        message.contains("a") && message.contains("b") && message.contains("c"),
        "message {message:?} should name the cycle"
    );
}

#[test]
fn parse_rejects_a_molecule_step_type() {
    let text = demo().replace(
        "title = \"Step A\"\n",
        "title = \"Step A\"\ntype = \"molecule\"\n",
    );
    assert_rejected(&text, "molecule");
}

#[test]
fn parse_rejects_a_formula_label_with_the_step_prefix() {
    let text = demo().replace(
        "title = \"Step A\"\n",
        "title = \"Step A\"\nlabels = [\"step:custom\"]\n",
    );
    assert_rejected(&text, "step:custom");
}

#[test]
fn parse_rejects_priority_5() {
    let text = demo().replace("title = \"Step A\"\n", "title = \"Step A\"\npriority = 5\n");
    assert_rejected(&text, "5");
}

#[test]
fn parse_rejects_an_unknown_var_interpolation() {
    let text = demo().replace("title = \"Step A\"", "title = \"Step {{missing}}\"");
    assert_rejected(&text, "missing");
}

#[test]
fn parse_rejects_a_step_id_with_uppercase_or_colon() {
    for bad in ["StepA", "a:b"] {
        let text = demo().replace("id = \"a\"", &format!("id = \"{bad}\""));
        let err = validation_error("demo", &text);
        assert!(
            err.message().contains(bad),
            "message {:?} should name {bad:?}",
            err.message()
        );
    }
}

#[test]
fn parse_rejects_an_empty_steps_array() {
    let text = r#"
formula = "demo"
steps = []
"#;
    assert_rejected(text, "steps");
}

#[test]
fn parse_rejects_a_formula_name_mismatch() {
    let text = demo().replace("formula = \"demo\"", "formula = \"other\"");
    assert_rejected(&text, "other");
}

#[test]
fn parse_accepts_a_forward_need() {
    let text = r#"
formula = "demo"

[[steps]]
id = "a"
title = "A"
needs = ["b"]

[[steps]]
id = "b"
title = "B"
"#;
    let formula = parse_formula("demo", text).expect("forward need is valid");
    assert_eq!(formula.steps[0].needs, ["b"]);
}

#[test]
fn parse_accepts_a_string_version() {
    let text = demo().replace(
        "formula = \"demo\"\n",
        "formula = \"demo\"\nversion = \"3\"\n",
    );
    let formula = parse_formula("demo", &text).expect("string version is valid");
    assert_eq!(formula.version, Some("3".to_string()));
    assert_eq!(formula.description.as_deref(), Some("Demo: {{topic}}"));

    let bare = r#"
formula = "demo"

[[steps]]
id = "a"
title = "A"
"#;
    let formula = parse_formula("demo", bare).expect("no description is valid");
    assert_eq!(formula.description, None);
    assert_eq!(formula.version, None);
}

#[test]
fn parse_keeps_a_title_with_a_newline_and_non_ascii() {
    let text = r#"
formula = "demo"
description = "Line one\nLigne deux — é {{topic}}"

[vars.topic]

[[steps]]
id = "a"
title = """First line
Ünïcødé title {{topic}}"""
"#;
    let formula = parse_formula("demo", text).expect("newline and non-ASCII are kept");
    assert_eq!(
        formula.description.as_deref(),
        Some("Line one\nLigne deux — é {{topic}}")
    );
    assert_eq!(
        formula.steps[0].title,
        "First line\nÜnïcødé title {{topic}}"
    );

    // `resolve` keeps both the newline and the non-ASCII text, and substitutes
    // the variable beside them.
    let resolved = resolve(&formula, &[("topic".to_string(), "日本語".to_string())])
        .expect("resolve the unicode formula");
    assert_eq!(
        resolved.description.as_deref(),
        Some("Line one\nLigne deux — é 日本語")
    );
    assert_eq!(resolved.steps[0].title, "First line\nÜnïcødé title 日本語");
}

#[test]
fn resolve_substitutes_once_without_re_expansion() {
    let text = r#"
formula = "demo"

[vars.topic]
required = true

[[steps]]
id = "conversation"
title = "Draw out intent: {{topic}}"
"#;
    let formula = parse_formula("demo", text).expect("parse");
    let resolved = resolve(
        &formula,
        &[("topic".to_string(), "a=b {{topic}}".to_string())],
    )
    .expect("resolve");
    assert_eq!(resolved.steps[0].title, "Draw out intent: a=b {{topic}}");
}

#[test]
fn resolve_applies_defaults_and_treats_an_unset_optional_var_as_empty() {
    let text = r#"
formula = "demo"
description = "[{{mode}}][{{optional}}]"

[vars.mode]
default = "fast"

[vars.optional]

[[steps]]
id = "a"
title = "A {{mode}} {{optional}}"
"#;
    let formula = parse_formula("demo", text).expect("parse");
    let resolved = resolve(&formula, &[]).expect("resolve");
    assert_eq!(resolved.description.as_deref(), Some("[fast][]"));
    assert_eq!(resolved.steps[0].title, "A fast ");
    assert_eq!(resolved.steps[0].type_, "task");
    assert_eq!(resolved.steps[0].priority, 2);
    assert_eq!(resolved.steps[0].key, "a");
    assert_eq!(resolved.steps[0].needs, Vec::<String>::new());

    let overridden = resolve(
        &formula,
        &[
            ("mode".to_string(), "slow".to_string()),
            ("optional".to_string(), "yes".to_string()),
        ],
    )
    .expect("resolve with given values");
    assert_eq!(overridden.description.as_deref(), Some("[slow][yes]"));
}

#[test]
fn resolve_rejects_a_missing_required_var() {
    let formula = parse_formula("demo", &demo()).expect("parse");
    let err = resolve(&formula, &[]).expect_err("missing required var");
    assert_eq!(err.exit_code(), 6);
    assert!(err.message().contains("topic"), "{:?}", err.message());
}

#[test]
fn resolve_rejects_a_second_value_for_one_key() {
    let formula = parse_formula("demo", &demo()).expect("parse");
    let err = resolve(
        &formula,
        &[
            ("topic".to_string(), "one".to_string()),
            ("topic".to_string(), "two".to_string()),
        ],
    )
    .expect_err("duplicate given key");
    assert_eq!(err.exit_code(), 2);
    assert!(err.message().contains("topic"), "{:?}", err.message());
}

#[test]
fn resolve_rejects_a_var_the_formula_does_not_declare() {
    let formula = parse_formula("demo", &demo()).expect("parse");
    let err = resolve(
        &formula,
        &[
            ("topic".to_string(), "x".to_string()),
            ("extra".to_string(), "y".to_string()),
        ],
    )
    .expect_err("undeclared var");
    assert_eq!(err.exit_code(), 6);
    assert!(err.message().contains("extra"), "{:?}", err.message());
}

#[test]
fn resolve_rejects_an_explicitly_empty_required_value() {
    let formula = parse_formula("demo", &demo()).expect("parse");
    let err = resolve(&formula, &[("topic".to_string(), String::new())])
        .expect_err("explicitly empty required value");
    assert_eq!(err.exit_code(), 6);
    assert!(err.message().contains("topic"), "{:?}", err.message());
}

/// The formula name rules: the name is joined onto each search directory as
/// `<dir>/<name>.formula.toml`, so only a plain file base is allowed and
/// anything else is exit 2 (`usage`) before a directory is read.
#[test]
fn validate_formula_name_accepts_plain_names_and_refuses_the_rest() {
    for name in ["superpowers-workflow", "demo.v2", "a_b-1", "A1", "x"] {
        validate_formula_name(name)
            .unwrap_or_else(|err| panic!("{name:?} should be accepted, got {err:?}"));
    }
    for name in [
        "", "../x", "a/b", r"a\b", ".", "..", "a b", "x\n", "é", "x\0",
    ] {
        let err = validate_formula_name(name)
            .expect_err(&format!("{name:?} should be refused as a formula name"));
        assert_eq!(err.exit_code(), 2, "{name:?} should be exit 2, got {err:?}");
        assert_eq!(err.code(), "usage", "{name:?}: {err:?}");
        assert!(
            err.message().contains("formula name"),
            "{name:?}: message {:?} should name the formula name",
            err.message()
        );
    }
}
