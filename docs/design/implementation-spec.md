# rbd implementation specification

Status: draft for review. Date: 2026-12-22. Companion to the rbd (relate beads) PRD. Where the two differ, this document wins for implementation detail; the PRD wins for scope and intent.

Verified inputs: relate source at commit 18f0b04b and the relate-db 1.7.0 Python package (markdown mode tested); bd source at commit d021f43ba0 (workspace resolution read directly). Spike 0 (`spikes/0-rust-binding/RESULTS.md`) verified the markdown codec through relate 1.7.0 from crates.io.

## 1. Language, repository and build

**Language: Rust.** Relate is written in Rust, so rbd links the engine in-process: no cgo, no C layer, one static binary per platform. Spike 0 passed and is recorded in `docs/ADRs/0001-implementation-language-and-binding.md` (evidence in `spikes/0-rust-binding/RESULTS.md`); the Go fallback is dropped.

**Spike 0 pass criteria (all must hold for Rust):**
1. A Rust program outside the relate repository can depend on the relate engine crate (git dependency or crates.io) and open a markdown-codec store through `OpenOptions::snapshot_codec`.
2. It can create two issues, one BLOCKS edge, run the ready query from section 4 and read the result as typed values.
3. The build works on macOS and Linux without extra system libraries, and Windows is not ruled out.

Spike 0 met all three (2026-12-22). Had any failed, the fallback was Go with the cgo client (`clients/go`, native library from the release archive) with its distribution cost noted.

**Repository layout** (`~/Projects/_ai/rbd`, a bare repository with the working copy in `main/`):

- `crates/rbd-core`: model, id generation, store access, readiness, claims, sync, merge, validation. Every operation lives here.
- `crates/rbd-cli`: argument parsing and output formatting only. Produces the `rbd` binary.
- `crates/rbd-mcp`: the MCP server over stdio, a second thin front end over `rbd-core`.
- `docs/`: this specification, the PRD export, and a changelog of decisions.
- `tests/`: integration tests that drive the built binary against temporary stores and temporary git repositories.
- `AGENTS.md`: build, test and style commands for agents.

Dependencies: relate from crates.io, pinned as `relate = { version = "1.7.0", default-features = false }` (ADR 0001: only the markdown codec is used, so parquet, arrow and the tree's one C dependency, `zstd-sys`, stay out), opened with `snapshot_codec: Some(SnapshotCodecKind::Markdown)` and `markdown_body_properties: Some(MarkdownBodyProperties::parse("description,design,acceptance,notes"))`; a command-line parser; serde and serde_json; a hash crate for ids; an MCP SDK crate (rmcp or equivalent, chosen in the MCP milestone); `git` and `gh` invoked as subprocesses. No async runtime unless the MCP SDK requires one, and then only inside `rbd-mcp`.

**CI:** format, lint and test on macOS, Linux and Windows for every change. A weekly job runs the relate regression suite (section 9) against the latest relate release and opens an issue on failure. Releases publish one archive per platform plus a one-command installer.

**Pinning:** `Cargo.lock` pins the relate version. Upgrading it is a deliberate change that must pass the relate regression suite.

## 2. Store resolution (verified against bd)

The full algorithm, decisions and 70-odd test scenarios are in `store-resolution-tests.md` (decided in ADR 0003); this section is the summary. rbd follows bd's resolution (read from bd's source) with `.rbd` in place of `.beads`, and departs from it only where noted.

1. **`--dir`, then `RBD_DIR`.** Authoritative. The named directory (after following a redirect) must be a store, otherwise rbd reports "no store found" and does not walk up or fall back. If it names a project root that holds a `.rbd` store, the error says so.
2. **Walk up** from the current directory to the boundary, checking each directory for `.rbd`. A working directory inside a store (for example `.rbd/data/Issue/`) resolves to that store. The boundary is the worktree root for a linked worktree, the secondary workspace root for a jj secondary workspace whose git answer is ignored (step 5), and the repository root otherwise. The walk ends at the account home directory: `~/.rbd` is never accepted and nothing above `$HOME` is adopted, unless the repository root is the home directory itself. The skipped `~/.rbd` is named in the no-store error only when the walk actually reaches `$HOME` and D9 rejects it; a walk stopped at a repository root before home names nothing.
3. **Shared location through git.** Ask git for the common git directory (`git rev-parse --git-dir --git-common-dir`, relative output resolved by rbd, git's routing environment variables removed). If the common directory is named `.git`, the shared store is `<parent of .git>/.rbd`. Otherwise, as in a true bare repository, it is `<common dir>/.rbd`. A git answer of bare container or plain repository from inside a jj secondary workspace does not count (step 5).
4. **Extended walk** from the worktree root up to the main repository root.
5. **jj pointer resolution.** rbd never runs `jj` and reads only `.jj/repo`. A jj secondary workspace is the nearest ancestor whose `.jj/repo` entry is a file. When git does not report a linked worktree from inside it, git's repository-root answer (a bare container or plain repository) does not count: the boundary is the secondary root, the pointer names the primary's `.jj/repo` (the primary root is two levels above it), and the primary is resolved by probing from the primary root with the step 3 rule (fallback `<primary root>/.rbd`); `kind = jj_workspace`, `resolved_by = jj_pointer`. A linked-worktree answer (colocated secondary workspace, jj 0.46 or later) lets git win with `kind = linked_worktree`. A primary workspace (`.jj/repo` is a directory) uses the normal git answer. An unresolvable pointer exits 3 naming the pointer and says to run `jj git colocation enable` (jj 0.46 or later) or set `RBD_DIR`.
6. **Redirects.** A `.rbd` with no `config.yaml` and a `redirect` file (one path, relative to the project root, `#` comments allowed) is followed one level.
7. **Nothing found.** Exit 3 with exactly `no rbd store found from <cwd>; run rbd init` (no `RBD_DIR`/`--dir` hint), appending any `.rbd` passed over as not a store. Hints are case-specific: the D7 explicit-root `did you mean <dir>/.rbd`, the E10 home skip naming `~/.rbd` as not adopted and pointing at `RBD_DIR`/`--dir`, and the D2 jj pointer hint.

Consequences:

- With the layout used for `rbd` and `pi-whetstone` (a top-level folder holding `.git` and worktrees such as `main/`), the store is `<top-level folder>/.rbd`. It sits beside the worktrees, not inside any of them. `rbd init` writes `.rbd/.gitignore` containing `*`, so the store ignores itself in git and jj and no file outside `.rbd` is edited.
- **The PRD said "the primary checkout's `.rbd`". That is wrong for bare-repository layouts and is replaced by this rule.**
- **Deliberately simpler than bd:** rbd has no per-worktree store (it never creates one; an existing one is found first by the walk-up and `doctor` warns about it) and no separate-database mode.
- **Jujutsu:** rbd never runs `jj`. A colocated workspace is a git repository or worktree with `.jj` beside `.git`, so the git rules apply; since jj 0.46 secondary workspaces are colocated worktrees too and git wins (`linked_worktree`). In the `rbd` and `pi-whetstone` layout `main/` is a git linked worktree that is also a jj workspace and the store is `rbd/.rbd`, beside `main/`. Older or `--no-colocate` secondary workspaces (`.jj/repo` is a file) use the pointer rule in step 5, even when they sit inside a bare container whose git answer would otherwise apply; a pointer that cannot be resolved exits 3 with a hint to run `jj git colocation enable` or set `RBD_DIR`.
- `rbd where` prints: store path, data checkout path, issue prefix, `kind` (primary, linked_worktree, bare_repository, jj_workspace, outside_repo), `resolved_by` (explicit, walk_up, git_common_dir, extended_walk, jj_pointer) and the working directory; the text form prints `redirected_from` only when a redirect was followed. With `--json` the same fields, `redirected_from` always present (`null` when none), and the canonical paths.

## 3. Store layout

```
<shared>/.rbd/
  config.yaml          strict flat YAML subset: schema_version, prefix, remote (name, "" when none), branch
  lock                 advisory lock file (section 8); relate's own writer lock is data/.relate.writer
  conflicts.jsonl      merge conflicts reported but not fatal
  .gitignore           contains `*`: the store never appears in the project's git or jj status
  data/                the relate markdown vault AND a git working tree
    .git               independent single-branch repository of the project remote, branch rbd-data
                       (not a git worktree, so `git worktree list` and jj never see it)
    .gitignore         .relate/  .relate.lock  .relate.writer  Wisp/  index.md  log.md
                       **/index.md   (relate also writes a per-label index, e.g. Issue/index.md)
    .gitattributes     *.md merge=rbd -text eol=lf
    ontology.yaml      the committed vault ontology: the labels and relationship types (ADR 0007)
    Issue/<id>.md
    Gate/<id>.md
    Comment/<id>.md
    Memory/<key>.md
    Wisp/<id>.md       local only, never committed
    .relate/           relate's WAL and manifest: a disposable cache
```

Rules established by testing:

- Notes are written only at checkpoint, so every command ends by closing the store.
- `.relate/` is never committed. If it is missing or damaged, deleting it and reopening rebuilds the store from the notes. The committed `ontology.yaml` is what makes that rebuild work when the notes carry property-bearing edges: relate 1.7.0 fails closed when a relationship type has only map-form entries and no vault file declares the type (ADR 0007).
- Notes with links to missing notes create stub nodes; validation removes them (section 7).
- The vault is created with the body property set to `description`, with `design`, `acceptance` and `notes` as additional body sections (`--markdown-body-properties description,design,acceptance,notes`), so long text reads as prose in the files.

### Store creation and config (ADR 0004)

`config.yaml` is a strict flat YAML subset: one `key: value` per line, comments and blank lines allowed, no nesting, values quoted when empty or containing `:` or `#`. `schema_version` and `prefix` are required (`prefix` matches `^[a-z0-9]+$` with no length cap beyond the 64-character id limit); `remote` defaults to `""` and `branch` to `rbd-data`; unknown keys are ignored on read and preserved on rewrite; a newer `schema_version` is a validation error (exit 6). The default prefix is the store parent directory name lowercased, letters and digits only, first 8, else `rbd`. `init` adopts the prefix used by top-level `Issue/*.md` names on an existing `rbd-data` branch (most common with alphabetical tie-break for mixed prefixes, warning with counts; no issues derives; `--prefix` disagreeing warns and wins; existing ids untouched); `prefix_source` is `flag`, `adopted`, `derived` or `config` (rerun) and is never stored in `config.yaml`.

`rbd init` resolves first: it runs the resolver (or the explicit `--dir`/`RBD_DIR` rule, with the named directory as the target and one-level redirect), and a store found anywhere is a rerun (`store already exists at <store>`, plus `(redirected from <stub>)` when a redirect was followed, exit 0, nothing written). Only when resolution finds nothing does it create at the placement path; `--dir`/`RBD_DIR` names the store directory itself (missing or empty created, existing store rerun, non-empty non-store exit 2 with the D7 hint). It builds in `<store>.tmp-<pid>` beside the target and renames into place last; failure removes only staging, a concurrent init that loses the rename is the rerun result, and leftover `<store name>.tmp-*` directories are ignored by resolution and cleaned by the next init. A staging directory is guarded by a transient sibling lock file, `<stage>.lock`: its init holds the lock while building, and the cleanup that removes leftovers skips a staging directory whose lock is held. An existing non-empty non-store directory at the placement path exits 2; a `.rbd` containing only a `redirect` whose target is missing or not a store exits 2 with `this directory redirects to X, which is not a store`.

Remote: `--local` and `--remote` together is exit 2; `--local` overrides an inferred `remote.origin.url`, `--remote` beats it; otherwise the URL comes from the project repository's `remote.origin.url` (through the git probe, common directory for a bare container), else local-only. A relative local-path URL is resolved against the project root and stored absolute. `git ls-remote --heads <url> rbd-data` distinguishes a present branch (fetch and check out), an absent branch (create the orphan `rbd-data` branch), and an unreachable remote (`remote_unavailable`, exit 7, retryable, nothing created). `init` never pushes; `rbd sync` publishes a new branch. The orphan root commit is deterministic: author and committer `rbd <rbd@localhost>`, date `1970-01-01T00:00:00Z`, message `rbd: initialize data store`, fixed `data/.gitignore`, `data/.gitattributes` and `data/ontology.yaml` contents, committed isolated from user config (`commit.gpgsign=false`, no hooks, `core.autocrlf=false`, `core.safecrlf=false`). A rerun never modifies anything and compares explicit flags only (an inferred `remote.origin.url` is never an implied `--remote` on a rerun): a relative `--remote` is resolved against the project root, local paths canonicalised, other URLs compared exactly after trimming one trailing `/`, always unredacted. A differing flag exits 2: the prefix message is `store exists with prefix X; edit config.yaml to change it`; the remote message says to change the data repository's `origin` remote and `config.yaml`'s `remote`, with URLs redacted. `config.yaml` stores only the remote name; the URL stays in the data repository's git config.

## 4. Data model

**Ids.** Format `<prefix>-<hash>`, where the prefix is set at `rbd init` (lowercase letters and digits; an explicit `--prefix` has no length cap beyond the 64-character id limit, while the derived default is capped at 8 characters) and the hash is the low-order `L` characters of the lowercase base-36 SHA-256 digest (the pure-Rust `sha2` crate) of title, creation time and a random nonce — the last `L` characters of the 50-character left-padded encoding, which are uniform over all 36 values (the leading characters of a 256-bit number are not: the first digit is only 0-6). `L` is the hash length: the smallest value `>= 4` with `36^L >= 1000 * (issues + 1)`, where `issues` is the number of `Issue` nodes in the store before the create (4 characters up to 1,678 issues, 5 up to 60,465, and so on), so a cross-clone collision stays unlikely as a store grows (sync detects a same-id add/add in step 6); a local collision with an existing id still grows `L` by one. The uniqueness check and the create run in the same transaction. Uniqueness is enforced in code, not with a relate `CREATE CONSTRAINT`: a markdown store rebuilt from its notes loses constraints (verified on relate 1.7.0 — `SHOW CONSTRAINTS` is empty after deleting `.relate/` and a duplicate then inserts). Child issues use `<parent id>.<n>`, where `n` is the largest existing child number plus one (1 when there are none), written with a `PARENT_OF` edge from parent to child; the parent must exist (exit 3) and a child id over 64 characters is refused (exit 6). Every id must match `^[a-z0-9][a-z0-9.-]*$` and be at most 64 characters, and is validated before any write. Relate treats names differing only in case as one, and a case collision fails at checkpoint, so ids are always lowercase.

**Id resolution.** Every command that takes an issue id resolves it through one helper in rbd-core (`resolve_issue_id`), after lowercasing the input. Read commands (`show`; later `dep list`, `comment list`) accept the full id, a bare hash without the prefix, or a unique leading prefix of the hash (an abbreviation); a full-id-shaped argument (`<prefix>-<hash>`) never abbreviates. Write commands (`update`, `close`, `reopen`, `create --parent`; later `claim`, `dep add`, `dep rm`) accept only the full id or a bare hash that matches exactly one issue: an abbreviation is never accepted, so a mistyped argument cannot modify an unrelated issue, and an argument that would only resolve by abbreviation is exit 3 saying to use the full id. No match is exit 3; several matches (an ambiguous abbreviation for a read, or a bare hash shared by two issues) are exit 6 with the candidate ids in the message; an input that is not a valid id shape is exit 6 (validation). `validate_id` stays for generated ids.

**Timestamps** are RFC 3339 strings in UTC with millisecond precision and fixed width (for example `2026-12-22T17:52:01.123Z`), so string order is time order. `updated_at` is set on every change and drives merge decisions.

**Labels and properties** (key property `name` holds the id on every label):

| Label | Properties |
|---|---|
| Issue | name, title, status (open, in_progress, blocked, closed, deferred; `blocked` is kept for notes that carry it and is not settable by `update`), type (task, bug, feature, epic, chore), priority (0 to 4), assignee, labels (list), created_at, updated_at, closed_at, close_reason, created_by, claimed_by, claimed_at, external_ref; body sections description, design, acceptance, notes |
| Gate | name, type (human, gh:pr, gh:run), state (pending, passed, failed), repo, target (PR number or run id), checked_at, created_at, updated_at |
| Comment | name, author, created_at; body is the text |
| Memory | name (the key), updated_at; body is the text |
| Wisp | same properties as Issue, label Wisp, never committed |

**The `type` property.** Relate's markdown codec uses the frontmatter key `type` for the label, so a property named `type` is written to the note as `type_property` and read back as `type` (verified on relate 1.7.0; the canonical-form test pins the read-back). Code and queries always say `type`. The one rule that follows: a note must never carry both `type` and a property literally named `type_property`, because relate refuses to write it. The merge driver reads `type_property` as the property `type` and writes it back the same way. A property named `labels` is written the same way, as `labels_property`, and read back as `labels`. Property values may contain newlines: relate writes such a value as a YAML double-quoted escape (`title: "a\nb"`) and reads it back unchanged (verified on relate 1.7.0), so a title or body may contain newlines and a newline in a title is not refused.

**Relationships** (stored in the source note's frontmatter, one list per type):

| Type | Direction | Meaning |
|---|---|---|
| BLOCKS | blocker to blocked | blocked issue is not ready until the blocker is closed |
| WAITS_FOR | waiter to awaited | the waiter is not ready until the awaited issue is closed; same effect as BLOCKS, opposite stored direction, kept separate for display |
| PARENT_OF | parent to child | hierarchy; an issue has at most one parent; descendants of a blocked or deferred ancestor are not ready |
| RELATED | either | informational |
| DISCOVERED_FROM | new to origin | provenance |
| GATES | Gate to Issue | issue is not ready until the gate has passed (`pending` and `failed` both hold it) |
| ON | Comment to Issue | comment belongs to the issue |

BLOCKS, WAITS_FOR, PARENT_OF, RELATED and DISCOVERED_FROM carry `created_at`, `created_by` and optional `metadata` (a JSON string). Comments are separate notes with an ON edge so that two people adding comments never edit the same file.

Every relationship type is declared in the vault's committed `ontology.yaml` (ADR 0007): relate 1.7.0 refuses to load a note whose relationship list holds only map-form (property-carrying) entries when no file in the vault declares that type with a bare wikilink, and every rbd edge write carries properties. The declaration names the labels `Issue`, `Wisp`, `Gate` and `Comment` and covers every endpoint combination of `BLOCKS`, `WAITS_FOR`, `PARENT_OF`, `RELATED` and `DISCOVERED_FROM` over `Issue`/`Wisp` in both directions, plus `GATES` (`Gate` to `Issue`) and `ON` (`Comment` to `Issue`).

**Readiness** is computed, never stored. The full definition, the queries and the test corpus are in `readiness.md` (ADR 0006); this is the summary. A candidate is an Issue with status `open`. It is **blocked** when it has a reason, otherwise **ready**, so the open issues are exactly `ready` plus `blocked`. Reasons:

- `blocker`: a `BLOCKS` edge from an Issue that is not `closed`.
- `awaiting`: a `WAITS_FOR` edge to an Issue that is not `closed`.
- `gate`: a `GATES` edge from a Gate whose state is not `passed`.
- `ancestor`: some ancestor through `PARENT_OF` (any depth) that is not `closed` and has one of the three reasons above.
- `deferred_ancestor`: some ancestor through `PARENT_OF` (any depth) with status `deferred`.

Wisps are never candidates and never block; `RELATED` and `DISCOVERED_FROM` never affect readiness; `in_progress` and `blocked` issues are in neither set. `ready` is the open issues without a reason (queries in `readiness.md` section 3). The earlier single query here matched `WAITS_FOR` in the `BLOCKS` direction, let a failed gate release an issue, and had no rule for closed or deferred ancestors; it is replaced.

**Cycles.** `BLOCKS`, `WAITS_FOR` and `PARENT_OF` together must be acyclic (`readiness.md` section 5): `dep add` refuses an edge that closes a loop, and sync validation reports loops that arrive through a merge.

## 5. Command reference (v0)

Global flags: `--json`, `--dir <path>` (same as `RBD_DIR`), `--actor <name>` (default `RBD_ACTOR`, then the git user name read with the repository-routing scrub — looked up only when neither the flag nor the variable is set — else `unknown`). Exit codes:

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | unexpected failure |
| 2 | usage error |
| 3 | not found (issue, gate, store) |
| 4 | conflict (already claimed, status transition not allowed) |
| 5 | busy (could not take the store lock within the wait) |
| 6 | validation failed (bad id, dangling edge, cycle, merge conflict needing a person) |
| 7 | remote unavailable (a transport failure reaching the remote from `ls-remote`, `fetch` or `push`; retryable) |

**JSON envelope.** Success: `{"ok": true, "data": ...}`. Failure: `{"ok": false, "error": {"code": "conflict", "message": "...", "retryable": false}}`. Error codes: `unexpected`, `usage`, `not_found`, `conflict`, `busy`, `validation`, `remote_unavailable`. `retryable` is true for `busy` and `remote_unavailable`; existing codes and exit numbers are unchanged (exit codes table above). `error` may also carry `details`, an object that is omitted entirely when the error has none to add, so an existing error's bytes do not change: claim and release name another holder's claim (`{"claimed_by", "claimed_at"}`), an unclaimable status (`{"status"}`) and the reasons an open issue is not ready (`{"reasons": ["<id>", ...]}`, ids only, the shape of `blocked_by`); text mode prints the message only (ADR 0010).

**Digest** (returned by list, ready, blocked, MCP reads, and `create --json`): id, title, status, priority, type, assignee, parent, blocked_by (ids). Forward compatible: `parent` (from `PARENT_OF`; when a merged graph leaves an issue with two parents, the lowest parent id) and `blocked_by` (the ids of its direct reasons: non-closed blockers, non-closed awaited issues and gates that have not passed, sorted; `[]` for a closed issue and when there are none; `readiness.md` 3.4) are always present, null and `[]` when unset. **Full issue** (show): every property, the digest fields, an `edges` object with every edge type (`BLOCKS`, `WAITS_FOR`, `PARENT_OF`, `RELATED`, `DISCOVERED_FROM`, `GATES`, `ON`), each `{"out": [...], "in": [...]}` with entries `{id, created_at, created_by, metadata}` sorted by the other end's id, empty arrays when there are none, and `comment_count` (0 until comments arrive); comments only with `--comments`. Edge entries are `{id, created_at, created_by, metadata}` for every type; for `GATES` and `ON`, which store no properties, `created_at`, `created_by` and `metadata` are null.
**Full issue** (show): every property, the digest fields, an `edges` object with every edge type (`BLOCKS`, `WAITS_FOR`, `PARENT_OF`, `RELATED`, `DISCOVERED_FROM`, `GATES`, `ON`), each `{"out": [...], "in": [...]}` with entries `{id, created_at, created_by, metadata}` sorted by the other end's id, empty arrays when there are none (entries for `GATES` and `ON`, which store no properties, have `created_at`, `created_by` and `metadata` as null), and `comment_count` (0 until comments arrive); comments only with `--comments`.
| Command | Behavior |
|---|---|
| `init [--prefix p] [--remote URL] [--local]` | Create the store, data branch and git configuration (design doc sections 3.2 and 4b; ADR 0004). Idempotent: a rerun never modifies anything and reports `store already exists`; `--dir`/`RBD_DIR` names the store directory itself. `--json` data: store, data, prefix, branch, remote, sync_available, created, prefix_source. |
| `where` | Section 2. `--json` data: store, data, prefix, kind, resolved_by, redirected_from (always present, null when none), cwd; text form omits `redirected_from` when absent. |
| `create <title> [-t type] [-p n] [-d text] [--design text] [--acceptance text] [--notes text] [--parent id] [--label l] [--external-ref ref]` | New issue; the text form prints the id, `--json` data is the digest. Defaults: type `task`, priority 2, status `open`. A child (`--parent`) gets `<parent>.<n>` and a `PARENT_OF` edge; a missing parent is exit 3. An empty title, a bad id, an empty label or a child id over 64 characters is exit 6; an unknown type or priority outside 0-4 is exit 2. Labels are stored sorted and deduplicated. |
| `show <id>` | Full issue (`--json` data). A bad id is exit 6, a missing issue exit 3. |
| `list [--status s] [--type t] [--assignee a] [--label l] [--priority p] [--all] [--limit n]` | Digests in a deterministic order: priority, then `created_at`, then id. Closed issues are excluded unless `--status` names a status or `--all` is set. |
| `update <id> [--title ...] [--description ...] [--design ...] [--acceptance ...] [--notes ...] [--status ...] [--priority ...] [--type ...] [--assignee ...] [--add-label l] [--remove-label l] [--external-ref ...]` | Changes fields; sets `updated_at`; `--assignee ""` clears the assignee. `--status` accepts `open`, `in_progress` or `deferred`; `closed` is exit 2 ("use `rbd close`"). Updating a closed issue is exit 4 until it is reopened. Nothing to change is exit 2. |
| `close <id> [--reason text]` / `reopen <id>` | `close` sets status `closed`, `closed_at`, `updated_at` and `close_reason`, and leaves the claim fields; closing an already closed issue is an idempotent no-op (success, `updated_at` untouched). `reopen` requires a closed issue (exit 4 otherwise), sets status `open` and clears `closed_at`, `close_reason`, `claimed_by` and `claimed_at`. |
| `claim <id>` / `release <id> [--force]` | Atomic, inside one transaction, under the exclusive lock. `claim` succeeds only for an `open`, ready issue; same actor again is an idempotent success (`changed:false`); another holder is exit 4 naming the owner; any other status or a not-ready issue is exit 6 with the status or reasons. `release` clears the claim, sets `open` only when the issue was `in_progress` (a deferred or blocked issue keeps its status), and needs `--force` for another actor's claim; a closed issue is exit 6, and an `in_progress` issue held by another actor is the only exit-4 case of `claim` (a closed or deferred issue that still carries a claim is exit 6). `--json` data is the issue's digest plus `changed`; text lines are `claimed <id>` / `already claimed <id>` and `released <id>` / `not claimed <id>`. The failures carry `details` (`claimed_by`, `claimed_at`; `status`; `reasons`), and the message itself names the owner and `claimed_at`. Details: `docs/design/lock-and-claim.md`, ADR 0009, ADR 0010. |
| `dep add <from> <type> <to>` / `dep rm <from> <type> <to>` / `dep list <id>` | Edges; `type` is `blocks`, `waits_for`, `parent_of`, `related` or `discovered_from`, stored from `from` to `to`. `dep add`: a missing issue is exit 3; a Wisp endpoint, a self edge on `related`/`discovered_from`, a second parent, a `parent_of` onto a dotted-id issue from anything but its immediate dotted parent, and any cycle across BLOCKS, WAITS_FOR and PARENT_OF are exit 6 (cycle message `dependency cycle: a -> b -> a`, shortest cycle, nothing written); re-adding an existing edge is a no-op success. `dep rm`: a missing edge is exit 3; removing `parent_of` from a dotted-id issue is exit 6 only when `from` is the dotted parent the id depends on (removing any other `parent_of` edge onto a dotted-id issue is allowed, so a merge's wrong second parent can be repaired). `--json` data for `dep add` and `dep rm` is `{"from": "<full id>", "type": "blocks", "to": "<full id>", "changed": true}` (`changed` is false only for `dep add` of an edge that already exists; always true for `dep rm`); text lines are `added`/`exists`/`removed <from> <type> <to>`; `dep list` returns the issue `edges` object as `show` does; `dep list` on a Wisp id is exit 6 (`dependency commands apply to issues only`), a bare hash matching both an Issue and a Wisp is exit 6 ambiguous, a node that is neither an Issue nor a Wisp is exit 3, and an unknown type is exit 2; `dep add` and `dep rm` set `updated_at` on the `from` issue only and are allowed on closed issues; `dep add` has no metadata flag in v0. Details: `readiness.md` section 5. |
| `ready [--limit n]` / `blocked` | Digests in `list` order (priority, `created_at`, id); `--limit` applies after ordering. `blocked` adds `"reasons": [{"kind": "blocker", "id": "..."}]` to each digest, sorted by (kind, id), kinds `blocker`, `awaiting`, `gate`, `ancestor`, `deferred_ancestor`. |
| `comment add <id> <text>` / `comment list <id>` | Comments. |
| `gate add <issue> --type human|gh:pr|gh:run [--repo r] [--target t]` / `gate check [<id>]` / `gate resolve <id>` | `check` runs the `gh` CLI for gh gates and updates state; human gates are resolved by `resolve`. |
| `wisp create ...` / `wisp promote <id>` | Local-only issues; promote relabels to Issue. |
| `remember <key> <text>` / `recall [<key>]` / `forget <key>` | Memories. |
| `prime` | Compact briefing for agents: resolved workspace, ready digests, claimed issues, rules. |
| `sync [--dry-run]` | Section 7. |
| `doctor [--fix]` | Validation (section 7), rebuilds `.relate/`, reports conflicts. |
| `export [--format jsonl]` | Plain-file export of all durable data, so data is never stuck. |
| `merge-driver %O %A %B %P` | Called by git; not for people. |
| `mcp` | MCP server over stdio. |


**Issue-id arguments** resolve as section 4 describes: `show` accepts the full id, a bare hash or a unique abbreviation; `update`, `close`, `reopen` and `create --parent` accept only the full id or an exact bare hash and refuse abbreviations with exit 3.

**Output contract for `where` and `init` (ADR 0004).** Warnings go to stderr and the result line or JSON to stdout. The text form of a created store prints `initialized rbd store at <store> (prefix <p>)`, then `sync is available via <redacted URL>` when a remote is configured or `sync is unavailable (no remote configured)`. Any shown `http`/`https` URL replaces the whole userinfo with `***` (`https://***@host/path`); ssh forms are unchanged; the same applies to error messages and git stderr embedded in `remote_unavailable`, while real URLs are compared internally. Credentials never appear in the JSON envelope. `prefix` is validated as `^[a-z0-9]+$` (exit 2 otherwise).
Formulas, molecules, stale and lint come in the workflow milestone and are not specified here.

## 6. Merge rules

The `rbd` merge driver is registered by `init` in the clone's git config (`merge.rbd.driver = rbd merge-driver %O %A %B %P`); `.gitattributes` on the data branch selects it for `*.md`. It runs a three-way merge on the parsed note:

- **Scalar property:** if only one side changed it, take that side. If both changed it, take the value from the side with the later `updated_at`, ties broken by the larger value so the result is deterministic, and append a record to `conflicts.jsonl`.
- **Claim fields** (`claimed_by`, `claimed_at`): if both sides claimed, the earlier `claimed_at` wins and the loser is recorded as a conflict.
- **Relationship lists:** set semantics. Result = entries added by either side, minus entries removed by either side. Entry properties follow the scalar rule.
- **Body sections:** the scalar rule, per section.
- **Deleted on one side, modified on the other:** keep the file (modification wins) and record a conflict.
- **Both deleted:** deleted.

**Output form (ADR 0002, Spike 1).** The driver writes the merged note in relate's exact canonical form, because relate rewrites *every* note whose bytes differ from its own rendering at the next checkpoint that writes anything: LF line endings and a trailing newline; frontmatter keys in relate's order: `type` (the label) first, then every property sorted by name, `name` and the `type_property` mirror of our `type` property included, and no property is pulled to the front (the golden note `tests/golden/issue-note.md` is the reference, and the canonical-form test pins it); relationship keys sorted, entries sorted by target; values quoted only where YAML requires it; one blank line between the frontmatter and the body; `description` as the bare body and each further body property as a `## <name>` section. A relationship entry whose target has no note in the merge result is dropped and recorded as a conflict — a wikilink to a missing note makes a stub node in relate that no note describes.

The driver never leaves conflict markers in a note: relate refuses to open a note that has them, naming the file and the line. If it cannot parse a file, it exits non-zero and `sync` stops with exit 6 and the file name.

## 7. Sync and validation

`rbd sync`:

1. Take the lock. Open and close the store so the vault is fully checkpointed.
2. In `data/`: commit any changes (`rbd: <actor> <timestamp>`).
3. `git fetch <remote> rbd-data`. If the branch does not exist remotely, create it from the local branch and push, then stop.
4. Merge the remote branch. Notes differing on both sides go through the merge driver; a failure stops with exit 6.
5. Reopen the store (relate loads the changed files; the WAL is clean because every command checkpoints), checkpoint explicitly, then run validation. Fix problems in place. The explicit checkpoint is what canonicalizes any note the merge drove past relate's format: relate rewrites every non-canonical note at a checkpoint that writes at all (≈19 ms each on APFS), and writes nothing when the notes are already canonical (ADR 0002). A pull that brought only canonical notes costs just the open — 73–85 ms for 2,000 notes, 286–319 ms for 10,000, whatever the number changed.
6. Commit fixes, then push. If the push is rejected because the remote moved, repeat steps 3 to 6 once, then report.
7. Release the lock and print a summary: notes added, changed, removed, conflicts recorded, validation fixes.

**Validation** (also run by `doctor`):

- Delete every node that has no note file on disk, with its edges, and report it in the summary. Relate does not remove a node whose note was deleted on disk when another note still links to it: the node survives as a property-less stub with its edges, and relate never writes a note for it. A wikilink to a note that does not exist makes such a stub at open too. Only validation makes a deleted note stay deleted (ADR 0002). This step is the safety net for every dangling link, because git merges a note that only one side changed without calling the merge driver, so a link to a deleted issue can arrive in a note the driver never saw. `sync` and `doctor` must both always run it.
- Reject an edge from a durable issue to a wisp (delete it and report).
- Detect BLOCKS and PARENT_OF cycles; report and leave the data unchanged.
- Check ids against the id rule; report bad names.
- Report an issue claimed by two assignees after merge (should not occur given the claim rule).

If `data/` has unmerged changes that git cannot resolve, `sync` leaves git's state alone and explains what to do. The repository's source branches are never touched.

## 8. Concurrency

- **Lock.** An exclusive advisory lock on `.rbd/lock` (file lock) is held for the whole of a command: open store, one transaction, close store (step 5: in `with_store_write`; `with_store_read` holds it shared). One wait deadline per command, 10 seconds by default, shared by every acquisition inside it, overridable with `RBD_LOCK_WAIT_MS` (a malformed value is exit 2); on timeout, exit 5 (busy, retryable). Wait: `docs/design/lock-and-claim.md`.
- **Why not rely on relate:** a second writer on the same store fails immediately with a storage-locked error that relate itself marks as not retryable. The rbd lock makes processes queue instead.
- **Write conflicts.** If relate still reports a write-write conflict (retryable), retry the whole command up to 3 times with short random delays.
- **Claim.** Inside the transaction under the exclusive lock: the issue must be `open` and ready (or already claimed by the same actor, an idempotent success); another holder is exit 4. The claim test starts 20 processes claiming one issue and requires exactly one success and nineteen exit 4 (`docs/design/lock-and-claim.md` section 6).
- **Cross-machine claims** are resolved only at sync, by the merge rule above.
- **Crash recovery.** If a store fails to open because files changed under uncheckpointed writes, `doctor --fix` deletes `.relate/` and rebuilds from the notes. Because every command checkpoints on close, an interrupted command can lose only its own change.
- Reads take the lock in shared mode (writers take it exclusively). A read-only open overlapping a writer's checkpoint was measured to make the writer's checkpoint fail, so reads must not run unlocked (ADR 0009, `docs/design/lock-and-claim.md`).

## 9. MCP server

`rbd mcp` runs over stdio, resolves its workspace from the directory it starts in (section 2) and calls `rbd-core` directly.

**Always loaded (12):** `ready`, `blocked`, `list`, `show`, `create`, `update`, `close`, `claim`, `dep` (add, remove, list), `comment`, `context` (the same content as `prime`), `stats`.

**Behind `discover_tools` and `get_tool_info`:** `reopen`, gate tools, wisp tools, memory tools, `sync`, `doctor`, `export`, and (later) formula and molecule tools.

Rules (unchanged from the PRD): reads return digests, `prime` is also an MCP resource and prompt, there is no raw Cypher tool, destructive tools require a `confirm` argument, and every error carries the same code and `retryable` flag as the CLI.

## 10. Test plan and acceptance gates

**Relate regression suite** (automated; first written as a port of the checks already run by hand):

- Create two issues and a BLOCKS edge with properties; close the store; the notes match the expected text byte for byte.
- Change one issue; only that file changes.
- Edit, add and delete notes while the store is closed; reopen; results match.
- Link to a missing note; reopen; a stub node exists and validation removes it.
- Relabel Issue to Wisp; the file moves.
- A case-only id collision is refused by rbd before any write.
- Canonical form (ADR 0002): open a store, edit one note, close; every other note in the vault is byte-identical. The same check runs on a vault produced by the merge driver. This is what notices a relate upgrade that changes its note rendering, which relate does not document as a contract.
- Deletion by link only: a link to a deleted or missing note arriving through a plain git merge (a note only one side changed, so the merge driver never ran) becomes a stub node; the validation step removes the node and its edges, and the linking note is rewritten without the edge.
- Readiness and cycles: the corpus in `tests/readiness/` (`cases.yaml`, `cycles.yaml`; `readiness.md` section 6), including a blocked epic with children, a pending and a failed gate, and deferred epics. Each case is run on a live store and again after `.relate/` is deleted and rebuilt from the notes.
- Second writer fails with a storage-locked error; the rbd lock queues instead.
- Time and memory at 2,000 and 10,000 issues stay under 1 second to open and 200 MB.

**Behavior tests:**

- Claim race: 20 processes, one winner.
- Two-clone sync: concurrent edits to different issues merge cleanly; concurrent edits to one field resolve by the rule; delete versus modify keeps the file; wisps never reach the remote.
- Worktrees: a bare-layout repository with two linked worktrees, an ordinary checkout, a jj workspace colocated with a git worktree, and a jj secondary workspace resolved through its pointer; every command run from the top, from each worktree, from a subdirectory and with `RBD_DIR` set resolves the expected store; `rbd where` reports it.
- Agents in two worktrees writing at the same time: no lost writes, no exit 5 under normal load.

**Spike order:** Spike 0 (language and binding, section 1), then Spike 1 (init, create, dep add, ready, show against a markdown store, plus the regression suite above), then the two-clone sync experiment.

## 11. Decisions closed by this document

| Question | Decision |
|---|---|
| Language and binding | Rust, in-process from crates.io (ADR 0001) |
| Default store location | Section 2: shared `.rbd` next to the git common directory, following bd's order |
| Which MCP tools are always loaded | Section 9 |
| Per-worktree stores | Not supported |
| Readiness, edge and cycle semantics | `readiness.md` (ADR 0006) |
| Fallback if markdown mode proves unstable | Not adopted; pin the relate version, keep `export`, run the regression suite |

## 12. Still open

- Whether relate promises a stable markdown layout (question sent to the relate team).
- Whether relate can offer a lock wait with timeout, and refuse case-only collisions at write time.
- Whether the MCP SDK crate for Rust is mature enough; checked at the start of the MCP milestone.
