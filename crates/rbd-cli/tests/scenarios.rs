//! The store-resolution scenario table (`docs/design/store-resolution-tests.md`,
//! section 6): E1-E15, W1-W13, J1-J8, R1-R8, O1, C1-C3 and T1, driven from one
//! list.

mod common;

use common::*;

const WHERE_JSON: &[&str] = &["where", "--json"];
const WHERE_TEXT: &[&str] = &["where"];

fn a_with_store(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.store("A/.rbd")?;
    f.mkdir("A/.rbd/data/Issue")
}

fn a_store_broken_sub(f: &Fixture) -> Result<(), String> {
    a_with_store(f)?;
    f.mkdir("A/sub/.rbd")
}

fn a_store_link(f: &Fixture) -> Result<(), String> {
    a_with_store(f)?;
    f.symlink_dir(&f.path("A/sub"), &f.path("link"))
}

fn a_store_hostile(f: &Fixture) -> Result<(), String> {
    a_with_store(f)?;
    let hostile = f.path("hostile.git");
    let hostile_str = hostile
        .to_str()
        .ok_or_else(|| "non-UTF-8 hostile path".to_string())?;
    f.git(&f.root, &["init", "-q", "--bare", hostile_str])?;
    f.write("hostile.gitconfig", "[core]\n\tbare = true\n")
}

fn home_store_and_proj(f: &Fixture) -> Result<(), String> {
    f.store("h/.rbd")?;
    f.git_repo("h/proj")?;
    Ok(())
}

fn home_store_and_plain(f: &Fixture) -> Result<(), String> {
    f.store("h/.rbd")?;
    f.mkdir("h/plain")
}

fn home_repo_with_store(f: &Fixture) -> Result<(), String> {
    f.git_repo("h")?;
    f.store("h/.rbd")?;
    f.mkdir("h/sub")
}

fn store_above_home(f: &Fixture) -> Result<(), String> {
    f.store(".rbd")?;
    f.mkdir("h/plain")
}

fn store_above_x(f: &Fixture) -> Result<(), String> {
    f.store(".rbd")?;
    f.mkdir("x")
}

fn a2_with_store(f: &Fixture) -> Result<(), String> {
    layout_a2(f)?;
    f.store("A/.rbd")
}

fn a2_with_nested_store(f: &Fixture) -> Result<(), String> {
    layout_a2(f)?;
    f.store("A/.worktrees/.rbd")
}

fn b_with_store(f: &Fixture) -> Result<(), String> {
    layout_b(f)?;
    f.store("B/.rbd")
}

fn b_with_store_and_deep(f: &Fixture) -> Result<(), String> {
    b_with_store(f)?;
    f.mkdir("B/main/x/y")
}

fn b_with_stray_store(f: &Fixture) -> Result<(), String> {
    b_with_store(f)?;
    f.store("B/main/.rbd")
}

fn c_with_store(f: &Fixture) -> Result<(), String> {
    layout_c(f)?;
    f.store("C.git/.rbd")
}

fn n_with_outer_store(f: &Fixture) -> Result<(), String> {
    layout_n(f)?;
    f.store("A/.rbd")
}

fn n_with_inner_store(f: &Fixture) -> Result<(), String> {
    layout_n(f)?;
    f.store("A/vendor/inner/.rbd")
}

fn spaced_a(f: &Fixture) -> Result<(), String> {
    layout_a_at(f, "spaced ünï/A")?;
    f.store("spaced ünï/A/.rbd")
}

fn spaced_b(f: &Fixture) -> Result<(), String> {
    layout_b_at(f, "spaced ünï/B")?;
    f.store("spaced ünï/B/.rbd")
}

fn redirect_stub(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.store("shared/.rbd")?;
    f.write("A/.rbd/redirect", "../shared/.rbd\n")
}

fn redirect_absolute(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.store("shared/.rbd")?;
    let target = f.path("shared/.rbd");
    f.write("A/.rbd/redirect", &format!("{}\n", target.display()))
}

fn redirect_commented(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.store("shared/.rbd")?;
    f.write("A/.rbd/redirect", "\n# a comment\n\n../shared/.rbd\n")
}

fn redirect_chain(f: &Fixture) -> Result<(), String> {
    redirect_stub(f)?;
    f.write("shared/.rbd/redirect", "../other/.rbd\n")
}

fn redirect_to_stub(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.write("A/.rbd/redirect", "../shared/.rbd\n")?;
    f.write("shared/.rbd/redirect", "../nowhere/.rbd\n")
}

fn redirect_to_missing(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.write("A/.rbd/redirect", "../missing/.rbd\n")
}

fn redirect_empty(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.write("A/.rbd/redirect", "")
}

fn config_version_two(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.write("A/.rbd/config.yaml", "schema_version: 2\nprefix: rbd\n")
}

fn config_missing_prefix(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.write("A/.rbd/config.yaml", "schema_version: 1\n")
}

fn config_missing_schema(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.write("A/.rbd/config.yaml", "prefix: rbd\n")
}

fn config_minimal(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.write("A/.rbd/config.yaml", "schema_version: 1\nprefix: rbd\n")
}

fn j1_with_store(f: &Fixture) -> Result<(), String> {
    layout_j1(f)?;
    f.store("J/.rbd")
}

fn j2_with_store(f: &Fixture) -> Result<(), String> {
    layout_j2(f)?;
    f.store("B/.rbd")?;
    f.mkdir("B/main/x/y")?;
    f.mkdir("B/feat/sub")
}

fn j3_bare_with_store(f: &Fixture) -> Result<(), String> {
    j2_with_store(f)?;
    let git_file = f.path("B/feat/.git");
    std::fs::remove_file(&git_file)
        .map_err(|err| format!("cannot remove {}: {err}", git_file.display()))
}

fn j3_with_store(f: &Fixture) -> Result<(), String> {
    layout_j3(f)?;
    f.store("J/main/.rbd")
}

fn j3_absolute_pointer(f: &Fixture) -> Result<(), String> {
    layout_j3(f)?;
    f.store("J/main/.rbd")?;
    let target = f.path("J/main/.jj/repo");
    f.write("J/ws/.jj/repo", &format!("{}\n", target.display()))
}

fn j3_missing_primary(f: &Fixture) -> Result<(), String> {
    layout_j3(f)?;
    f.write("J/ws/.jj/repo", "../../missing/.jj/repo\n")
}

const E_HOSTILE_ENV: &[(&str, &str)] = &[
    ("GIT_DIR", "{T}/hostile.git"),
    ("GIT_WORK_TREE", "{T}/hostile"),
    ("GIT_COMMON_DIR", "{T}/hostile.git"),
    ("GIT_CEILING_DIRECTORIES", "{T}/A-wt"),
    ("GIT_CONFIG_GLOBAL", "{T}/hostile.gitconfig"),
];

const SCENARIOS: &[Scenario] = &[
    // E: explicit, walk-up and the home directory.
    Scenario {
        id: "E1",
        build: a_with_store,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E2",
        build: a_with_store,
        cwds: &["A/sub/deep"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E3",
        build: a_with_store,
        cwds: &["A/.rbd", "A/.rbd/data/Issue"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E4",
        build: a_with_store,
        cwds: &["A/sub"],
        home: None,
        env: &[("RBD_DIR", "{T}/A/.rbd")],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "explicit",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E5",
        build: a_with_store,
        cwds: &["A/sub"],
        home: None,
        env: &[("RBD_DIR", "{T}/missing")],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some("no store found at {T}/missing (set by RBD_DIR)"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E6",
        build: a_with_store,
        cwds: &["A"],
        home: None,
        env: &[("RBD_DIR", "{T}/A")],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some("no store found at {T}/A (set by RBD_DIR); did you mean {T}/A/.rbd?"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E7",
        build: a_with_store,
        cwds: &["A/sub"],
        home: None,
        env: &[("RBD_DIR", "{T}/missing")],
        args: &["--dir", "{T}/A/.rbd", "where", "--json"],
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "explicit",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E8",
        build: a_store_broken_sub,
        cwds: &["A/sub"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E9",
        build: home_store_and_proj,
        cwds: &["h/proj"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some("no rbd store found from {cwd}; run rbd init"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E10",
        build: home_store_and_plain,
        cwds: &["h/plain"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some(
                "no rbd store found from {cwd}; run rbd init; skipped {home}/.rbd (~/.rbd is never adopted from the home directory; set RBD_DIR or pass --dir to name a store)",
            ),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E11",
        build: home_repo_with_store,
        cwds: &["h/sub"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "h/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E12",
        build: store_above_home,
        cwds: &["h/plain"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some("no rbd store found from {cwd}; run rbd init"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E13",
        build: store_above_x,
        cwds: &["x"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: ".rbd",
            resolved_by: "walk_up",
            kind: "outside_repo",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E14",
        build: a_store_link,
        cwds: &["link"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E15",
        build: a_store_hostile,
        cwds: &["A-wt"],
        home: None,
        env: E_HOSTILE_ENV,
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "git_common_dir",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    // W: git worktrees and bare repositories.
    Scenario {
        id: "W1",
        build: a_with_store,
        cwds: &["A-wt"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "git_common_dir",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W2",
        build: a_with_store,
        cwds: &["A-wt/sub"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "git_common_dir",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W3",
        build: a2_with_store,
        cwds: &["A/.worktrees/wt"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "git_common_dir",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W4",
        build: a2_with_nested_store,
        cwds: &["A/.worktrees/wt"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.worktrees/.rbd",
            resolved_by: "extended_walk",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W5",
        build: b_with_store,
        cwds: &["B"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "B/.rbd",
            resolved_by: "walk_up",
            kind: "bare_repository",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W6",
        build: b_with_store,
        cwds: &["B/main"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "B/.rbd",
            resolved_by: "git_common_dir",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W7",
        build: b_with_store_and_deep,
        cwds: &["B/main/x/y", "B/feat"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "B/.rbd",
            resolved_by: "git_common_dir",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W8",
        build: b_with_stray_store,
        cwds: &["B/main"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "B/main/.rbd",
            resolved_by: "walk_up",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W9",
        build: c_with_store,
        cwds: &["C.git"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "C.git/.rbd",
            resolved_by: "walk_up",
            kind: "bare_repository",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W10",
        build: c_with_store,
        cwds: &["C-wt"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "C.git/.rbd",
            resolved_by: "git_common_dir",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W11",
        build: n_with_outer_store,
        cwds: &["A/vendor/inner"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some("no rbd store found from {cwd}; run rbd init"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W12",
        build: n_with_inner_store,
        cwds: &["A/vendor/inner"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/vendor/inner/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W13 (A)",
        build: spaced_a,
        cwds: &["spaced ünï/A/sub/deep"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "spaced ünï/A/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "W13 (B)",
        build: spaced_b,
        cwds: &["spaced ünï/B/main"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "spaced ünï/B/.rbd",
            resolved_by: "git_common_dir",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    // R: redirects.
    Scenario {
        id: "R1",
        build: redirect_stub,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "shared/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: Some("A/.rbd"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "R2",
        build: redirect_absolute,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "shared/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: Some("A/.rbd"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "R3",
        build: redirect_commented,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "shared/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: Some("A/.rbd"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "R4",
        build: redirect_stub,
        cwds: &["A/sub"],
        home: None,
        env: &[("RBD_DIR", "{T}/A/.rbd")],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "shared/.rbd",
            resolved_by: "explicit",
            kind: "primary",
            redirected_from: Some("A/.rbd"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "R5",
        build: redirect_chain,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "shared/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: Some("A/.rbd"),
        },
        stderr_contains: Some(
            "warning: ignoring redirect in {T}/shared/.rbd (redirect chains are not allowed)",
        ),
    },
    Scenario {
        id: "R6",
        build: redirect_to_stub,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some("redirect target is not a store: {T}/shared/.rbd (redirect from {T}/A/.rbd)"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "R7",
        build: redirect_to_missing,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some("redirect target does not exist: {T}/missing/.rbd (redirect from {T}/A/.rbd)"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "R8",
        build: redirect_empty,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some("no rbd store found from {cwd}; run rbd init; skipped {T}/A/.rbd (not a store)"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    // O: other.
    Scenario {
        id: "O1",
        build: layout_x,
        cwds: &["X"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some("no rbd store found from {cwd}; run rbd init"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    // C: config.yaml.
    Scenario {
        id: "C1",
        build: config_version_two,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 6,
            exact: None,
            contains: &["schema_version 2"],
            code: Some("validation"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "C2 (missing prefix)",
        build: config_missing_prefix,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 6,
            exact: None,
            contains: &["missing required key `prefix`"],
            code: Some("validation"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "C2 (missing schema_version)",
        build: config_missing_schema,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 6,
            exact: None,
            contains: &["missing required key `schema_version`"],
            code: Some("validation"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "C3",
        build: config_minimal,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    // T: CLI output.
    Scenario {
        id: "T1 (json)",
        build: a_with_store,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "T1 (text)",
        build: a_with_store,
        cwds: &["A"],
        home: None,
        env: &[],
        args: WHERE_TEXT,
        expect: Expect::Text {
            store: "A/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    // J: jujutsu (hand-built `.jj` layouts; no jj binary).
    Scenario {
        id: "J1",
        build: j1_with_store,
        cwds: &["J", "J/sub"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "J/.rbd",
            resolved_by: "walk_up",
            kind: "primary",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "J2",
        build: j2_with_store,
        cwds: &["B/main", "B/main/x/y", "B/feat", "B/feat/sub"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "B/.rbd",
            resolved_by: "git_common_dir",
            kind: "linked_worktree",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "J3",
        build: j3_bare_with_store,
        cwds: &["B/feat"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "B/.rbd",
            resolved_by: "jj_pointer",
            kind: "jj_workspace",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "J4",
        build: j3_with_store,
        cwds: &["J/ws", "J/ws/sub"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "J/main/.rbd",
            resolved_by: "jj_pointer",
            kind: "jj_workspace",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "J5",
        build: j3_with_store,
        cwds: &["J/main"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "J/main/.rbd",
            resolved_by: "walk_up",
            kind: "jj_workspace",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "J6",
        build: j3_absolute_pointer,
        cwds: &["J/ws", "J/ws/sub"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Store {
            store: "J/main/.rbd",
            resolved_by: "jj_pointer",
            kind: "jj_workspace",
            redirected_from: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "J7",
        build: j3_missing_primary,
        cwds: &["J/ws"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: None,
            contains: &["jj git colocation enable", ".jj/repo", "pointer", "set RBD_DIR"],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "J8",
        build: layout_j3,
        cwds: &["J/ws"],
        home: None,
        env: &[],
        args: WHERE_JSON,
        expect: Expect::Error {
            exit: 3,
            exact: Some("no rbd store found from {cwd}; run rbd init"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
];

#[test]
fn store_resolution_scenarios() {
    run_scenarios(SCENARIOS);
}

#[test]
fn fixtures_build_all_layouts() {
    let cases: &[(&str, BuildFn)] = &[
        ("A", layout_a),
        ("A2", layout_a2),
        ("B", layout_b),
        ("C", layout_c),
        ("N", layout_n),
        ("X", layout_x),
        ("J1", layout_j1),
        ("J2", layout_j2),
        ("J3", layout_j3),
    ];
    for (name, build) in cases {
        let fixture = Fixture::new(&format!("layouts-{name}")).expect("fixture dir");
        build(&fixture).unwrap_or_else(|err| panic!("layout {name} failed: {err}"));
        match *name {
            "A" => {
                assert!(fixture.path("A/.git").is_dir());
                assert!(fixture.path("A/sub/deep").is_dir());
                assert!(fixture.path("A-wt/.git").is_file());
            }
            "A2" => {
                assert!(fixture.path("A/.git").is_dir());
                assert!(fixture.path("A/.worktrees/wt/.git").is_file());
            }
            "B" => {
                assert!(fixture.path("B/.git").is_dir());
                assert!(fixture.path("B/main/.git").is_file());
                assert!(fixture.path("B/feat/.git").is_file());
            }
            "C" => {
                assert!(fixture.path("C.git").is_dir());
                assert!(fixture.path("C-wt/.git").is_file());
            }
            "N" => {
                assert!(fixture.path("A/.git").is_dir());
                assert!(fixture.path("A/vendor/inner/.git").is_dir());
            }
            "X" => {
                assert!(fixture.path("X").is_dir());
                assert!(!fixture.path("X/.git").exists());
            }
            "J1" => {
                assert!(fixture.path("J/.git").is_dir());
                assert!(fixture.path("J/.jj").is_dir());
                assert!(fixture.path("J-wt/.git").is_file());
            }
            "J2" => {
                assert!(fixture.path("B/main/.jj/repo").is_dir());
                assert!(fixture.path("B/feat/.jj/repo").is_file());
                assert!(fixture.path("B/feat/.git").is_file());
            }
            "J3" => {
                assert!(fixture.path("J/main/.jj/repo").is_dir());
                assert!(fixture.path("J/ws/.jj/repo").is_file());
                assert!(!fixture.path("J/.git").exists());
            }
            _ => unreachable!(),
        }
    }
}
