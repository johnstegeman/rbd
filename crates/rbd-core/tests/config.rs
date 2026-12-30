//! `config.yaml`: the strict flat YAML subset, defaults, unknown-key
//! preservation, the newer-schema error and the prefix helpers (D11, D12,
//! C1-C4, T4).

use std::path::{Path, PathBuf};

use rbd_core::{
    default_prefix, is_store, validate_prefix, Config, Error, CONFIG_FILE, DEFAULT_BRANCH,
    SCHEMA_VERSION,
};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rbd-config-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn validation(err: Error) -> String {
    match err {
        Error::Validation(message) => {
            assert_eq!(Error::Validation(String::new()).exit_code(), 6);
            message
        }
        other => panic!("expected Error::Validation, got {other:?}"),
    }
}

#[test]
fn renders_known_keys_in_order_and_round_trips() {
    let config = Config {
        schema_version: SCHEMA_VERSION,
        prefix: "rbd".to_string(),
        remote: String::new(),
        branch: DEFAULT_BRANCH.to_string(),
        unknown: Vec::new(),
    };
    let rendered = config.render();
    assert_eq!(
        rendered,
        "schema_version: 1\nprefix: rbd\nremote: \"\"\nbranch: rbd-data\n"
    );
    assert!(rendered.contains("remote: \"\"\n"));
    assert_eq!(Config::parse(&rendered).expect("parse rendered"), config);
}

#[test]
fn parse_allows_comments_blank_lines_and_crlf() {
    let config =
        Config::parse("schema_version: 1\r\nprefix: 'abc'\r\n# c\r\n\r\n").expect("parse crlf");
    assert_eq!(config.schema_version, 1);
    assert_eq!(config.prefix, "abc");
    assert_eq!(config.remote, "");
    assert_eq!(config.branch, "rbd-data");
}

#[test]
fn quotes_values_with_colon_or_hash_and_round_trips() {
    let config = Config {
        schema_version: 1,
        prefix: "rbd".to_string(),
        remote: "https://example.invalid/x.git".to_string(),
        branch: "rbd-data".to_string(),
        unknown: vec![("note".to_string(), "a:b # c".to_string())],
    };
    let rendered = config.render();
    assert!(
        rendered.contains("remote: \"https://example.invalid/x.git\"\n"),
        "remote with a colon is quoted: {rendered}"
    );
    assert!(
        rendered.contains("note: \"a:b # c\"\n"),
        "unknown value with colon and hash is quoted: {rendered}"
    );
    assert_eq!(Config::parse(&rendered).expect("parse rendered"), config);
}

#[test]
fn unknown_keys_are_preserved_on_rewrite() {
    let config =
        Config::parse("schema_version: 1\nprefix: rbd\nextra: keep\n").expect("parse with extra");
    assert_eq!(
        config.unknown,
        vec![("extra".to_string(), "keep".to_string())]
    );
    let rendered = config.render();
    assert!(rendered.contains("extra: keep\n"), "{rendered}");
    assert_eq!(
        rendered,
        "schema_version: 1\nprefix: rbd\nremote: \"\"\nbranch: rbd-data\nextra: keep\n"
    );
}

#[test]
fn unknown_keys_keep_input_order_after_the_known_keys() {
    let config = Config::parse("schema_version: 1\nfirst: 1\nprefix: rbd\nsecond: 2\n")
        .expect("parse unknown keys");
    assert_eq!(
        config.unknown,
        vec![
            ("first".to_string(), "1".to_string()),
            ("second".to_string(), "2".to_string()),
        ]
    );
    let rendered = config.render();
    let first = rendered.find("first: 1").expect("first rendered");
    let second = rendered.find("second: 2").expect("second rendered");
    let branch = rendered.find("branch:").expect("branch rendered");
    assert!(branch < first && first < second, "{rendered}");
}

#[test]
fn missing_required_keys_and_newer_schema_are_validation_errors() {
    validation(Config::parse("prefix: rbd\n").expect_err("missing schema_version"));
    validation(Config::parse("schema_version: 1\n").expect_err("missing prefix"));
    validation(
        Config::parse("schema_version: 2\nprefix: rbd\n").expect_err("newer schema_version"),
    );
    validation(
        Config::parse("schema_version: nope\nprefix: rbd\n").expect_err("non-numeric schema"),
    );
    validation(
        Config::parse("schema_version: 1\nprefix: rbd\nnot a key value line\n")
            .expect_err("malformed line"),
    );
    assert!(
        matches!(
            Config::parse("schema_version: 1\nprefix: UPPER\n"),
            Err(Error::Usage(_))
        ),
        "a bad prefix in config.yaml is exit 2"
    );
    validation(
        Config::parse("schema_version: 1\nprefix: rbd\n  sub: value\n").expect_err("indented line"),
    );
}

#[test]
fn a_value_that_looks_like_a_quoted_pair_round_trips() {
    for value in ["\"x\"", "'x'", "\"\"", "''"] {
        let config = Config {
            schema_version: 1,
            prefix: "rbd".to_string(),
            remote: String::new(),
            branch: "rbd-data".to_string(),
            unknown: vec![("note".to_string(), value.to_string())],
        };
        let rendered = config.render();
        assert_eq!(
            Config::parse(&rendered).expect("reparse quoted-pair value"),
            config,
            "value {value:?} rendered as {rendered:?}"
        );
    }
}

#[test]
fn remote_and_branch_defaults() {
    let config = Config::parse("schema_version: 1\nprefix: rbd\n").expect("parse minimal");
    assert_eq!(config.remote, "");
    assert_eq!(config.branch, "rbd-data");
}

#[test]
fn crlf_file_with_comments_and_hash_colon_values_parses_and_round_trips() {
    let clean = "# rbd store\r\n\
                 \r\n\
                 schema_version: 1\r\n\
                 prefix: 'rbd'\r\n\
                 remote: \"https://example.invalid/x.git\"\r\n\
                 branch: rbd-data\r\n\
                 note: \"a:b # c\"\r\n\
                 \r\n";
    let parsed = Config::parse(clean).expect("parse clean crlf file");
    assert_eq!(parsed.prefix, "rbd");
    assert_eq!(parsed.remote, "https://example.invalid/x.git");
    assert_eq!(
        parsed.unknown,
        vec![("note".to_string(), "a:b # c".to_string())]
    );
    let rendered = parsed.render();
    assert!(!rendered.contains('\r'), "render always uses LF");
    assert_eq!(Config::parse(&rendered).expect("reparse render"), parsed);
}

#[test]
fn double_quoted_escape_sequences_round_trip() {
    let config = Config {
        schema_version: 1,
        prefix: "rbd".to_string(),
        remote: "C:\\remotes\\x.git".to_string(),
        branch: "rbd-data".to_string(),
        unknown: vec![("note".to_string(), "a \"quoted\" value".to_string())],
    };
    let rendered = config.render();
    assert_eq!(
        Config::parse(&rendered).expect("reparse escaped"),
        config,
        "rendered: {rendered}"
    );
    let parsed = Config::parse("schema_version: 1\nprefix: rbd\nnote: \"a \\\"b\\\" \\\\ c\"\n")
        .expect("parse escapes");
    assert_eq!(
        parsed.unknown,
        vec![("note".to_string(), "a \"b\" \\ c".to_string())]
    );
}

#[test]
fn write_and_load_round_trip_and_is_store() {
    let dir = temp_dir("round-trip");
    assert!(!is_store(&dir), "an empty directory is not a store");
    assert!(
        !is_store(&dir.join("absent")),
        "a missing path is not a store"
    );

    let config = Config {
        schema_version: 1,
        prefix: "rbd".to_string(),
        remote: "ssh://git@example.invalid/x.git".to_string(),
        branch: "rbd-data".to_string(),
        unknown: vec![("extra".to_string(), "keep".to_string())],
    };
    config.write(&dir).expect("write config");
    assert!(is_store(&dir), "a directory with config.yaml is a store");
    assert_eq!(
        std::fs::read_to_string(dir.join("config.yaml")).expect("read config"),
        config.render()
    );
    assert_eq!(Config::load(&dir).expect("load config"), config);
    assert!(!is_store(&dir.join("config.yaml")), "a file is not a store");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_newer_schema_config_is_still_recognised_as_a_store() {
    let dir = temp_dir("newer-schema");
    std::fs::write(dir.join("config.yaml"), "schema_version: 2\nprefix: rbd\n")
        .expect("write newer schema");
    assert!(is_store(&dir), "config.yaml is present");
    validation(Config::load(&dir).expect_err("newer schema load fails"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn default_prefix_rule() {
    assert_eq!(
        default_prefix(Path::new("/work/RBD Project/.rbd")),
        "rbdproje"
    );
    assert_eq!(default_prefix(Path::new("/work/---/.rbd")), "rbd");
    assert_eq!(
        default_prefix(Path::new("/work/abcdefghij/.rbd")),
        "abcdefgh"
    );
    assert_eq!(default_prefix(Path::new(".rbd")), "rbd");
}

#[test]
fn validate_prefix_rule() {
    for ok in [
        "rbd",
        "a1234567890",
        "a-b",
        "pi-rex",
        "snow",
        "show",
        "gate-x",
        "foo-w-bar",
    ] {
        validate_prefix(ok).expect(ok);
    }
    for bad in [
        "", "UPPER", "a_b", "a b", "ab\n", "gate", "cmt", "w", "foo-w", "-a", "a-", "a--b",
    ] {
        match validate_prefix(bad) {
            Err(Error::Usage(message)) => assert!(message.contains("invalid prefix"), "{message}"),
            other => panic!("expected Error::Usage for {bad:?}, got {other:?}"),
        }
    }
    let long = "a".repeat(33);
    assert!(matches!(validate_prefix(&long), Err(Error::Usage(_))));
    assert_eq!(Error::Usage(String::new()).exit_code(), 2);
}

#[test]
fn default_prefix_falls_back_to_rbd_when_reserved() {
    assert_eq!(default_prefix(Path::new("/work/gate/.rbd")), "rbd");
    assert_eq!(default_prefix(Path::new("/work/cmt/.rbd")), "rbd");
    assert_eq!(default_prefix(Path::new("/work/w/.rbd")), "rbd");
    assert_eq!(default_prefix(Path::new("/work/snow/.rbd")), "snow");
}

#[test]
fn config_load_refuses_a_reserved_or_long_prefix_as_usage() {
    let dir = std::env::temp_dir().join(format!("rbd-config-prefix-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    for prefix in ["gate", "cmt", "w", "foo-w", &"a".repeat(33)] {
        let text = format!("schema_version: 1\nprefix: {prefix}\n");
        std::fs::write(dir.join(CONFIG_FILE), &text).expect("write");
        match Config::load(&dir) {
            Err(Error::Usage(message)) => {
                assert!(message.contains("config.yaml: invalid prefix"), "{message}");
            }
            other => panic!("expected Error::Usage for {prefix:?}, got {other:?}"),
        }
    }
    std::fs::write(dir.join(CONFIG_FILE), "schema_version: 1\nprefix: pi-rex\n").expect("write");
    assert_eq!(Config::load(&dir).expect("dashed prefix").prefix, "pi-rex");
    let _ = std::fs::remove_dir_all(&dir);
}
