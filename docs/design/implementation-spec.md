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

Dependencies: relate from crates.io, pinned as `relate = { version = "1.7.0", default-features = false }` (ADR 0001: only the markdown codec is used, so parquet, arrow and the tree's one C dependency, `zstd-sys`, stay out), opened with `snapshot_codec: Some(SnapshotCodecKind::Markdown)` and `markdown_body_properties: Some(MarkdownBodyProperties::parse("description,design,acceptance,notes"))`; a command-line parser; serde and serde_json; a hash crate for ids; an MCP SDK crate (rmcp, ADR 0012); `git` and `gh` invoked as subprocesses. No async runtime unless the MCP SDK requires one, and then only inside `rbd-mcp`.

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
    ontology.yaml      the committed vault ontology: the labels and relationship types (ADR 0007); first line `# rbd-ontology: <n>`, settled by `sync` itself (ADR 0011)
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

`config.yaml` is a strict flat YAML subset: one `key: value` per line, comments and blank lines allowed, no nesting, values quoted when empty or containing `:` or `#`. `schema_version` and `prefix` are required (`prefix` follows ADR 0017: one or more `[a-z0-9]+` segments joined by single dashes, at most 32 characters, with `gate`, `cmt` and a last segment `w` reserved; any prefix failure is exit 2); `remote` defaults to `""` and `branch` to `rbd-data`; unknown keys are ignored on read and preserved on rewrite; a newer `schema_version` is a validation error (exit 6). The default prefix is the store parent directory name lowercased, letters and digits only, first 8 (never a dash), falling back to `rbd` when empty or reserved. `init` adopts the prefix used by top-level `Issue/*.md` names on an existing `rbd-data` branch (a stem that does not parse as an Issue id through the shared splitter is ignored; most common with alphabetical tie-break for mixed prefixes, warning with counts; no issues derives; `--prefix` disagreeing warns and wins; existing ids untouched); `prefix_source` is `flag`, `adopted`, `derived` or `config` (rerun) and is never stored in `config.yaml`.

`rbd init` resolves first: it runs the resolver (or the explicit `--dir`/`RBD_DIR` rule, with the named directory as the target and one-level redirect), and a store found anywhere is a rerun (`store already exists at <store>`, plus `(redirected from <stub>)` when a redirect was followed, exit 0, nothing written). Only when resolution finds nothing does it create at the placement path; `--dir`/`RBD_DIR` names the store directory itself (missing or empty created, existing store rerun, non-empty non-store exit 2 with the D7 hint). It builds in `<store>.tmp-<pid>` beside the target and renames into place last; failure removes only staging, a concurrent init that loses the rename is the rerun result, and leftover `<store name>.tmp-*` directories are ignored by resolution and cleaned by the next init. A staging directory is guarded by a transient sibling lock file, `<stage>.lock`: its init holds the lock while building, and the cleanup that removes leftovers skips a staging directory whose lock is held. An existing non-empty non-store directory at the placement path exits 2; a `.rbd` containing only a `redirect` whose target is missing or not a store exits 2 with `this directory redirects to X, which is not a store`.

Remote: `--local` and `--remote` together is exit 2; `--local` overrides an inferred `remote.origin.url`, `--remote` beats it; otherwise the URL comes from the project repository's `remote.origin.url` (through the git probe, common directory for a bare container), else local-only. A relative local-path URL is resolved against the project root and stored absolute. `git ls-remote --heads <url> rbd-data` distinguishes a present branch (fetch and check out), an absent branch (create the orphan `rbd-data` branch), and an unreachable remote (`remote_unavailable`, exit 7, retryable, nothing created). `init` never pushes; `rbd sync` publishes a new branch. The orphan root commit is deterministic: author and committer `rbd <rbd@localhost>`, date `1970-01-01T00:00:00Z`, message `rbd: initialize data store`, fixed `data/.gitignore`, `data/.gitattributes` and `data/ontology.yaml` contents, committed isolated from user config (`commit.gpgsign=false`, no hooks, `core.autocrlf=false`, `core.safecrlf=false`). A rerun never modifies anything and compares explicit flags only (an inferred `remote.origin.url` is never an implied `--remote` on a rerun): a relative `--remote` is resolved against the project root, local paths canonicalised, other URLs compared exactly after trimming one trailing `/`, always unredacted. A differing flag exits 2: the prefix message is `store exists with prefix X; edit config.yaml to change it`; the remote message says to change the data repository's `origin` remote and `config.yaml`'s `remote`, with URLs redacted. `config.yaml` stores only the remote name; the URL stays in the data repository's git config.

## 4. Data model

**Ids.** Format `<prefix>-<hash>`, where the prefix is set at `rbd init` and follows ADR 0017 (one or more segments of `[a-z0-9]+` joined by single dashes, at most 32 characters, with `gate`, `cmt` and a last segment `w` reserved; an explicit `--prefix` may carry dashes, while the derived default is lowercase letters and digits capped at 8 characters) and the hash is the low-order `L` characters of the lowercase base-36 SHA-256 digest (the pure-Rust `sha2` crate) of title, creation time and a random nonce — the last `L` characters of the 50-character left-padded encoding, which are uniform over all 36 values (the leading characters of a 256-bit number are not: the first digit is only 0-6). `L` is the hash length: the smallest value `>= 4` with `36^L >= 1000 * (issues + 1)`, where `issues` is the number of `Issue` nodes in the store before the create (4 characters up to 1,678 issues, 5 up to 60,465, and so on), so a cross-clone collision stays unlikely as a store grows (sync detects a same-id add/add in step 6); a local collision with an existing id still grows `L` by one. The uniqueness check and the create run in the same transaction. Uniqueness is enforced in code, not with a relate `CREATE CONSTRAINT`: a markdown store rebuilt from its notes loses constraints (verified on relate 1.7.0 — `SHOW CONSTRAINTS` is empty after deleting `.relate/` and a duplicate then inserts). Child issues use `<parent id>.<n>`, where `n` is the largest existing child number plus one (1 when there are none), written with a `PARENT_OF` edge from parent to child; the parent must exist (exit 3) and a child id over 64 characters is refused (exit 6). One splitter parses every id from the right (ADR 0017): the last dash segment is the hash (with any `.n` child suffix), a `w` segment before the hash makes a Wisp, and no id can parse as two kinds. Every id must match `^[a-z0-9][a-z0-9.-]*$` and be at most 64 characters, and is validated before any write. Relate treats names differing only in case as one, and a case collision fails at checkpoint, so ids are always lowercase.

**Id resolution.** Every command that takes an issue id resolves it through one helper in rbd-core (`resolve_issue_id`), after lowercasing the input. Read commands (`show`; later `dep list`, `comment list`) accept the full id, a bare hash without the prefix, or a unique leading prefix of the hash (an abbreviation); a full-id-shaped argument (`<prefix>-<hash>`) never abbreviates. Write commands (`update`, `close`, `reopen`, `create --parent`; later `claim`, `dep add`, `dep rm`) accept only the full id or a bare hash that matches exactly one issue: an abbreviation is never accepted, so a mistyped argument cannot modify an unrelated issue, and an argument that would only resolve by abbreviation is exit 3 saying to use the full id. No match is exit 3; several matches (an ambiguous abbreviation for a read, or a bare hash shared by two issues) are exit 6 with the candidate ids in the message; an input that is not a valid id shape is exit 6 (validation). `validate_id` stays for generated ids.

**Timestamps** are RFC 3339 strings in UTC with millisecond precision and fixed width (for example `2026-12-22T17:52:01.123Z`), so string order is time order. `updated_at` is set on every change and drives merge decisions.

**Labels and properties** (key property `name` holds the id on every label):

| Label | Properties |
|---|---|
| Issue | name, title, status (open, in_progress, blocked, closed, deferred; `blocked` is kept for notes that carry it and is not settable by `update`), type (task, bug, feature, epic, chore, decision, spike, story, molecule), priority (0 to 4), assignee, labels (list), created_at, updated_at, closed_at, close_reason, created_by, claimed_by, claimed_at, external_ref, `meta.<key>` (metadata entries); body sections description, design, acceptance, notes |
| Gate | name, type (human, timer, gh:run, gh:pr), state (pending, passed), reason, timeout, await_id, checked_at, created_at, updated_at, `meta.<key>` (metadata entries; a molecule step's gate records its formula step id under `step`); `failed`, `repo` and `target` are reserved and never written (ADR 0020) |
| Comment | name, author, created_at; body is the text |
| Memory | name (the key), updated_at; body is the text |
| Wisp | same properties as Issue, label Wisp, never committed |

**The `type` property.** Relate's markdown codec uses the frontmatter key `type` for the label, so a property named `type` is written to the note as `type_property` and read back as `type` (verified on relate 1.7.0; the canonical-form test pins the read-back). Code and queries always say `type`. The one rule that follows: a note must never carry both `type` and a property literally named `type_property`, because relate refuses to write it. The merge driver reads `type_property` as the property `type` and writes it back the same way. A property named `labels` is written the same way, as `labels_property`, and read back as `labels`. Property values may contain newlines: relate writes such a value as a YAML double-quoted escape (`title: "a\nb"`) and reads it back unchanged (verified on relate 1.7.0), so a title or body may contain newlines and a newline in a title is not refused.

**Molecules (ADR 0018).** A molecule root is an Issue of type `molecule`; each formula step is a child Issue with a dotted id (`<root>.1`, `<root>.2`, … in formula order, so the number is the workflow order) and a `step:<formula step id>` label. `needs` becomes `BLOCKS` edges from the needed step to the needing step; a gated step gets a Gate of the step's declared type whose `step` metadata records the formula step id. The root and every step carry metadata `mol.formula` and, when the formula states a version, `mol.formula_version` (as a string). The root is a container: it is never in `ready` or `blocked`, never claimable, and is closed explicitly.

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

Wisps are never candidates and never block; `RELATED` and `DISCOVERED_FROM` never affect readiness; `in_progress` and `blocked` issues are in neither set. `ready` is the open issues without a reason (queries in `readiness.md` section 3). `ready --include-wisps` lists open wisps alongside the ready issues (ADR 0015). The earlier single query here matched `WAITS_FOR` in the `BLOCKS` direction, let a failed gate release an issue, and had no rule for closed or deferred ancestors; it is replaced.

**Cycles.** `BLOCKS`, `WAITS_FOR` and `PARENT_OF` together must be acyclic (`readiness.md` section 5): `dep add` refuses an edge that closes a loop, and sync validation reports loops that arrive through a merge.

## 5. Command reference (v0)

Global flags: `--json`, `--dir <path>` (same as `RBD_DIR`), `--actor <name>` (default `RBD_ACTOR`, then the git user name read with the repository-routing scrub — looked up only when neither the flag nor the variable is set — else `unknown`). `claim` refuses an unknown actor while other writes accept one. Exit codes:

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | unexpected failure |
| 2 | usage error |
| 3 | not found (issue, gate, wisp, memory key, store, formula name) |
| 4 | conflict (already claimed, status transition not allowed, close refused by the guard, `molecule_exists` from the `--unique-label` pour guard) |
| 5 | busy (could not take the store lock within the wait) |
| 6 | validation failed (bad id, dangling edge, cycle, bad metadata key or value, metadata key limit, merge conflict needing a person) |
| 7 | remote unavailable (a transport failure reaching the remote from `ls-remote`, `fetch` or `push`; retryable) |

**JSON envelope.** Success: `{"ok": true, "data": ...}`. Failure: `{"ok": false, "error": {"code": "conflict", "message": "...", "retryable": false}}`. Error codes: `unexpected`, `usage`, `not_found`, `conflict`, `blocked`, `molecule_exists`, `busy`, `validation`, `remote_unavailable`. `retryable` is true for `busy` and `remote_unavailable`; existing codes and exit numbers are unchanged (exit codes table above). `error` may also carry `details`, an object that is omitted entirely when the error has none to add, so an existing error's bytes do not change: claim and release name another holder's claim (`{"claimed_by", "claimed_at"}`), an unclaimable status (`{"status"}`) and the reasons an open issue is not ready (`{"reasons": ["<id>", ...]}`, ids only, the shape of `blocked_by`); a refused close (`{"closed": [ids sorted], "refused": [{"id", "blockers": [ids], "gates": [{"id", "type", "reason"}]}]}`) and a refused reopen (`{"reopened": [ids sorted], "refused": [{"id", "blockers": [], "gates": [], "error": {"code": "conflict", "message": "..."}}]}`); the `--unique-label` pour guard (`{"existing": [{"root", "title", "status", "progress": {"done", "total"}}]}`) and several unfinished molecules on `mol current` without a root (`{"candidates": [{"root", "title", "status", "progress": {"done", "total"}}]}`); text mode prints the message only (ADR 0010). A formula name that no directory holds (and no `--file`) is exit 3, `not_found`, with a message naming every directory searched.

**Digest** (returned by `list`, `ready`, `blocked`, the MCP reads, and the `--json` data of `create`, `update`, `claim`, `release`, `wisp create`, `wisp close` and `wisp list`, and the digests inside `closed`/`reopened` on `close` and `reopen`, plus the rows inside `prime --json`): id, title, status, priority, type, assignee, parent, blocked_by (ids), labels (sorted array of strings, `[]` when none), updated_at (the stored 24-character UTC millis string) — ADR 0015. Wisp rows in a merged listing (`list` or `ready` with `--include-wisps`, or its hidden alias `--include-ephemeral`) carry `wisp: true` after `updated_at`; they have `parent` null and `blocked_by` `[]`. Issue rows omit `wisp` entirely, and `wisp list` rows (wisps by construction) do not carry it. Body sections (`description`, `design`, `acceptance`, `notes`) never appear in a row. Forward compatible: `parent` (from `PARENT_OF`; when a merged graph leaves an issue with two parents, the lowest parent id) and `blocked_by` (the ids of its direct reasons: non-closed blockers, non-closed awaited issues and gates that have not passed, sorted; `[]` for a closed issue and when there are none; `readiness.md` 3.4) are always present, null and `[]` when unset.
**Full issue** (show): every property, the digest fields, a flat `metadata` object (always present, `{}` when empty, dotted keys exactly as written, string values) right after `labels`, an `edges` object with every edge type (`BLOCKS`, `WAITS_FOR`, `PARENT_OF`, `RELATED`, `DISCOVERED_FROM`, `GATES`, `ON`), each `{"out": [...], "in": [...]}` with entries `{id, created_at, created_by, metadata}` sorted by the other end's id, empty arrays when there are none (entries for `GATES` and `ON`, which store no properties, have `created_at`, `created_by` and `metadata` as null), `comment_count` (the number of `Comment` notes linked by `ON`), and `comments` only with `--comments` (the same objects `comment list` returns).

**Molecules (ADR 0018).** `mol pour --json` data is `{root, formula, steps: [{key, id, title, gate_id}]}` (`root`, each step `id` and `gate_id` are null on a dry run). `mol show --json` data is `{root, steps, progress}`: `root` is the root's digest, `steps` are in dotted order (closed steps included) with each step's digest fields flattened and `needs` (the formula step keys that block it, in dotted order) and `gate` (`{id, state}`, the newest gate, or null), and `progress` is `{done, total}`; this differs from bd's `{root, issues, dependencies, ...}` subgraph. `mol current --json` data is a one-element array of frames in bd's `MoleculeProgress` shape, `{molecule_id, molecule_title, current_step, next_step, steps, completed, total}`: `current_step` and `next_step` are issue rows (the ADR 0015 digest plus `created_at`, null when finished), and `steps` is `[{issue, status, is_current, gate}]` in dotted order with `status` one of `done`, `current`, `ready`, `blocked`, `pending`, `is_current` true only for the `in_progress` step, and the additive `gate` `{id, state}` or null. `ready --mol --json` data is `{molecule_id, molecule_title, total_steps, ready_steps, steps}` (`steps` are digests). `formula list --json` data is `[{name, description, version, source, shadowed}]`; a file that does not parse is listed with null `description` and `version`.

| Command | Behavior |
|---|---|
| `init [--prefix p] [--remote URL] [--local]` | Create the store, data branch and git configuration (design doc sections 3.2 and 4b; ADR 0004). Idempotent: a rerun never modifies anything and reports `store already exists`; `--dir`/`RBD_DIR` names the store directory itself. `--json` data: store, data, prefix, branch, remote, sync_available, created, prefix_source. |
| `where` | Section 2. `--json` data: store, data, prefix, kind, resolved_by, redirected_from (always present, null when none), cwd; text form omits `redirected_from` when absent. The text and JSON output are unchanged by ADR 0015; `where --help` states that `claim` refuses an unknown actor while other writes accept one. |
| `create <title> [-t type] [-p n] [-d text] [--design text] [--acceptance text] [--notes text] [--parent id] [--label l] [--external-ref ref] [--set-metadata k=v]` | New issue; the text form prints the id, `--json` data is the digest. Defaults: type `task`, priority 2, status `open`. `--type` accepts the types of section 4 (task, bug, feature, epic, chore, decision, spike, story, molecule); an unknown type is exit 2. A child (`--parent`) gets `<parent>.<n>` and a `PARENT_OF` edge; a missing parent is exit 3. An empty title, a bad id, an empty label or a child id over 64 characters is exit 6; a priority outside 0-4 is exit 2. Labels are stored sorted and deduplicated. `--set-metadata k=v` is repeatable and splits at the first `=`; a bad key or value or the 256-key limit is exit 6, and a value with no `=` is exit 2. |
| `show <id> [--comments]` | Full issue (`--json` data), including the flat `metadata` object right after `labels` (`{}` when empty); `--comments` embeds the issue's comments. A bad id is exit 6, a missing issue exit 3; a gate id is not an issue and exits 3. |
| `list [--status s] [--type t] [--assignee a] [--label l] [--label-any l] [--include-wisps] [--exclude-molecule-steps] [--priority p] [--all] [--limit n]` | Digests in a deterministic order: priority, then `created_at`, then id. Closed issues are excluded unless `--status` names a status or `--all` is set. `--label` is repeatable and every value must be present (AND; a comma inside one value is AND shorthand); `--label-any` is repeatable and at least one value must be present (OR; a comma inside one value splits it); both together mean all of `--label` and any of `--label-any`; matching is exact, case-sensitive and never trimmed; an empty label is exit 2; no match is an empty list, exit 0. `--include-wisps` (hidden alias `--include-ephemeral`) merges wisp rows into the same listing and sort order (`wisp: true`, `parent` null, `blocked_by` `[]`); every filter applies to wisp rows too, and the default output is unchanged without the flag. `--exclude-molecule-steps` (ADR 0022) drops molecule steps — an issue with any `PARENT_OF` parent of type `molecule`, one hop only, so a child of a step and a child of an epic stay — before `--limit`, keeping the root and wisps; it is display-only (an excluded step still blocks), and `blocked` and `stats` have no such flag. |
| `update <id> [--title ...] [--description ...] [--design ...] [--acceptance ...] [--notes ...] [--status ...] [--priority ...] [--type ...] [--assignee ...] [--add-label l] [--remove-label l] [--external-ref ...] [--set-metadata k=v] [--remove-metadata k]` | Changes fields; sets `updated_at`; `--assignee ""` clears the assignee. `--status` accepts `open`, `in_progress` or `deferred`; `closed` is exit 2 ("use `rbd close`"). `--type` accepts the types of section 4; an unknown type is exit 2. Metadata flags only (`--set-metadata`/`--remove-metadata`) succeed on a closed issue, leaving status, `closed_at` and `close_reason` untouched and bumping `updated_at` only when the map changes; any other field on a closed issue, alone or with metadata, is exit 4 (`run rbd reopen first`) and writes nothing at all. Nothing to change is exit 2; a metadata call that leaves the map unchanged writes nothing (no `updated_at` bump, note bytes unchanged). `--set-metadata k=v` is repeatable and splits at the first `=` (`--remove-metadata k` is repeatable on `update` only); a value with no `=` and setting and removing the same key in one call are exit 2, and a bad key or value or a 256-key limit is exit 6. A gate id with metadata flags only returns the gate row (any other field is exit 2, `gate <id> takes metadata only`; no flags at all is exit 2 `no changes given to update`, as for an issue); a wisp id with metadata flags is exit 2 (`wisps have no metadata`). |
| `close <id>... [--reason text] [--force]` / `reopen <id>...` | Several ids in one transaction under one lock and one checkpoint; an id that cannot be resolved (malformed exit 6, missing exit 3) fails the whole call with nothing written. `close` refuses an issue with an open `BLOCKS` blocker or a pending gate (`state` other than `passed`): exit 4, `Error::Blocked`, `error.code` `blocked`, message `cannot close blocked issue X: blocked by [..], held by gate [..] (use --force to override)` (a clause omitted when its list is empty), details `{"closed": [ids sorted], "refused": [{"id", "blockers": [ids], "gates": [{"id", "type", "reason"}]}]}`; a batch refusal joins the per-id messages with `"; "`. `--force` skips the guard only (nothing is recorded, gates stay as they are). Open children warn only (`warnings`; the text form prints one `warning: <id> has open children: [ids]` line per warning on stderr); `WAITS_FOR` and ancestors neither refuse nor warn. `close` sets status `closed`, `closed_at`, `updated_at` and `close_reason`, and leaves the claim fields; closing an already closed issue is an idempotent no-op (success, `updated_at` untouched) that counts as closed for its dependents. `close` success data is `{"closed": [Digest...], "refused": [], "warnings": [{"id", "children": [ids]}]}`; `reopen` requires closed issues, sets status `open` and clears `closed_at`, `close_reason`, `claimed_by` and `claimed_at`, and its success data is `{"reopened": [Digest...], "refused": []}`. A `reopen` of an issue that is not closed is a per-id refusal: exit 4, `error.code` `conflict`, `refused` entries carrying `error` (`{"code": "conflict", "message": ...}`) and details `{"reopened": [ids sorted], "refused": [...]}`. |
| `claim <id>` / `release <id> [--force]` | Atomic, inside one transaction, under the exclusive lock. `claim` refuses an unknown actor while other writes accept one. `claim` succeeds only for an `open`, ready issue; same actor again is an idempotent success (`changed:false`); another holder is exit 4 naming the owner; any other status or a not-ready issue is exit 6 with the status or reasons. `release` clears the claim, sets `open` only when the issue was `in_progress` (a deferred or blocked issue keeps its status), and needs `--force` for another actor's claim; a closed issue is exit 6, and an `in_progress` issue held by another actor is the only exit-4 case of `claim` (a closed or deferred issue that still carries a claim is exit 6). `--json` data is the issue's digest plus `changed`; text lines are `claimed <id>` / `already claimed <id>` and `released <id>` / `not claimed <id>`. The failures carry `details` (`claimed_by`, `claimed_at`; `status`; `reasons`), and the message itself names the owner and `claimed_at`. Details: `docs/design/lock-and-claim.md`, ADR 0009, ADR 0010. |
| `dep add <from> <type> <to>` / `dep rm <from> <type> <to>` / `dep list <id>` | Edges; `type` is `blocks`, `waits_for`, `parent_of`, `related` or `discovered_from`, stored from `from` to `to`. `dep add`: a missing issue is exit 3; a Wisp endpoint, a self edge on `related`/`discovered_from`, a second parent, a `parent_of` onto a dotted-id issue from anything but its immediate dotted parent, and any cycle across BLOCKS, WAITS_FOR and PARENT_OF are exit 6 (cycle message `dependency cycle: a -> b -> a`, shortest cycle, nothing written); re-adding an existing edge is a no-op success. `dep rm`: a missing edge is exit 3; removing `parent_of` from a dotted-id issue is exit 6 only when `from` is the dotted parent the id depends on (removing any other `parent_of` edge onto a dotted-id issue is allowed, so a merge's wrong second parent can be repaired). `--json` data for `dep add` and `dep rm` is `{"from": "<full id>", "type": "blocks", "to": "<full id>", "changed": true}` (`changed` is false only for `dep add` of an edge that already exists; always true for `dep rm`); text lines are `added`/`exists`/`removed <from> <type> <to>`; `dep list` returns the issue `edges` object as `show` does; `dep list` on a Wisp id is exit 6 (`dependency commands apply to issues only`), a bare hash matching both an Issue and a Wisp is exit 6 ambiguous, a node that is neither an Issue nor a Wisp is exit 3, and an unknown type is exit 2; `dep add` and `dep rm` set `updated_at` on the `from` issue only and are allowed on closed issues; `dep add` has no metadata flag in v0. Details: `readiness.md` section 5. |
| `ready [--label l] [--label-any l] [--include-wisps] [--exclude-molecule-steps] [--limit n] [--mol id]` / `blocked` | Digests in `list` order (priority, `created_at`, id); `--limit` applies after ordering. `ready` takes the same `--label` (AND) and `--label-any` (OR) grammar as `list`; `--include-wisps` (hidden alias `--include-ephemeral`) adds open wisps only (closed wisps stay out, exactly as closed issues do), and every filter applies to them. `--mol <root-or-step>` (ADR 0018) restricts the listing to one molecule and returns `{molecule_id, molecule_title, total_steps, ready_steps, steps}` (section 5): a step id resolves to its root, the root is never a row, closed steps stay out, `total_steps` counts every step and `ready_steps` every ready step before `--limit` truncates `steps`; a missing id is exit 3 and an id that is not a molecule or a step of one is exit 6. `--exclude-molecule-steps` filters as on `list` (ADR 0022) and with `--mol` is exit 2 `usage`. `blocked` adds `"reasons": [{"kind": "blocker", "id": "..."}]` to each digest, sorted by (kind, id), kinds `blocker`, `awaiting`, `gate`, `ancestor`, `deferred_ancestor`; it takes no `--label`, `--label-any`, `--include-wisps` or `--mol`. |
| `mol pour <name> [--file p] [--var k=v]... [--label l]... [--unique-label l] [--dry-run]` | Pours a formula into a molecule (ADR 0018): a root Issue of type `molecule`, one child Issue per formula step with the dotted ids `<root>.1`, `<root>.2`, … in formula order and a `step:<key>` label, a `BLOCKS` edge per `needs` entry and a gate of the step's declared type with its `timeout` / `await_id`. `--file` reads that one formula file; otherwise the name is searched in `RBD_FORMULA_PATH` (`:` split, `;` on Windows), `<store>/formulas/` then `~/.rbd/formulas/`, first hit wins, and a name no directory holds is exit 3 `not_found` naming every directory searched. A formula name is exit 2 `usage` when it is empty, holds `/` or `\`, is `.` or `..`, or has a character outside ASCII letters, digits, `.`, `_` and `-`. The strict formula TOML subset is `formula`, `description`, `version`, `type = "workflow"`, `[vars.<name>]` and `[[steps]]` (`id`, `title`, `description`, `type`, `priority`, `labels`, `needs`, `[steps.gate]` with `type` (`human\|timer\|gh:run\|gh:pr`) and optional `timeout` and `await_id`); any other key, a gate field combination `gate add` refuses, an unknown variable or a bad step value is exit 6 naming it. `--var K=V` is repeatable (a duplicate key is exit 2; a missing required variable is exit 6). `--label` goes on the root and every step. `--unique-label L` also labels the new molecule with `L` and refuses with exit 4 `molecule_exists` (details `existing: [{root, title, status, progress: {done, total}}]`) when an unfinished molecule (root not closed) already carries `L`; without the flag there is no guard. `--dry-run` runs every check, the guard included, and writes nothing. `--json` data: `{root, formula, steps: [{key, id, title, gate_id}]}` (section 5). |
| `mol show <id>` | The molecule's steps in dotted order, closed steps included, each with its digest row, `needs` and `gate`: `--json` data is `{root, steps, progress}` (section 5). The argument may be the root or any step of it; a missing id is exit 3, an id that is not a molecule or a step of one is exit 6. The shape differs from bd's `{root, issues, dependencies, ...}` subgraph. |
| `mol current [<root>]` | One frame in bd's `MoleculeProgress` shape: `--json` data is a one-element array (section 5). With no root the store's one unfinished molecule is used: none is exit 3, two or more is exit 6 with `details: {"candidates": [{root, title, status, progress}]}`. With a root or any step (resolved to its root) a finished molecule returns null current and next steps. |
| `formula list` | Lists every formula file on the search path, one row per file: `--json` data `[{name, description, version, source, shadowed}]` (`version` as a string; `description` and `version` null when the file has none or does not parse); a hit after the first of the same name is `shadowed`. Never fails on a broken file. |
| `comment add <issue> <text>` / `comment list <issue>` | Comments as separate `Comment` notes with an `ON` edge; immutable. Section 2 of `docs/design/remaining-commands.md`. |
| `gate add <issue> [--reason t] [--type human\|timer\|gh:run\|gh:pr] [--timeout d] [--await-id text]` / `gate list [<issue>] [--all]` / `gate resolve <gate-id>` | Gates of type `human`, `timer` (needs `--timeout`), `gh:run` or `gh:pr` (need `--await-id`) are stored, resolved by callers and never evaluated (ADR 0020); `--type` defaults to `human`, and a refused or missing `--timeout` / `--await-id` is exit 2. Section 3 of `docs/design/remaining-commands.md`. Gate rows returned by `gate add`, `gate list` and `gate resolve` carry `timeout` and `await_id` (null when unset) and a flat `metadata` object; `rbd update <gate-id> --set-metadata k=v` (or `--remove-metadata k`) is the metadata writer and accepts no other field on a gate id. |
| `wisp create <title> [-t type] [-p n] [-d text] [--design t] [--acceptance t] [--notes t] [--label l]` / `wisp list [--all]` / `wisp show <id>` / `wisp close <id> [--reason t]` / `wisp promote <id>` / `wisp delete <id> --yes` / `wisp gc [--age a] [--abandoned] [--force]` | Local-only scratch issues, standalone, outside `ready`, `list` and `export` unless asked (`--include-wisps` on `list`, `ready` and `export`; `blocked` and `stats` have no such flag). Section 4 of `docs/design/remaining-commands.md`. |
| `remember <text> [--key k]` / `recall <key>` / `memories [query]` / `forget <key>` | Memories: derived or explicit key, 2,048 bytes each. Section 5 of `docs/design/remaining-commands.md`. |
| `prime [--lean] [--budget n]` / `stats` | Agent briefing (deterministic, no workflow rules) and counts. Section 6 of `docs/design/remaining-commands.md`. |
| `stale [--days n] [--status s] [--limit n] [--label l]... [--label-any l]...` / `lint [ids...] [--status s] [--type t]` | Read-only hygiene queries (ADR 0019). `stale` defaults to 30 days and a limit of 50 (`--days` or `--limit` below 1 is exit 2); an issue is stale when `updated_at` is at least N days old (boundary inclusive); default statuses open, in_progress and blocked, `deferred` only with `--status deferred`; closed issues, wisps and gates never; `--status` takes one of those four values (anything else, `closed` included, is exit 2); label filters use the ADR 0015 grammar; oldest first with the id as tie-break, and an issue whose `updated_at` is missing or unparseable sorts first with `days_stale` null. Rows are the ADR 0015 digest plus `days_stale`; `--json` data `{days, status, limit, total, issues}` (`status` null when the default set applied, `total` before the limit). Always exit 0, under the shared lock. `lint` with ids lints exactly those (an unknown id is exit 3 for the whole call, a wisp id exit 6, the order given); without ids it lints open issues in `list` order (`--status all` for every status, or one status; `--type` filters), wisps and gates never. Built-in rule: a non-empty `acceptance` (after trimming) on task, bug, feature, epic, story, spike and decision; chore and molecule none. `config.yaml` adds required sections per type with flat keys `lint_sections_<type>: <description|design|acceptance|notes list>`, additive only; they are read by `lint` alone (CLI and MCP), so a bad key is exit 6 naming the key from `lint` only and every other command ignores it. Findings are data, exit 0 either way; `--json` data `{total, issues, checked, results: [{id, title, type, missing, warnings}]}` (`warnings` is `missing.len()`, `results` holds only issues with findings, `total` their sum, `checked` the number linted). Text prints `<id> [<type>]: <title>` then `  missing: <section>` lines, and `no lint warnings (<n> issues checked)` on a clean run. Both are read-only MCP tools behind `discover_tools`. |
| `sync [--dry-run]` | Sections 3 (sync state machine) and 9 (`sync --dry-run`) of `docs/design/sync.md`. |
| `doctor [--fix] [--stale-days n]` / `doctor conflicts` / `doctor --clear-conflicts --yes` | Offline integrity checks; `--fix` never deletes a note file. Section 7 of `docs/design/remaining-commands.md`. |
| `convert-from-bd [--from f] [--bd-dir p] [--dry-run] [--skip-invalid] [--report p]` | Converts a bd store (via `bd export --all --include-memories`) into rbd; existing ids are skipped. `docs/design/convert-from-bd.md`, ADR 0014. |
| `export [--format jsonl] [--output p] [--include-wisps]` | One-way JSONL exit, bd field names where they exist (ADR 0013). Section 8 of `docs/design/remaining-commands.md`. Issue lines and wisp lines (the same shape) carry a flat `metadata` object right after `labels`; gate lines carry `timeout`, `await_id` and `metadata` too, and every object is `{}` when empty. |
| `merge-driver %O %A %B %P` | Called by git; not for people. |


**Issue-id arguments** resolve as section 4 describes: `show` accepts the full id, a bare hash or a unique abbreviation; `update`, `close`, `reopen` and `create --parent` accept only the full id or an exact bare hash and refuse abbreviations with exit 3.

**Output contract for `where` and `init` (ADR 0004).** Warnings go to stderr and the result line or JSON to stdout. The text form of a created store prints `initialized rbd store at <store> (prefix <p>)`, then `sync is available via <redacted URL>` when a remote is configured or `sync is unavailable (no remote configured)`. Any shown `http`/`https` URL replaces the whole userinfo with `***` (`https://***@host/path`); ssh forms are unchanged; the same applies to error messages and git stderr embedded in `remote_unavailable`, while real URLs are compared internally. Credentials never appear in the JSON envelope. `prefix` is validated per ADR 0017 (dashed segments, at most 32 characters, not reserved; exit 2 otherwise).
Formulas and molecules are reinstated by ADR 0018 and built; `stale` and `lint` are reinstated by ADR 0019 and built.

## 6. Merge rules

Full rules, the field table and the measurements are in `docs/design/sync.md` (ADR 0011); this is the summary. The driver (`merge.rbd.driver = "<exe> merge-driver %O %A %B %P"`, registered by `init` and re-asserted by `sync` and `doctor`; `.gitattributes` on the branch selects it for `*.md`) runs a three-way merge. The base is required to know which side changed a field.

- **Scalar property:** one side changed it: that side. Both: the later note-level `updated_at` wins, ties by the larger value, a record in `conflicts.jsonl`. `updated_at` itself is `max` of both and never a conflict. `status`, `closed_at` and `close_reason` (Gate: `state`, `checked_at`) are taken together.
- **Claim fields:** one unit. A new claim beats a release; both claiming keeps the earlier `claimed_at` and records the loser. A claim with status `open` becomes `in_progress`; `in_progress` with no claim becomes `open`.
- **Relationship lists and `labels`:** set semantics against the base: an entry is kept unless it was removed by either side; new entries from either side are kept; entry properties follow the scalar rule.
- **Body sections:** the scalar rule per section.
- **Same path added on both sides:** merged as one note; if the two differ in identity (`created_at`, `created_by`) it is an id collision: the earlier `created_at` keeps the identity and both originals go in the `id_collision` record.
- **Delete versus modify:** git never calls the driver; sync keeps the modified file and records it. **Both deleted:** deleted.

**Output form.** The driver parses the three notes and renders the result through relate (temp vaults and an explicit checkpoint), so the output is relate's exact canonical form (ADR 0002): relate rewrites *every* non-canonical note at the next checkpoint that writes anything. It never leaves conflict markers and never touches `%A` on failure; a note it cannot parse is exit 6 and sync stops naming the file. It does not check link targets: validation removes dangling links.

## 7. Sync and validation

Details and the failure table: `docs/design/sync.md` section 3. `rbd sync`:

1. (exclusive lock) Re-assert driver registration. Open and close the store. Resume at 4 if a merge is in progress. Commit any change in `data/` (`rbd: <actor> <timestamp>`).
2. (no lock) `git fetch <remote> rbd-data`. No remote branch: push the local branch, stop. Unreachable: exit 7.
3. (nothing) Nothing to merge when the remote tip is already in HEAD: go to 5.
4. (exclusive lock) `git merge -X rename-threshold=100%`. Resolve what git leaves: modify/delete (keep the modified file) and `ontology.yaml` (rbd owns it, header `# rbd-ontology: <n>`). Any other unmerged path stops with exit 6 naming it. Normalise CRLF to LF. Reopen the store, run validation, **then** the explicit checkpoint, commit the merge.
5. (no lock) `git push`. Rejected: repeat 2 to 5 once, then exit 4.
6. Print the summary.

**Validation** (also run by `doctor`), in one transaction before the explicit checkpoint, every fix recorded in `conflicts.jsonl` and the summary:

- Delete every node with no note file on disk with its edges (ADR 0002 decision 4). The explicit checkpoint writes a note for a stub, so this must come first.
- Delete an edge from a durable issue to a wisp.
- Cycles over BLOCKS, WAITS_FOR and PARENT_OF: drop the edge with the latest `created_at` from each cycle until acyclic (never a dotted-id parent edge).
- Two parents: keep the dotted parent, else the earliest edge; drop the others.
- Claim consistency (the merge normalisation).
- Report names that break the id rule.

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

Contract in `docs/design/remaining-commands.md` section 10 (always-loaded set of 14 tools including `discover_tools` and `get_tool_info`, `confirm` for destructive tools, paging, error mapping) and ADR 0012 (`rmcp`, stdio only). No raw Cypher tool.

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

## Amendments from the pi-rex adoption epic (accepted; a row marked built has landed)

Decided in ADRs 0015 to 0021 (epic rbd-3df0). The rows above describe the shipped 0.2.0 behaviour; each bead updates the matching rows when it lands. Where this section and an earlier one disagree, this section wins once its bead has landed.

| Area | Amendment | ADR | Bead |
|---|---|---|---|
| Digest (section 5) | Rows of `list`, `ready` and `blocked` gain `labels` (sorted array) and `updated_at`; wisp rows add `wisp: true`. `--label` repeatable (AND, comma shorthand), `--label-any` (OR), `--include-wisps` (alias `--include-ephemeral`) on `list` and `ready`. | 0015 | rbd-3vyx (built) |
| Molecule steps | `--exclude-molecule-steps` on `list` and `ready` (MCP `exclude_molecule_steps`) drops an issue with any `PARENT_OF` parent of type `molecule` before `--limit`, display-only; `ready --mol` with the flag is exit 2; `blocked` and `stats` have no such flag. | 0022 | rbd-xs6p (built) |
| `close`, `reopen` | `close` refuses an open `BLOCKS` blocker or a pending gate (exit 4, `error.code` `blocked`, details `{"closed", "refused"}`); `--force` skips the check; several ids in one transaction, best effort. | 0016 | rbd-wcly (built) |
| Issue types | task, bug, feature, epic, chore, decision, spike, story (and `molecule`, ADR 0018); an unknown type is exit 2. | 0016 | rbd-wcly (built) |
| Metadata | Flat string map on issues and gates: `--set-metadata k=v`, `--remove-metadata k`, `metadata` in `show` and `export`; `meta.<key>` properties; per-property merge. | 0016 | rbd-wcly (built) |
| Ids and prefix (section 4, `config.yaml`) | Prefix = `[a-z0-9]+` segments joined by single dashes, at most 32 characters; `gate`, `cmt` and a last segment `w` reserved. One splitter parses ids from the right. | 0017 | rbd-c396 (built) |
| Molecules and formulas | `mol pour`, `mol show`, `mol current`, `ready --mol`, `formula list`; type `molecule`; strict formula TOML subset; search `--file`, `RBD_FORMULA_PATH`, `<store>/formulas/`, `~/.rbd/formulas/`. | 0018 | rbd-h5g0 (built) |
| `stale`, `lint` | Read-only commands; lint rules per type with additive `lint_sections_<type>` config. | 0019 | rbd-wg15 (built) |
| Gates | `gate add --type human\|timer\|gh:run\|gh:pr --timeout d --await-id text`; stored, resolved by callers; no `gate check`. | 0020 | rbd-rx1a (built) |
| `convert-from-bd` | Molecules, typed gates, metadata, real types, dashed prefixes, minted ids for non-conforming bd ids. | 0021 | rbd-7w8v |
