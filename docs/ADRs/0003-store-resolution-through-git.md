# ADR 0003: store resolution follows bd, through the git CLI

- Status: accepted
- Date: 2026-12-22
- Decided by: the step 2 design (bead rbd-n1v), reviewed against bd's source. Details and the test scenarios are in `docs/design/store-resolution-tests.md`.

## Context

rbd must find the same store from the top of a project, from every linked worktree and workspace, and from any subdirectory (PRD, spec section 2). bd already solves this and is mature; the spec adopted its resolution order. Designing the step 2 tests raised questions the spec left open or answered differently from bd: how to ask git, what to do about jj, how to treat redirects and the home directory, and where `rbd init` puts and hides the store.

Checked facts:

- `git rev-parse --git-dir --git-common-dir` prints a mix of absolute and relative paths (from `A/sub/deep`: an absolute git dir and `../../.git` for the common dir; from inside a bare repository: `.` for both). It works from the container folder of the `rbd` layout (a `.git` directory with `core.bare = true` beside the worktrees).
- bd resolves a jj secondary workspace through its `.jj/repo` pointer file. Since jj 0.46 (2026-10-07), `jj workspace add` creates a colocated git worktree by default, but earlier workspaces, `--no-colocate` and `git.colocate = false` still use the pointer.
- bd stops its walk at the home directory (GH#4402), follows a redirect even for an explicit `BEADS_DIR`, resolves a redirect's relative path from the project root, canonicalises paths before comparing them (a macOS `/var` versus `/private/var` bug), scrubs git's routing variables, and hints when `BEADS_DIR` names a project root (GH#7034).

## Decision

1. **Git through the CLI, behind a `GitProbe` interface.** No Rust git library in v0.1: `git2` is a C library (ADR 0001), and `gix` cannot replace the git CLI that sync and the merge driver need, and its weight is unmeasured. The probe resolves relative output itself (no dependence on `--path-format`) and removes git's routing variables from the child environment.
2. **jj is not a code path, except bd's pointer fallback.** rbd never runs `jj`. Colocated workspaces resolve through git. When git gives no answer it reads the `.jj/repo` pointer exactly as bd does; if that fails it exits 3 and says to run `jj git colocation enable` or set `RBD_DIR`.
3. **Paths are canonicalised before they are compared** (symlinks, Windows verbatim prefix, case-insensitive filesystems).
4. **`rbd where --json` reports `resolved_by` and a `kind`** of primary, linked_worktree, bare_repository, jj_workspace or outside_repo.
5. **A working directory inside a store resolves to that store**, because `.rbd/data` is its own git clone.
6. **`rbd init` writes `.rbd/.gitignore` containing `*`** instead of editing `.git/info/exclude`.
7. **`--dir`, then `RBD_DIR`, is authoritative**: used as is, redirect followed one level, no fallback; a project root that holds a store gets a "did you mean" hint.
8. **A worktree-local store that is a real store wins**; rbd never creates one and `doctor` warns about it; a `.rbd` that is not a store is skipped.
9. **The walk-up ends at the home directory** and never accepts `~/.rbd`, unless the repository root is the home directory.
10. **Redirects follow bd's contract**: one path, comments allowed, relative to the project root, one level, target must be a store.

## Evidence

- Git output on layouts A (ordinary, with a linked worktree), B (bare container), and C (true bare) was observed on the design pass; the scenarios in the design document encode it.
- bd: `internal/beads/beads.go` (`FindBeadsDir`, `FollowRedirect`, `ExplicitBeadsDir`, `ProjectRootNamedAsBeadsDir`, `skipsUserGlobalBeads`, `GetWorktreeFallbackBeadsDir`) and `internal/git/gitdir.go` (`JJSecondaryWorkspaceRoot`, `GetJJPrimaryWorkspaceRoot`).
- jj changelog, 0.46.0 (colocated secondary workspaces, `--[no-]colocate`) and 0.39.0 (relative workspace links).

## Consequences

- `git` must be installed at runtime; this is already true for sync.
- Departures from bd, on purpose: the walk-up includes the boundary directory (bd excludes it because its `.beads` is tracked in the repository; our store never is); no per-worktree store and no separate-database mode; a working directory inside a store resolves to it; the store hides itself with its own `.gitignore`.
- The spec (section 2 and the layout in section 3) is updated in the same change. The jj pointer format is an external, jj-internal detail: a change in jj would be caught by the pointer scenarios (J3 to J7), and the fallback ends in an actionable error, not a wrong store.
- Swapping the probe for `gix` later needs no change outside the probe.

## Erratum (2026-12-22)

Decision 2's jj wording is refined without changing the decision (rbd reads only the `.jj/repo` pointer and never runs `jj`). A jj secondary workspace (the nearest ancestor whose `.jj/repo` entry is a file) is detected before git's repository-root answer is used, whenever git does not report a linked worktree: a bare-container or plain-repository git answer from inside such a workspace does not count. The boundary is the secondary root, the pointer names the primary (primary root two levels above the `repo` target), and the primary is probed with the git-common-dir rule, falling back to `<primary root>/.rbd`; the result is `kind = jj_workspace`, `resolved_by = jj_pointer`. When git reports a linked worktree from inside the secondary workspace (colocated secondary, jj 0.46+), git wins with `kind = linked_worktree`; when `.jj/repo` is a directory (primary workspace), the normal git answer applies. This mirrors bd's order and matches scenario J3 (layout B with `feat/.git` removed); scenario J2 is the colocated-secondary case where git wins. The design document's D2, step order, J2 and J3 rows record the details.

The skipped `~/.rbd` is named in the no-store error only when the walk actually reaches `$HOME` and D9 rejects the candidate there. Scenario E9 (a repository under home stops the walk at its root before reaching home) now expects the plain `no rbd store found from <cwd>; run rbd init` message and must not name `~/.rbd`; E10 (a plain directory under home) names the skipped `~/.rbd` as not adopted and points at `RBD_DIR`/`--dir`. The design document's D9, step 7, E9 and E10 rows record the details.
