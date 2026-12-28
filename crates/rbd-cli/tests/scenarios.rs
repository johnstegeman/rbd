//! The store-resolution scenario table (`docs/design/store-resolution-tests.md`,
//! section 6): E1-E15, W1-W14, J1-J8, R1-R8, O1, C1-C3 and T1, driven from one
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

/// Layout B with a store created by `rbd init --local` (so `B/.rbd/data` is
/// its own git repository) and an `Issue` directory inside that clone.
fn b_with_initialized_store(f: &Fixture) -> Result<(), String> {
    layout_b(f)?;
    let args: Vec<String> = ["init", "--local", "--prefix", "rbd"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    let output = f.rbd(&args, &f.path("B"), &f.home, &[])?;
    if !output.status.success() {
        return Err(format!(
            "rbd init in B failed (exit {:?}): {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    f.mkdir("B/.rbd/data/Issue")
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
    // Explicit misses, relative explicit paths and one text-form error.
    Scenario {
        id: "E16 (--dir miss)",
        build: a_with_store,
        cwds: &["A/sub"],
        home: None,
        env: &[],
        args: &["--dir", "{T}/missing", "where", "--json"],
        expect: Expect::Error {
            exit: 3,
            exact: Some("no store found at {T}/missing (set by --dir)"),
            contains: &[],
            code: Some("not_found"),
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E17 (text error)",
        build: a_with_store,
        cwds: &["A/sub"],
        home: None,
        env: &[("RBD_DIR", "{T}/missing")],
        args: WHERE_TEXT,
        expect: Expect::Error {
            exit: 3,
            exact: Some("no store found at {T}/missing (set by RBD_DIR)"),
            contains: &[],
            code: None,
        },
        stderr_contains: None,
    },
    Scenario {
        id: "E18 (relative RBD_DIR)",
        build: a_with_store,
        cwds: &["A"],
        home: None,
        env: &[("RBD_DIR", ".rbd")],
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
        id: "E19 (relative --dir)",
        build: a_with_store,
        cwds: &["A/sub"],
        home: None,
        env: &[],
        args: &["--dir", "../.rbd", "where", "--json"],
        expect: Expect::Store {
            store: "A/.rbd",
            resolved_by: "explicit",
            kind: "primary",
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
    Scenario {
        id: "W14",
        build: b_with_initialized_store,
        cwds: &["B/.rbd/data/Issue"],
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
            contains: &[
                "jj git colocation enable",
                ".jj/repo",
                "pointer",
                "set RBD_DIR",
                "{T}/J/ws/.jj/repo",
                "{T}/J/missing/.jj/repo",
            ],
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

// ---------------------------------------------------------------------------
// Scenario harness (scenario-only helpers and layouts): the fixtures that
// both test binaries use live in `common`.
// ---------------------------------------------------------------------------

use rbd_core::canonicalize;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::process::Output;

/// Prefix of a fixture build error that means "skip this scenario on this
/// platform", never a real failure.
const SKIP_PREFIX: &str = "skip: ";

/// A fixture build error that skips a scenario instead of failing it.
fn skip_reason(reason: &str) -> String {
    format!("{SKIP_PREFIX}{reason}")
}

/// True when a symlink could not be created because the platform or file
/// system does not support one.
#[cfg(unix)]
fn symlink_unsupported(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied
    )
}

impl Fixture {
    /// Create a directory symlink (a junction on Windows when symlinks are
    /// unavailable). A platform that cannot create one yields a skip reason, so
    /// the scenario is reported as skipped rather than silently passing; any
    /// other error is a real failure.
    pub fn symlink_dir(&self, target: &Path, link: &Path) -> Result<(), String> {
        #[cfg(unix)]
        {
            match std::os::unix::fs::symlink(target, link) {
                Ok(()) => Ok(()),
                Err(err) if symlink_unsupported(&err) => Err(skip_reason(&format!(
                    "this file system cannot create a symlink {} -> {}: {err}",
                    link.display(),
                    target.display()
                ))),
                Err(err) => Err(format!(
                    "cannot create symlink {} -> {}: {err}",
                    link.display(),
                    target.display()
                )),
            }
        }
        #[cfg(windows)]
        {
            let symlink_err = match std::os::windows::fs::symlink_dir(target, link) {
                Ok(()) => return Ok(()),
                Err(err) => err,
            };
            let link_arg = link.to_string_lossy().to_string();
            let target_arg = target.to_string_lossy().to_string();
            match std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J", &link_arg, &target_arg])
                .output()
            {
                Ok(output) if output.status.success() => Ok(()),
                Ok(output) => Err(skip_reason(&format!(
                    "cannot create a directory link {} -> {}: symlink failed ({symlink_err}); mklink /J exited with {}: {}",
                    link.display(),
                    target.display(),
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                ))),
                Err(err) => Err(skip_reason(&format!(
                    "cannot create a directory link {} -> {}: symlink failed ({symlink_err}); mklink /J failed: {err}",
                    link.display(),
                    target.display()
                ))),
            }
        }
    }
}

/// Layout **A2** (nested worktree): `T/A` with the linked worktree at
/// `T/A/.worktrees/wt`.
pub fn layout_a2(f: &Fixture) -> Result<(), String> {
    let repo = f.git_repo("A")?;
    f.worktree_add(&repo, &f.path("A/.worktrees/wt"))?;
    Ok(())
}

/// Layout **N** (nested repo): layout A with a second repository at
/// `T/A/vendor/inner`.
pub fn layout_n(f: &Fixture) -> Result<(), String> {
    layout_a(f)?;
    f.git_repo("A/vendor/inner")?;
    Ok(())
}

/// Layout **J2** (jj in the container layout): layout B where `main` and
/// `feat` also hold `.jj/`; `main/.jj/repo` is a directory and
/// `feat/.jj/repo` is a file naming `../../main/.jj/repo`. Both keep their
/// `.git` file (`main` absolute, `feat` relative, as git writes them there).
pub fn layout_j2(f: &Fixture) -> Result<(), String> {
    layout_b(f)?;
    f.mkdir("B/main/.jj/repo")?;
    f.write("B/feat/.jj/repo", "../../main/.jj/repo\n")?;
    f.write("B/feat/.git", "gitdir: ../.git/worktrees/feat\n")
}

pub enum Expect {
    /// Run `where --json` and check the success envelope's fields.
    Store {
        store: &'static str,
        resolved_by: &'static str,
        kind: &'static str,
        redirected_from: Option<&'static str>,
    },
    /// Run the text form of `where` and check every line.
    Text {
        store: &'static str,
        resolved_by: &'static str,
        kind: &'static str,
        redirected_from: Option<&'static str>,
    },
    /// Run a failing command and check the exit code and message.
    Error {
        exit: u8,
        /// Exact expected message (templated), when the whole text is pinned.
        exact: Option<&'static str>,
        /// Substrings the message must contain (templated).
        contains: &'static [&'static str],
        /// Expected `error.code` in the JSON failure envelope.
        code: Option<&'static str>,
    },
}

pub struct Scenario {
    pub id: &'static str,
    pub build: BuildFn,
    pub cwds: &'static [&'static str],
    pub home: Option<&'static str>,
    pub env: &'static [(&'static str, &'static str)],
    pub args: &'static [&'static str],
    pub expect: Expect,
    pub stderr_contains: Option<&'static str>,
}

enum Outcome {
    Passed,
    Skipped(String),
}

/// Run every scenario independently, collecting all failures, and report any
/// skipped scenario by name.
pub fn run_scenarios(scenarios: &[Scenario]) {
    let mut failures: Vec<String> = Vec::new();
    for scenario in scenarios {
        match catch_unwind(AssertUnwindSafe(|| run_scenario(scenario))) {
            Ok(Ok(Outcome::Passed)) => {}
            Ok(Ok(Outcome::Skipped(reason))) => {
                println!("SKIPPED scenario {}: {reason}", scenario.id);
            }
            Ok(Err(err)) => failures.push(format!("{}: {err}", scenario.id)),
            Err(payload) => failures.push(format!(
                "{}: panicked: {}",
                scenario.id,
                panic_message(&payload)
            )),
        }
    }
    assert!(
        failures.is_empty(),
        "{} scenario(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        message.to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

fn run_scenario(scenario: &Scenario) -> Result<Outcome, String> {
    let fixture = Fixture::new(scenario.id)?;
    if let Err(reason) = (scenario.build)(&fixture) {
        // Only an explicit skip (a platform that cannot build the layout) is
        // skipped; any other fixture failure fails the scenario.
        return match reason.strip_prefix(SKIP_PREFIX) {
            Some(reason) => Ok(Outcome::Skipped(reason.to_string())),
            None => Err(format!("fixture build failed: {reason}")),
        };
    }
    let home = match scenario.home {
        Some(rel) => {
            let dir = fixture.path(rel);
            std::fs::create_dir_all(&dir)
                .map_err(|err| format!("cannot create home {}: {err}", dir.display()))?;
            canonicalize(&dir)
        }
        None => fixture.home.clone(),
    };
    for cwd_rel in scenario.cwds {
        let raw_cwd = fixture.path(cwd_rel);
        if !raw_cwd.is_dir() {
            return Err(format!("cwd {cwd_rel:?} does not exist"));
        }
        let cwd = canonicalize(&raw_cwd);
        let args: Vec<String> = scenario
            .args
            .iter()
            .map(|arg| expand(arg, &fixture, &cwd, &home))
            .collect();
        let env: Vec<(String, String)> = scenario
            .env
            .iter()
            .map(|(key, value)| (key.to_string(), expand(value, &fixture, &cwd, &home)))
            .collect();
        let output = fixture.rbd(&args, &raw_cwd, &home, &env)?;
        check(scenario, &fixture, &cwd, &home, &output)?;
    }
    Ok(Outcome::Passed)
}

/// Path separators normalised to `/` so templated expectations and Windows
/// output compare equal.
fn normalise(text: &str) -> String {
    text.replace('\\', "/")
}

fn expand(text: &str, fixture: &Fixture, cwd: &Path, home: &Path) -> String {
    normalise(
        &text
            .replace("{T}", &fixture.root.display().to_string())
            .replace("{cwd}", &cwd.display().to_string())
            .replace("{home}", &home.display().to_string()),
    )
}

fn check(
    scenario: &Scenario,
    fixture: &Fixture,
    cwd: &Path,
    home: &Path,
    output: &Output,
) -> Result<(), String> {
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let exit = output.status.code().unwrap_or(-1);

    match &scenario.expect {
        Expect::Store {
            store,
            resolved_by,
            kind,
            redirected_from,
        } => {
            if exit != 0 {
                return Err(format!(
                    "expected exit 0, got {exit}; stdout {stdout:?}; stderr {stderr:?}"
                ));
            }
            check_stderr(scenario.stderr_contains, &stderr, fixture, cwd, home)?;
            let value: serde_json::Value = serde_json::from_str(stdout.trim())
                .map_err(|err| format!("stdout is not JSON ({err}): {stdout:?}"))?;
            if value.get("ok") != Some(&serde_json::Value::Bool(true)) {
                return Err(format!("expected a success envelope: {stdout:?}"));
            }
            let data = value
                .get("data")
                .ok_or_else(|| format!("envelope has no data: {stdout:?}"))?;
            let expected_store = canonicalize(&fixture.path(store));
            let expected_data = canonicalize(&expected_store.join("data"));
            check_field(
                "store",
                data,
                &normalise(&expected_store.display().to_string()),
            )?;
            check_field(
                "data",
                data,
                &normalise(&expected_data.display().to_string()),
            )?;
            check_field("prefix", data, "rbd")?;
            check_field("kind", data, kind)?;
            check_field("resolved_by", data, resolved_by)?;
            check_field("cwd", data, &normalise(&cwd.display().to_string()))?;
            match redirected_from {
                Some(rel) => {
                    let expected = canonicalize(&fixture.path(rel));
                    check_field(
                        "redirected_from",
                        data,
                        &normalise(&expected.display().to_string()),
                    )?;
                }
                None => {
                    let value = data
                        .get("redirected_from")
                        .ok_or_else(|| format!("redirected_from is missing: {stdout:?}"))?;
                    if !value.is_null() {
                        return Err(format!(
                            "expected redirected_from null, got {value}; stdout {stdout:?}"
                        ));
                    }
                }
            }
            check_where_field_order(&stdout)?;
            Ok(())
        }
        Expect::Text {
            store,
            resolved_by,
            kind,
            redirected_from,
        } => {
            if exit != 0 {
                return Err(format!(
                    "expected exit 0, got {exit}; stdout {stdout:?}; stderr {stderr:?}"
                ));
            }
            check_stderr(scenario.stderr_contains, &stderr, fixture, cwd, home)?;
            let expected_store = canonicalize(&fixture.path(store));
            let expected_data = canonicalize(&expected_store.join("data"));
            let mut lines = vec![
                format!(
                    "store: {}",
                    normalise(&expected_store.display().to_string())
                ),
                format!("data: {}", normalise(&expected_data.display().to_string())),
                "prefix: rbd".to_string(),
                format!("kind: {kind}"),
                format!("resolved_by: {resolved_by}"),
            ];
            if let Some(rel) = redirected_from {
                lines.push(format!(
                    "redirected_from: {}",
                    normalise(&canonicalize(&fixture.path(rel)).display().to_string())
                ));
            }
            lines.push(format!("cwd: {}", normalise(&cwd.display().to_string())));
            let expected = lines.join("\n");
            if normalise(stdout.trim_end()) != expected {
                return Err(format!(
                    "text output mismatch:\n--- expected ---\n{expected}\n--- got ---\n{}",
                    stdout.trim_end()
                ));
            }
            if redirected_from.is_none() && stdout.contains("redirected_from") {
                return Err(format!(
                    "text output must omit redirected_from when absent: {stdout:?}"
                ));
            }
            Ok(())
        }
        Expect::Error {
            exit: expected_exit,
            exact,
            contains,
            code,
        } => {
            if exit != i32::from(*expected_exit) {
                return Err(format!(
                    "expected exit {expected_exit}, got {exit}; stdout {stdout:?}; stderr {stderr:?}"
                ));
            }
            let is_json = scenario.args.contains(&"--json");
            let message = if is_json {
                check_stderr(scenario.stderr_contains, &stderr, fixture, cwd, home)?;
                let value: serde_json::Value = serde_json::from_str(stdout.trim())
                    .map_err(|err| format!("stdout is not JSON ({err}): {stdout:?}"))?;
                if value.get("ok") != Some(&serde_json::Value::Bool(false)) {
                    return Err(format!("expected a failure envelope: {stdout:?}"));
                }
                let error = value
                    .get("error")
                    .ok_or_else(|| format!("failure envelope has no error: {stdout:?}"))?;
                if let Some(expected_code) = code {
                    let actual = error.get("code").and_then(|v| v.as_str()).unwrap_or("");
                    if actual != *expected_code {
                        return Err(format!(
                            "expected error code {expected_code:?}, got {actual:?}: {stdout:?}"
                        ));
                    }
                }
                error
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            } else {
                if let Some(needle) = scenario.stderr_contains {
                    let expected = expand(needle, fixture, cwd, home);
                    if !normalise(&stderr).contains(&expected) {
                        return Err(format!("stderr missing {expected:?}; got {stderr:?}"));
                    }
                }
                let trimmed = normalise(stderr.trim_end());
                match trimmed.strip_prefix("error: ") {
                    Some(message) => message.to_string(),
                    None => return Err(format!("stderr is not an rbd error message: {stderr:?}")),
                }
            };
            let message = normalise(&message);
            if let Some(exact) = exact {
                let expected = expand(exact, fixture, cwd, home);
                if message != expected {
                    return Err(format!(
                        "error message mismatch:\nexpected: {expected}\ngot:      {message}"
                    ));
                }
            }
            for needle in *contains {
                let expected = expand(needle, fixture, cwd, home);
                if !message.contains(&expected) {
                    return Err(format!(
                        "error message missing {expected:?}; got {message:?}"
                    ));
                }
            }
            Ok(())
        }
    }
}

fn check_stderr(
    needle: Option<&str>,
    stderr: &str,
    fixture: &Fixture,
    cwd: &Path,
    home: &Path,
) -> Result<(), String> {
    if let Some(needle) = needle {
        let expected = expand(needle, fixture, cwd, home);
        if !normalise(stderr).contains(&expected) {
            return Err(format!("stderr missing {expected:?}; got {stderr:?}"));
        }
    } else if !stderr.trim().is_empty() {
        return Err(format!("unexpected stderr: {stderr:?}"));
    }
    Ok(())
}

fn check_field(key: &str, data: &serde_json::Value, expected: &str) -> Result<(), String> {
    let expected = normalise(expected);
    match data.get(key).and_then(|v| v.as_str()) {
        Some(actual) if normalise(actual) == expected => Ok(()),
        other => Err(format!(
            "field {key}: expected {expected:?}, got {other:?} (data {data})"
        )),
    }
}

/// Fields serialize in the documented order (section 4): store, data, prefix,
/// kind, resolved_by, redirected_from, cwd.
fn check_where_field_order(stdout: &str) -> Result<(), String> {
    let start = stdout
        .find("\"data\":{")
        .map(|index| index + "\"data\":{".len())
        .ok_or_else(|| format!("missing the data object in {stdout}"))?;
    let inner = &stdout[start..];
    let keys = [
        "\"store\":",
        "\"data\":",
        "\"prefix\":",
        "\"kind\":",
        "\"resolved_by\":",
        "\"redirected_from\":",
        "\"cwd\":",
    ];
    let mut last = 0usize;
    for key in keys {
        let index = inner
            .find(key)
            .ok_or_else(|| format!("missing {key} in {stdout}"))?;
        if index < last {
            return Err(format!("field {key} is out of order in {stdout}"));
        }
        last = index;
    }
    Ok(())
}
