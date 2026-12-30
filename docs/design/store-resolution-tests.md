# Store resolution: algorithm, `where` output and test scenarios

Status: design for step 2 (bead rbd-n1v), decided in ADR 0003. The implementation bead (rbd-aoe) builds the resolver, `rbd init`, `rbd where` and the fixture generator from this document. It refines section 2 of `implementation-spec.md`; the spec is updated in the same change.


Revised 2026-12-22 after the step 2 question round: D2 and D9 reworded, D11-D16 added (config.yaml, default prefix and prefix adoption, init placement and staging, init remote and data branch, deterministic root commit, remote_unavailable and output contract), steps 2, 5 and 7 and sections 4, 4b, 5 and 6 updated, and scenarios C1-C4, T1-T6 and I9-I36 added. Corrections after spec approval: explicit `--prefix` has no 8-character cap; leftover staging pattern is `<store name>.tmp-*`; the jj pointer check is optional.
Sources: bd's resolution code (`internal/beads/beads.go` and `internal/git/gitdir.go` in `~/Projects/_ai/beads`, read only), git's own output on the layouts below, and the layouts of `~/Projects/_ai/rbd` and `~/Projects/_ai/pi-whetstone`. Where this document departs from bd it says so and why. bd is mature: when in doubt, do what bd does.

## 1. Decisions

| # | Decision | Why |
|---|---|---|
| D1 | The resolver shells out to `git`, behind a small `GitProbe` interface (git dir, common dir, bare flag, toplevel for a directory). No Rust git library in v0.1. It always resolves relative output itself (against the directory the command ran in) and never depends on `--path-format`. It removes git's routing variables from the child environment (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_COMMON_DIR`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`, `GIT_NAMESPACE`, `GIT_PREFIX`; the implementer takes the full list from bd's `gitenv.ScrubRouting`). | `git` is a hard runtime requirement anyway (sync, merge driver). `git2` is a C library (ADR 0001); `gix` cannot replace the CLI for sync and its weight is unmeasured. The interface allows a later swap. Git prints relative paths (`../../.git`, or `.` from inside a bare repo), so one manual resolution path beats a version-dependent flag. A stray `GIT_DIR` must not redirect resolution. bd does the same. |
| D2 | rbd never runs `jj` and reads only the `.jj/repo` pointer. A jj secondary workspace is the nearest ancestor whose `.jj/repo` entry is a file. When git does not report a linked worktree from inside such a workspace, git's repository-root answer (a bare container or a plain repository) does not count: the walk-up boundary is the secondary root, the primary root comes from the pointer, and the primary is resolved by probing from the primary root with the step 3 git-common-dir rule (fallback `<primary root>/.rbd`); `kind = jj_workspace`, `resolved_by = jj_pointer`. When git reports a linked worktree (a colocated secondary workspace, jj 0.46 or later), git wins and `kind = linked_worktree`. When `.jj/repo` is a directory (a primary workspace), the normal git answer applies. An unresolvable pointer exits 3 with a hint to run `jj git colocation enable` (jj 0.46 or later) or set `RBD_DIR`. | jj 0.46 (2026-10-07) colocates secondary workspaces by default, but workspaces made earlier, with `--no-colocate`, or with `git.colocate = false` still use the pointer, and bd supports them. Mirrors bd's order: the jj secondary workspace is handled before the bare container's fallback. |
| D3 | Paths are canonicalised before they are compared: symlinks resolved, the Windows verbatim prefix (`\\?\`) removed, case differences on case-insensitive filesystems ignored. `where` prints the canonical path. | bd fixed a real bug here: `/var/...` against `/private/var/...` on macOS made its boundary check never match and the walk overshot the worktree root. |
| D4 | `where --json` reports `resolved_by` (the rule that matched) and a `kind` of `primary`, `linked_worktree`, `bare_repository`, `jj_workspace` or `outside_repo`. | Debugging, and the spec's three kinds do not describe running from the top of the `rbd` layout. |
| D5 | A working directory inside a store (for example `.rbd/data/Issue/`) resolves to that store (D9 still applies: `~/.rbd` is never accepted, but the scan still crosses a repository boundary). Its `kind` is derived from the store's project directory (the parent of `.rbd`), not from the working directory, so a `cd` into the data clone's own git repository does not turn a bare-container project into `primary` (W14). | `.rbd/data` is its own git clone, so without this rule an agent that `cd`s there gets "no store found". bd has no equivalent because its data is not a git clone. |
| D6 | `rbd init` writes `.rbd/.gitignore` containing `*`. It does not edit `.git/info/exclude`. | The store then ignores itself in git and jj with no edit outside `.rbd`. bd's `.beads` is partly tracked; ours never is. |
| D7 | An explicit `--dir` (which wins over `RBD_DIR`) or `RBD_DIR` is authoritative: the named directory is used, a redirect in it is followed one level (bd does the same), and nothing else is tried. If it names a project root that holds a `.rbd` store, the error says "did you mean `<dir>/.rbd`?". | Walking up after an explicit setting would bind an unrelated store. The hint follows bd (GH#7034). |
| D8 | A worktree-local `.rbd` that is a store wins over the shared store (the walk-up runs before git is asked). rbd never creates one; `doctor` (step 7) warns about it. A `.rbd` that is not a store is skipped. | bd's "separate database" mode behaves the same, and bd also ignores a worktree-local directory that is not a real store. |
| D9 | The walk-up ends at the account home directory: `~/.rbd` is never accepted, and nothing above `$HOME` is adopted, unless the repository root is the home directory itself (a dotfiles repository). A walk that starts outside `$HOME` goes up to the filesystem root. The skipped `~/.rbd` is named in the no-store error only when the walk actually reaches `$HOME` and D9 rejects the candidate there; a walk stopped earlier by a repository boundary has nothing to report (E9 versus E10). | Exactly bd's rule (GH#4402): a user-global store must not capture writes from unrelated directories. |
| D10 | `.rbd/redirect` holds one path. Blank lines and `#` comments are ignored; the first other line is the path. A relative path is resolved from the parent of the `.rbd` directory (the project root), not from `.rbd`. The target must be a store. One level only: a redirect inside the target is ignored with a warning on stderr. | bd's contract (`FollowRedirect`). |
| D11 | `config.yaml` is a strict flat YAML subset: one `key: value` per line, `#` comments and blank lines allowed, no nesting; empty values and values containing `:` or `#` are double-quoted. Keys: `schema_version`, `prefix`, `remote`, `branch`. `schema_version` and `prefix` are required; `remote` defaults to `""` and `branch` to `rbd-data`. Unknown keys are ignored on read and preserved on rewrite. A `schema_version` newer than supported is a validation error (exit 6). Tests create stores through one `Config::write()` helper in rbd-core, with a couple of hand-written-file tests. | A parser can read it later, the file is small enough to parse without a YAML dependency, and tests do not depend on hand-copied text. |
| D12 | The default prefix is the store's parent directory name, lowercased, ASCII letters and digits only (hyphens dropped), first 8 characters, `rbd` if empty. `--prefix` must pass the ADR 0017 prefix rule — one or more segments of `[a-z0-9]+` joined by single dashes, at most 32 characters, `gate`/`cmt` and any prefix whose last dash segment is `w` reserved — exit 2 otherwise; the 8-character cap applies only to the derived default. `init` adopts the prefix already used by issues on an existing `rbd-data` branch (top-level `Issue/*.md` stems that parse as an Issue id through the shared splitter of ADR 0017; a child stem like `pi-rex-8qpl.1` counts under `pi-rex`) unless `--prefix` is given: mixed prefixes adopt the most common (ties alphabetically first) and warn with the counts; a branch with no issues derives; a disagreeing `--prefix` warns and wins, leaving existing ids untouched. `prefix_source` is `flag`, `adopted`, `derived` or `config` (on a rerun nothing is decided; the source is not stored in `config.yaml`). Only top-level `Issue/*.md` stems that parse as an Issue id through the shared splitter of ADR 0017 count for adoption; names that do not parse as an Issue id (such as `index.md`, gate-, comment- and wisp-shaped stems) are ignored. | Ids are `<prefix>-<hash>`, config.yaml does not sync, and clones must not drift from the prefix their issues already use. |
| D13 | `init` resolves first. Run the resolver (or, with `--dir`/`RBD_DIR`, the explicit rule); if it finds a store anywhere (walk-up, worktree-local, git common dir, a working redirect, jj pointer), init is a rerun: print `store already exists at <store>` (appending `(redirected from <stub>)` when a redirect was followed), exit 0 and write nothing; the differing `--prefix`/`--remote` rule applies to that found store. Only when resolution finds nothing does init compute the placement path (`<parent of common>/.rbd`, `<common>/.rbd` for a true bare repository, `<primary root>/.rbd` for a jj secondary, or `<cwd>/.rbd` outside a repository) and create there. With `--dir`/`RBD_DIR` there is no walking: the named directory (no `.rbd` suffix) is the target, a redirect in it is followed one level, and a found store is a rerun; if it is missing or empty it is created, and an existing non-empty non-store directory exits 2 with the D7 hint; a find by resolution adds a hint that `--dir` creates a separate store. Default prefix still comes from the store's parent and the inferred remote from the project repository found from cwd. At the placement path an existing non-empty non-store directory exits 2; a `.rbd` containing only a `redirect` whose target is missing or not a store exits 2 with `this directory redirects to X, which is not a store` (a working redirect is found by the resolver and is a rerun). The store is built in a staging directory `<store>.tmp-<pid>` beside the target and renamed into place last: failure or interruption removes only the staging directory, a concurrent init that loses the rename treats it as already exists (rerun, no changes), and leftover `<store name>.tmp-*` directories (for a `.rbd` store, `.rbd.tmp-*`; for an explicit directory, that directory's name plus `.tmp-*`) are ignored by resolution and cleaned by the next init. Each staging directory has a transient sibling lock file, the staging directory's name plus `.lock`, locked for as long as its init builds: leftover cleanup leaves a staging directory whose lock is held alone, removes an unheld `.lock` with its directory, and deletes stray unlocked `*.lock` files beside the target; the guard file is gone once the init commits or rolls back. The empty explicit-directory case on Windows is handled without renaming over an existing directory. | A rerun must find the store the resolver would actually use, not create a second one it would never pick; a failed init must leave no partial store and must never damage pre-existing content; a rename is the commit point. |
| D14 | `--local` together with `--remote` is a usage error (exit 2). `--local` overrides an inferred `remote.origin.url` (remote `""`); `--remote` beats the inferred origin; otherwise the URL comes from the project repository's `remote.origin.url` (queried through the probe, using the common directory for a bare container), else local-only. A relative local-path URL is resolved against the project root and stored absolute. `data/` is an independent single-branch repository on `rbd-data`; `git ls-remote --heads <url> rbd-data` distinguishes: output means fetch and check out the branch, empty output means create the orphan `rbd-data` branch, a non-zero exit means `remote_unavailable` (exit 7, retryable) and init creates nothing. `init` never pushes; `rbd sync` publishes a new branch. `config.yaml` stores only the remote name; the URL stays in the data repository's git config. A relative `--remote` path resolves against the project root (the repository's worktree root, or cwd when there is no repository); a relative `--dir`/`RBD_DIR` resolves against cwd before canonicalising; a redirect's relative path resolves from the parent of `.rbd` (D10). | Distinguishes a missing branch from an unreachable remote, and keeps credentials out of the tracked store. |
| D15 | The orphan root commit is deterministic so independent clones get the same hash: fixed author and committer `rbd <rbd@localhost>`, fixed date `1970-01-01T00:00:00Z`, fixed message `rbd: initialize data store`, and fixed contents (`data/.gitignore`, `data/.gitattributes` and `data/ontology.yaml`; ADR 0007 added the ontology file). Identity, dates and behaviour are set explicitly (`-c` and `GIT_*_DATE`), isolated from user config (`commit.gpgsign=false`, no hooks, `core.autocrlf=false`, `core.safecrlf=false`), so init works with no git identity configured. The message is pinned in the spec and a test asserts the literal root hash. | A shared root makes clones comparable and init independent of a developer's git setup; literal hash catches accidental content drift. |
| D16 | New error `remote_unavailable`: code `remote_unavailable`, exit 7, `retryable: true`, for any transport failure reaching the remote (`ls-remote`, `fetch`, `push`), with git's stderr in the message and, for init, the hint `use rbd init --local to create a store without a remote`. A push rejected because the remote moved is not this error. Existing codes and numbers are unchanged. `where --json` always includes `redirected_from` (`null` when none); the text form omits the line. `init --json` includes `prefix_source`; warnings go to stderr and the result line to stdout. A rerun never modifies anything. Rerun compares explicit flags only and never treats an inferred `remote.origin.url` as an implied `--remote` (inference happens once, at creation): no flags is always clean. A relative `--remote` is resolved against the project root and canonicalised; local paths are canonicalised; other URLs compare as exact strings after trimming one trailing `/`; comparison uses unredacted values. `--remote X` differs when X does not equal the recorded URL or the store is local-only; `--local` differs when the recorded remote is non-empty; an equal flag is clean. A difference exits 2 with `store exists with prefix X; edit config.yaml to change it` for the prefix, and for the remote a message saying to change the data repo's origin remote and `config.yaml`'s remote (the URL lives in the data repo's git config), with URLs redacted. Any shown URL (text, JSON, error message, git stderr inside `remote_unavailable`) replaces the whole userinfo of an `http`/`https` URL with `***` (`https://***@host/path`); ssh forms print unchanged; real URLs are compared internally. | One contract for the new failure and for what is printed; credentials must never leak into output or logs. |

Windows: all path handling uses `std::path` and accepts forward slashes and backslashes. Everything in this document applies on macOS, Linux and Windows.

## 2. Terms

- **Store**: a directory containing a valid `config.yaml` (D11). A `.rbd` directory with neither `config.yaml` nor a usable `redirect` is not a store and is skipped.
- **Pointer stub**: a `.rbd` directory with no `config.yaml` but a `redirect` file (D10).
- **Boundary**: where the walk-up stops. Inside git it is the worktree root (`git rev-parse --show-toplevel`), except that a bare container or plain repository answer from inside a jj secondary workspace does not count (D2): there the boundary is the secondary workspace root (the nearest ancestor whose `.jj/repo` entry is a file). Inside a jj workspace with no git answer it is the workspace root (the nearest ancestor containing `.jj`). In a bare repository, or outside both, the walk continues until D9 stops it. bd excludes the boundary directory from its walk because its `.beads` is tracked in the repository and a worktree checkout carries a database-less copy; our store is never tracked, so the boundary directory is included.

## 3. The algorithm

Inputs: working directory `cwd`, `--dir`, `RBD_DIR`. Output: `{store, data, prefix, kind, resolved_by, redirected_from}` or exit 3.

Before the walk, probe git in `cwd` and find the nearest ancestor containing `.jj`. A git answer is ignored when that workspace is a jj secondary (`.jj/repo` is a file) and git does not report a linked worktree (D2): the boundary is then the secondary root and step 5 resolves the primary. A linked-worktree answer from inside a colocated secondary workspace, and any answer from a primary workspace (`.jj/repo` is a directory), apply normally in step 3.

1. **Explicit (D7).** If `--dir` or `RBD_DIR` is set, the named directory, after following a redirect (D10), must be a store; otherwise exit 3 with `no store found at <path> (set by --dir|RBD_DIR)`, plus the hint when it applies. `resolved_by = explicit`.
2. **Walk up.** First (D5): if `cwd` or any ancestor, regardless of the boundary, is a directory named `.rbd` that is a store, that is the hit. Then walk from `cwd` to the boundary inclusive, stopping early where D9 says: at each directory `d`, if `d/.rbd` is a store or a pointer stub, that is the hit. `resolved_by = walk_up`.
3. **Git common directory.** Run the probe in `cwd` (D1). If git answers: `common` is the absolute, canonical common directory. If its final component is `.git`, the shared store is `<parent of common>/.rbd`; otherwise (a true bare repository) it is `<common>/.rbd`. A store or pointer stub there is the hit. `resolved_by = git_common_dir`.
4. **Extended walk.** Only for a linked worktree: walk from the worktree root up to the primary root (the parent of `common` when it is named `.git`), checking each directory's `.rbd`. This matches only when a store sits between a nested worktree and its primary. `resolved_by = extended_walk`.
5. **jj pointer resolution (D2)**, for a secondary workspace: it applies when git gave no answer and also when git's bare-container or plain-repository answer was ignored because it came from inside the secondary workspace. Read the path in `.jj/repo` (relative to the `.jj` directory, or absolute); it names the primary workspace's `.jj/repo` directory, and the primary workspace root is two levels above it (example: `../../main/.jj/repo` from `ws/.jj` is `<top>/main/.jj/repo`, so the root is `<top>/main`). Apply step 3 by probing git from the primary root: if git answers there, the shared location follows the step 3 rule; if git gives no answer there, the store is `<primary root>/.rbd`. `resolved_by = jj_pointer`, `kind = jj_workspace`. If `.jj/repo` is a directory, this is a primary workspace and the normal git answer and the walk-up (bounded by the `.jj` directory) apply. If the pointer cannot be resolved or the primary is missing, exit 3 with `this is a jj workspace whose primary workspace cannot be found: <ws>/.jj/repo (...); ...; run jj git colocation enable (jj 0.46 or later), or set RBD_DIR`, naming the pointer. rbd reads no jj file other than this pointer.
6. **Redirect.** A hit that is a pointer stub is followed (D10); the target must be a store, otherwise exit 3 naming the target. `redirected_from` holds the stub. (Step 1 follows redirects too.)
7. **Nothing found**: exit 3 with exactly `no rbd store found from <cwd>; run rbd init` (no `RBD_DIR`/`--dir` hint). Append `; skipped <path> (not a store)` for each `.rbd` passed over as not a store (including one with an empty `redirect`). Name the skipped `~/.rbd` as not adopted and point at `RBD_DIR`/`--dir` only when the walk actually reached `$HOME` and D9 rejected it (E10); a walk stopped at a repository root before reaching home names nothing (E9). Hints are case-specific: D7 explicit-root `did you mean <dir>/.rbd`, the E10 home skip, and the D2 jj pointer hint.

### 3.1 `config.yaml` (D11)

A strict flat YAML subset: one `key: value` per line, `#` comments and blank lines allowed, no nesting, empty values and values containing `:` or `#` double-quoted. Keys are `schema_version`, `prefix`, `remote` and `branch`; `schema_version` and `prefix` are required (`prefix` matches the ADR 0017 prefix rule; exit 2 otherwise), `remote` defaults to `""` and `branch` to `rbd-data`. Unknown keys are ignored on read and preserved on rewrite. A `schema_version` newer than supported is a validation error (exit 6, code `validation`). Tests create stores through one `Config::write()` helper in rbd-core, with a couple of hand-written-file tests.

### 3.2 `rbd init` (D12-D15)

`init` resolves first: it runs the resolver (or the explicit `--dir`/`RBD_DIR` rule, with the named directory as the target and one-level redirect) and a found store anywhere is a rerun (`store already exists at <store>`, plus `(redirected from <stub>)` when a redirect was followed, exit 0, nothing written; the differing `--prefix`/`--remote` rule applies to that found store). Only when resolution finds nothing does it compute the placement path and create there: the primary root (`<parent of common>/.rbd`, or `<common>/.rbd` for a true bare repository, or `<primary root>/.rbd` for a jj secondary), or `<cwd>/.rbd` outside any repository. `--dir`/`RBD_DIR` names the store directory itself (no `.rbd` suffix, no layout lookup): missing or empty is created, an existing store is a rerun, an existing non-empty non-store exits 2 with the D7 hint, and a runtime hint notes that `--dir` creates a separate store. Default prefix is the store's parent directory name lowercased, ASCII letters and digits only, first 8, else `rbd`; `--prefix` must pass the ADR 0017 prefix rule, exit 2 otherwise. An existing non-empty non-store directory at the placement path exits 2; a `.rbd` containing only a `redirect` whose target is missing or not a store exits 2 with `this directory redirects to X, which is not a store` (a working redirect is a rerun via the resolver).

Remote (D14): `--local` with `--remote` is exit 2; `--local` overrides an inferred `remote.origin.url` (remote `""`); `--remote` beats the inferred origin; otherwise the URL comes from the project repository's `remote.origin.url` (through the probe, common directory for a bare container), else local-only. A relative local-path URL is resolved against the project root and stored absolute. `data/` is an independent single-branch repository with fetch refspec `+refs/heads/rbd-data:refs/remotes/origin/rbd-data` and local config `merge.rbd.driver = rbd merge-driver %O %A %B %P`. `git ls-remote --heads <url> rbd-data` decides: output means fetch and check out; empty output means create the orphan `rbd-data` branch; non-zero means `remote_unavailable` (exit 7, retryable), nothing created. `init` never pushes; `rbd sync` publishes a new branch. `config.yaml` stores only the remote name; the URL stays in the data repository's git config. Remote git commands (`ls-remote`, `fetch`, and later `push`) strip only repository-routing environment variables (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_COMMON_DIR`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`, `GIT_NAMESPACE`, `GIT_PREFIX` and similar), so the user's git config (`url.insteadOf`), credential helpers and ssh environment still apply (I37); local data-repository commands and resolution probes keep the strict scrub of the full routing list, including `GIT_CONFIG*`.

Prefix adoption (D12): after checkout, read top-level `Issue/*.md` file names on the branch (no store open); a stem is counted when it parses as an Issue id through the shared splitter (`parse_id`), a child stem counting under its parent prefix, and stems that do not parse as an Issue id (such as `index.md` or gate-, comment- and wisp-shaped stems) are ignored. A single prefix is adopted; mixed prefixes adopt the most common (ties alphabetically first) with a warning of the counts on stderr; a branch with no issues derives from the directory; a disagreeing `--prefix` warns and wins, leaving existing ids untouched. `prefix_source` is `flag`, `adopted`, `derived`, or `config` on a rerun (nothing is decided on a rerun; the source is never stored in `config.yaml`).

Orphan root commit (D15): fixed author and committer `rbd <rbd@localhost>`, date `1970-01-01T00:00:00Z`, message `rbd: initialize data store`, and fixed contents: `data/.gitignore` exactly `.relate/`, `.relate.lock`, `.relate.writer`, `Wisp/`, `index.md`, `log.md`, `**/index.md`; `data/.gitattributes` exactly `*.md merge=rbd -text eol=lf`; `data/ontology.yaml` exactly the committed vault ontology of ADR 0007. Identity, dates and behaviour are set explicitly and isolated from user config (`commit.gpgsign=false`, no hooks, `core.autocrlf=false`, `core.safecrlf=false`), so init works with no git identity configured. A test asserts the literal root hash.

Staging (D13): build the store in `<store>.tmp-<pid>` beside the target and rename it into place last. Failure or interruption removes only the staging directory. Each staging directory holds a transient sibling lock file, `<stage>.lock` beside it, locked by its init until it commits or rolls back: leftover cleanup removes only unlocked leftovers, and a build whose staging directory vanished under it re-runs the cleanup and retries once. A concurrent init that loses the rename treats it as already exists (rerun, no changes). Leftover `<store name>.tmp-*` directories (`.rbd.tmp-*` for an automatic store, the named directory plus `.tmp-*` for an explicit one) are ignored by resolution and removed by the next init. The empty explicit-directory case on Windows is handled without renaming over an existing directory. Rerun never modifies anything; if `--prefix`, `--remote` or `--local` differs from the recorded value, exit 2 with `store exists with prefix X; edit config.yaml to change it` (and the remote equivalent).

Rerun comparison (D16): compare explicit flags only; an inferred `remote.origin.url` is never an implied `--remote` on a rerun (inference happens once, at creation), so a rerun with no flags is always clean, even from a repository with an origin after a `--local` store. Resolve a relative `--remote` against the project root and canonicalise local paths before comparing with the URL in the data repository's git config; other URLs compare as exact strings after trimming one trailing `/`; compare unredacted values. `--remote X` differs when it does not equal the recorded URL or the store is local-only; `--local` differs when the recorded remote is non-empty; an equal flag is clean. A difference exits 2: the prefix message is `store exists with prefix X; edit config.yaml to change it`, and the remote message says to change the data repository's `origin` remote and `config.yaml`'s `remote` (the URL lives in the data repo's git config), with URLs redacted.

## 4. `rbd where`

Text form: one `label: value` line per field in the order store, data, prefix, kind, resolved_by, cwd; the `redirected_from` line appears only when a redirect was followed (the JSON always includes the field, `null` when none). `--json` gives the envelope with:

```json
{
  "store": "/work/rbd/.rbd",
  "data": "/work/rbd/.rbd/data",
  "prefix": "rbd",
  "kind": "linked_worktree",
  "resolved_by": "git_common_dir",
  "redirected_from": null,
  "cwd": "/work/rbd/main/crates"
}
```

`kind`: `primary`, `linked_worktree`, `bare_repository`, `jj_workspace`, `outside_repo`. `resolved_by`: `explicit`, `walk_up`, `git_common_dir`, `extended_walk`, `jj_pointer`. Paths are absolute and canonical. `where` is the debugging tool for "why did it pick that store".

## 4b. `rbd init` output (D16)

`--json` gives the envelope with `store`, `data`, `prefix`, `branch`, `remote` (redacted URL or `null`), `sync_available`, `created` (`false` on a rerun) and `prefix_source` (`flag`, `adopted`, `derived` or `config`):

```json
{
  "store": "/work/rbd/.rbd",
  "data": "/work/rbd/.rbd/data",
  "prefix": "rbd",
  "branch": "rbd-data",
  "remote": "https://***@github.com/org/repo.git",
  "sync_available": true,
  "created": true,
  "prefix_source": "derived"
}
```

Those eight fields are the whole JSON object: `InitOutcome` also carries `redirected_from`, the pointer stub a rerun followed, marked `#[serde(skip)]` so it never appears in JSON, and the text form of a rerun is the only place that reads it, for the `(redirected from <stub>)` suffix.

Text form of a first run: `initialized rbd store at <store> (prefix <p>)`, then `sync is available via <redacted URL>` when the store has a remote and `sync is unavailable (no remote configured)` when it is local-only. Rerun: `store already exists at <store>` and exit 0, appending `(redirected from <stub>)` when a redirect was followed, and a hint that `--dir` creates a separate store when the store was found by resolution. Warnings go to stderr; the result line goes to stdout. Any shown `http`/`https` URL replaces the whole userinfo with `***` (`https://***@host/path`); ssh forms are unchanged; the same redaction applies to error messages and to git stderr inside `remote_unavailable`, while real URLs are compared internally.

## 5. Fixture layouts

Every scenario runs in a fresh temporary directory `T`; nothing outside `T` is read or written, and the harness removes `GIT_*` variables (and sets `HOME` where a scenario says so). Stores are created through one `Config::write()` helper in rbd-core, with a couple of scenarios hand-writing `config.yaml`. No test needs the `jj` binary: jj layouts are hand-built directories.

| Layout | Shape | How it is built |
|---|---|---|
| **A** ordinary | `T/A` with `.git/` and `sub/deep/`; linked worktree at `T/A-wt` | `git init`, one commit, `git worktree add` |
| **A2** nested worktree | linked worktree at `T/A/.worktrees/wt` | `git worktree add` |
| **B** bare container (the `rbd` layout) | `T/B/.git` with `core.bare=true`; linked worktrees `T/B/main`, `T/B/feat` | `git init`, commit, `git config core.bare true`, `git worktree add --detach main`, `git worktree add feat` |
| **C** true bare | `T/C.git` (bare); linked worktree `T/C-wt` | `git init --bare`, then add a worktree |
| **N** nested repo | layout A with a second repository at `T/A/vendor/inner` | `git init` inside it |
| **X** no repository | `T/X`, a plain directory | `mkdir` |
| **J1** colocated jj | layout A plus an empty `.jj/` beside `.git/` | `mkdir .jj` |
| **J2** jj in the container layout (the `pi-whetstone` layout) | layout B where `main` and `feat` also hold `.jj/`; `main/.jj/repo` is a directory, `feat/.jj/repo` is a file containing `../../main/.jj/repo`; both keep their `.git` file (`gitdir: <abs>/.git/worktrees/main`, and a relative `gitdir: ../.git/worktrees/feat`, as observed) | git worktrees first, then the `.jj` files; `feat` is also the colocated-secondary case (linked worktree plus `.jj/repo` file) |
| **J3** jj without git | `T/J/main/.jj/repo` (a directory) and `T/J/ws/.jj/repo` (a file containing `../../main/.jj/repo`); no `.git` anywhere | files only |

## 6. Scenarios

Unless stated, the exit code is 0. "Store" is relative to `T`.

### E: explicit, walk-up and the home directory (layout A with a store at `A/.rbd`)

| ID | Setup and cwd | Expected | `resolved_by` | `kind` |
|---|---|---|---|---|
| E1 | cwd `A` | `A/.rbd` | walk_up | primary |
| E2 | cwd `A/sub/deep` | `A/.rbd` | walk_up | primary |
| E3 | cwd `A/.rbd` and `A/.rbd/data/Issue` (D5) | `A/.rbd` | walk_up | primary |
| E4 | `RBD_DIR=A/.rbd`, cwd `A/sub` | `A/.rbd` | explicit | primary |
| E5 | `RBD_DIR=T/missing` | exit 3, `no store found at ... (set by RBD_DIR)`; no fallback although `A/.rbd` exists | | |
| E6 | `RBD_DIR=A` (a project root holding the store) | exit 3 with the "did you mean `A/.rbd`" hint | | |
| E7 | `RBD_DIR=T/missing` and `--dir A/.rbd` | `A/.rbd` (the flag wins) | explicit | primary |
| E8 | a broken `A/sub/.rbd` (no `config.yaml`, no `redirect`), cwd `A/sub` | `A/.rbd`; the broken directory is skipped | walk_up | primary |
| E9 | `HOME=T/h`, store `T/h/.rbd`, repository `T/h/proj` without a store, cwd `T/h/proj` | exit 3, exactly `no rbd store found from <cwd>; run rbd init`; the message must NOT name `~/.rbd` (the walk stopped at the repository root before reaching home) | | |
| E10 | same `HOME`, plain directory `T/h/plain`, cwd there | exit 3, names the skipped `~/.rbd` as not adopted and points at `RBD_DIR`/`--dir` | | |
| E11 | `HOME=T/h` is itself a repository (dotfiles) with a store `T/h/.rbd`, cwd `T/h/sub` | `T/h/.rbd` | walk_up | primary |
| E12 | `HOME=T/h`, a store at `T/.rbd` above home, cwd `T/h/plain` | exit 3 (the walk ends at home) | | |
| E13 | `HOME=T/h`, plain directory `T/x` outside home, a store at `T/.rbd`, cwd `T/x` | `T/.rbd` | walk_up | outside_repo |
| E14 | cwd reached through a symlink (a macOS `/var` versus `/private/var` style link; a junction on Windows) to `A/sub` | `A/.rbd`, printed as the canonical path | walk_up | primary |
| E15 | `GIT_DIR` and `GIT_WORK_TREE` set in the environment to an unrelated repository, cwd `A-wt` (see W1) | same result as W1 | git_common_dir | linked_worktree |

### W: git worktrees and bare repositories

| ID | Layout and cwd | Expected | `resolved_by` | `kind` |
|---|---|---|---|---|
| W1 | A with linked worktree, cwd `A-wt` (store `A/.rbd`) | `A/.rbd` | git_common_dir | linked_worktree |
| W2 | same, cwd `A-wt/sub` | `A/.rbd` | git_common_dir | linked_worktree |
| W3 | A2, cwd `A/.worktrees/wt` | `A/.rbd` | git_common_dir | linked_worktree |
| W4 | A2 with a store at `A/.worktrees/.rbd` and none at `A/.rbd` | `A/.worktrees/.rbd` | extended_walk | linked_worktree |
| W5 | B (store `B/.rbd`), cwd `B` | `B/.rbd` | walk_up | bare_repository |
| W6 | B, cwd `B/main` | `B/.rbd` | git_common_dir | linked_worktree |
| W7 | B, cwd `B/main/x/y` and `B/feat` | `B/.rbd` from every directory | git_common_dir | linked_worktree |
| W8 | B with a stray store `B/main/.rbd` | `B/main/.rbd` (D8) | walk_up | linked_worktree |
| W9 | C (store `C.git/.rbd`), cwd `C.git` (git prints `.`; the name of the absolute path is not `.git`) | `C.git/.rbd` | walk_up | bare_repository |
| W10 | C, cwd `C-wt` | `C.git/.rbd` | git_common_dir | linked_worktree |
| W11 | N, inner repository without a store, cwd `A/vendor/inner` | exit 3 (an inner repository does not inherit the outer store) | | |
| W12 | N with a store `A/vendor/inner/.rbd` | `A/vendor/inner/.rbd` | walk_up | primary |
| W13 | A and B built under a directory whose name has spaces and non-ASCII characters | same results as E2 and W6 | | |
| W14 | B with a store created by `rbd init` (so `B/.rbd/data` is its own git repository), cwd `B/.rbd/data/Issue` (D5) | `B/.rbd` (the D5 hit derives `kind` from the project, not the data clone) | walk_up | bare_repository |

### J: jujutsu (no `jj` binary needed)

| ID | Layout and cwd | Expected | `resolved_by` | `kind` |
|---|---|---|---|---|
| J1 | J1 (colocated), cwd `J` and `J/sub`, store `J/.rbd` | `J/.rbd` | walk_up | primary |
| J2 | J2 (store `B/.rbd`), cwd `main`, `feat` and subdirectories. `feat` keeps its `.git` file (linked worktree) and has `.jj/repo` as a file, so this is the colocated-secondary case: git wins | `B/.rbd` from every directory | git_common_dir | linked_worktree |
| J3 | J2 with `feat`'s `.git` file removed, cwd `feat`. Git answers from the bare container, but D2 ignores that answer inside the secondary workspace; the pointer names `main`, then step 3 is applied from `main` | `B/.rbd` | jj_pointer | jj_workspace |
| J4 | J3 (no git; store `J/main/.rbd`), cwd `J/ws` and `J/ws/sub` | `J/main/.rbd` | jj_pointer | jj_workspace |
| J5 | J3, cwd `J/main` | `J/main/.rbd` | walk_up | jj_workspace |
| J6 | J3 with the pointer written as an absolute path | same as J4 | jj_pointer | jj_workspace |
| J7 | J3 with the pointer naming a missing primary | exit 3, the message names the pointer and `jj git colocation enable` | | |
| J8 | J3 with no store anywhere, cwd `J/ws` | exit 3 `no rbd store found...; run rbd init` | | |

### R: redirects

| ID | Setup | Expected | `resolved_by` |
|---|---|---|---|
| R1 | `A/.rbd` is a stub whose `redirect` holds `../shared/.rbd` (relative to the project root `A`), and `T/shared/.rbd` is a store | `T/shared/.rbd`, `redirected_from = A/.rbd` | walk_up |
| R2 | the same with an absolute path | same | walk_up |
| R3 | `redirect` begins with a blank line and `#` comments before the path | same | walk_up |
| R4 | `RBD_DIR=A/.rbd` where `A/.rbd` is a stub (D7) | `T/shared/.rbd` | explicit |
| R5 | the target store also contains a `redirect` file | the target is used; a warning goes to stderr; the second redirect is ignored | walk_up |
| R6 | the target holds no `config.yaml` (it is another stub) | exit 3, `redirect target is not a store`, names the target | |
| R7 | the target directory does not exist | exit 3, names the target | |
| R8 | an empty `redirect` file | the directory is skipped as not a store | |

### O and I: other and `rbd init` placement

| ID | Setup | Expected |
|---|---|---|
| O1 | layout X, `HOME` elsewhere, no store anywhere | exit 3, `no rbd store found from <cwd>; run rbd init` |
| I1 | A, `init` from `A/sub` | creates `A/.rbd` (`config.yaml`, `lock`, `conflicts.jsonl`, `data/`, and `.gitignore` containing `*`); `git status` in `A` shows nothing new |
| I2 | A with linked worktree, `init` from `A-wt` | creates `A/.rbd` (never inside the worktree) |
| I3 | B, `init` from `B` and from `B/main` | creates `B/.rbd`, beside the worktrees |
| I4 | C, `init` from `C-wt` | creates `C.git/.rbd` |
| I5 | J3, `init` from `J/ws` | creates `J/main/.rbd` |
| I6 | J1, `init` from `J` | creates `J/.rbd`; the self-ignoring `.gitignore` keeps it out of git |
| I7 | X, `init` from `T/X` | creates `T/X/.rbd`; sync reports unavailable |
| I8 | rerun `init` in any of I1 to I7 | no change, exit 0, says `store already exists at <store>`, `created: false`, `prefix_source: config` |
| I9 | local bare remote that cannot be reached (a missing path) with `--remote` | exit 7, code `remote_unavailable`, `retryable: true`, message contains git's stderr and `rbd init --local`; no store directory or staging directory left |
| I10 | local bare remote with no `rbd-data` branch, `init` | orphan `rbd-data` branch created with the deterministic root commit and not pushed; remote `origin` configured; `sync_available: true`; `prefix_source: derived` |
| I11 | local bare remote whose `rbd-data` branch holds issues with prefix `abc` | `prefix: abc`, `prefix_source: adopted`; branch notes and history preserved |
| I12 | same with issues `abc` (2) and `xyz` (1), and a tie (1 each) | most common adopted (`abc`); a tie adopts the alphabetically first; warning with counts on stderr; exit 0; `adopted` |
| I13 | remote `rbd-data` branch with no `Issue/*.md` notes | prefix derived from the directory (`derived`) |
| I14 | I11 plus `--prefix zzz` | warning on stderr; `prefix: zzz`, `prefix_source: flag`; existing issue files unchanged |
| I15 | rerun `init` after I1 to I8, `--json` | no change, exit 0, `created: false`, `prefix_source: config` |
| I16 | rerun with a different `--prefix` | exit 2, `store exists with prefix <X>; edit config.yaml to change it`; nothing modified |
| I17 | rerun with a different `--remote`, or `--local` against a recorded remote | exit 2, the remote equivalent message; nothing modified |
| I18 | `init --local` in a repository whose `remote.origin.url` is set | `remote: ""`, `sync_available: false`, local-only store with no data remote |
| I19 | `init --remote <relative local path>` on a repository with an inferred origin, and `--remote <url>` | `--remote` beats the inferred origin; the relative path is resolved against the project root and stored absolute in the data repo git config; `config.yaml` records only the remote name |
| I20 | `init --local --remote <url>` | exit 2 `usage`; nothing created |
| I21 | `init --dir <missing>` from a repository subdirectory, and with `RBD_DIR` | store created at the named directory itself (no `.rbd` suffix); default prefix from its parent name; inferred remote from the project repository found from cwd |
| I22 | `init --dir <project root that holds a .rbd store>` | exit 2 with the D7 hint `did you mean <dir>/.rbd` |
| I23 | `init` at the placement path when `.rbd` exists and is non-empty and not a store; and when `.rbd` holds only a `redirect` file whose target is missing or not a store | exit 2; the broken-redirect case says `this directory redirects to X, which is not a store`; nothing modified |
| I24 | leftover `<store name>.tmp-<pid>` beside the target, then `where` and `init`; and a failing init | resolution ignores `<store name>.tmp-*`; the next `init` removes leftovers; failed init removes only its staging directory and leaves pre-existing content untouched; a concurrent init that loses the rename returns the rerun result (already exists, no changes) |
| I25 | two independent `init` runs; and `init` with no git identity and hostile user config (`commit.gpgsign=true`, hooks, `core.autocrlf=true`) | same root commit hash (literal pinned in the test); commit succeeds isolated from user config; message `rbd: initialize data store` |
| I26 | `init --dir <empty existing dir>` on every platform including Windows | store created in that directory without renaming over an existing directory; rerun says already exists |
| I27 | `init` with no remote (layout A), JSON and text | `remote: null`, `sync_available: false`; text prints `sync is unavailable (no remote configured)` |
| I28 | a worktree-local store `B/main/.rbd` and no `B/.rbd`; `init` from `B/main` | rerun at `B/main/.rbd`, exit 0, nothing written, no `B/.rbd` created |
| I29 | an existing store `A/.rbd`; `init` from `A/sub` | rerun at `A/.rbd`, exit 0, no new store under `A/sub` |
| I30 | a working redirect: `A/.rbd` is a stub redirecting to `shared/.rbd`, `init` from `A` (and `--dir A/.rbd`) | rerun at `shared/.rbd` with `(redirected from A/.rbd)`, exit 0, nothing written |
| I31 | a broken redirect at the placement path: `A/.rbd` redirects to a missing or non-store target, `init` from `A` | exit 2 with `this directory redirects to X, which is not a store`; nothing created |
| I32 | rerun `init` with no flags from a repository with `remote.origin.url` set, for a store created with `--local` | clean rerun, exit 0, nothing written (inference never applied on rerun) |
| I33 | rerun `init --remote <relative local path>` pointing at the same remote | relative path resolved against the project root and canonicalised, equal to the recorded URL: clean, exit 0 |
| I34 | rerun `init --remote <same URL with a trailing `/`>`, and with a differing URL | trailing slash is clean, exit 0; differing URL exits 2 with the remote change message; URLs redacted in output |
| I35 | rerun `init --local` when the recorded remote is non-empty; rerun `init --remote <url>` on a local-only store | exit 2 each, remote change message naming the data repo's `origin` remote and `config.yaml`'s `remote`; nothing modified |
| I36 | rerun comparison with credentials in the recorded URL, and a redacted display form (unit test) | equal unredacted URLs compare equal; the redacted `https://***@...` form is not equal to the real URL |
| I37 | `init --remote <alias>` where `<alias>` only resolves through the user's git config rewrite (`GIT_CONFIG_COUNT=1`, `GIT_CONFIG_KEY_0=url.<real>.insteadOf`, `GIT_CONFIG_VALUE_0=<alias>`) | `ls-remote` and `fetch` honour the rewrite: init succeeds, adopts the branch prefix and fetches the branch; the data repo records the URL as given |

### C: config.yaml

| ID | Setup | Expected |
|---|---|---|
| C1 | a store whose `config.yaml` has `schema_version: 2` | exit 6, code `validation` |
| C2 | a `config.yaml` missing `prefix`, and one missing `schema_version` | exit 6, code `validation` |
| C3 | a minimal hand-written `config.yaml` with only `schema_version: 1` and `prefix: rbd` | the store resolves; `remote` defaults to `""` and `branch` to `rbd-data` |
| C4 | `config.yaml` with unknown keys, and a `Config` parse/render round-trip | unknown keys are preserved on rewrite; empty values and values containing `:` or `#` round-trip quoted (unit test) |

### T: CLI output, prefix validation and redaction

| ID | Setup | Expected |
|---|---|---|
| T1 | `where --json` and text form with no redirect | JSON has `redirected_from: null`; text has no `redirected_from` line |
| T2 | `init --json` first run and rerun | fields `store`, `data`, `prefix`, `branch`, `remote`, `sync_available`, `created`, `prefix_source`; rerun `prefix_source` is `config` |
| T3 | a warning case (R5 redirect chain or I14 prefix disagreement) | warning on stderr; result/JSON on stdout; exit code per the scenario |
| T4 | `init --prefix a-b`, `--prefix AB` and `--prefix ""` | exit 2 `usage`; nothing created |
| T5 | URLs `https://token@host/repo.git` and `https://user:password@host/repo.git` in text, JSON and an error message | shown as `https://***@host/repo.git`; the data repo git config keeps the real URL |
| T6 | ssh forms `git@host:path` and `ssh://git@host/path`, and a git stderr string embedded in `remote_unavailable` | ssh forms unchanged; URL userinfo in git stderr redacted to `https://***@...`; internal comparison uses the real URL (unit tests) |

## 7. Acceptance for the implementation bead

- Every scenario ID above is a test, table driven from one list, run on macOS, Linux and Windows. A scenario that cannot run somewhere is skipped by name with a message, never silently.
- Every rule in sections 3, 3.1, 3.2 and 4b is covered: step 1 (E4 to E7, R4), step 2 (E1 to E3, E8 to E14, W14), step 3 (W1 to W3, W6 to W10, E15), step 4 (W4), step 5 (J2, J3 to J8), step 6 (R1 to R8), step 7 (O1, E6, E9, E10, J7, J8), config.yaml (C1 to C4), output/validation/redaction (T1 to T6), init (I1 to I37).
- The fixture generator is a Rust test helper in the workspace, not a script, and builds layouts A, A2, B, C, N, X, J1, J2 and J3 with real `git`.
- Optionally verify manually, with `jj` 0.46 or later installed, that `jj workspace add --no-colocate` produces the J3 pointer layout; no test depends on it.
- No test reads or writes outside its temporary directory; remote tests use a local bare remote created inside it, never the network.
- Init tests assert the deterministic root commit hash literally and prove two independent inits produce the same hash; `init` works with no git identity and hostile user git config.
- Config unit tests cover the strict flat YAML subset, unknown key preservation, defaults and the newer-`schema_version` error; symbol-level tests cover URL redaction on text, JSON, error messages and embedded git stderr, plus ssh forms unchanged.
- Store creation in tests goes through one `Config::write()` helper, with a couple of hand-written-file tests.
