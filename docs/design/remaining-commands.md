# Step 7 design: the remaining commands, MCP server and release

Status: design for bead rbd-93c. Authoritative for comments, gates, wisps, memories, `prime`, `stats`, `doctor`, `export`, the MCP server and release packaging. Decisions that change the PRD are in ADR 0012 (MCP SDK) and ADR 0013 (v0.1 scope). Everything here follows the conventions already fixed: JSON envelope and exit codes (spec section 5, ADR 0010), the lock (ADR 0009), merge and validation (ADR 0011).

## 0. Scope decisions (owner rulings)

| Topic | Ruling |
|---|---|
| MCP SDK | `rmcp`, official, stdio only (ADR 0012). |
| Wisp cleanup | Explicit `wisp gc` only; never automatic. |
| Memories | Derived key (or `--key`), 2,048 bytes each, prime cap; no corpus budget. |
| Gates | Built after v0.1 (ADR 0020, bead rbd-rx1a): `gate add --type human\|timer\|gh:run\|gh:pr [--timeout d] [--await-id text]`; stored and resolved by callers, never evaluated; no `gate check` (ADR 0020). |
| Release | Archives, checksums and install scripts built by a mise task; no Homebrew tap, no crates.io publish (ADR 0013). |
| `stale`, `lint` | Built after v0.1 (ADR 0019, bead rbd-wg15): `rbd stale [--days n] [--status s] [--limit n] [--label l]... [--label-any l]...` and `rbd lint [ids...] [--status s] [--type t]`, both read-only and behind `discover_tools` in MCP. The contract is ADR 0019 and the implementation spec (section 5, command table). |
| Formulas and molecules | Built after v0.1 (ADR 0018, bead rbd-h5g0): `mol pour`, `mol show`, `mol current`, `ready --mol` and `formula list`; the contract is ADR 0018 and the implementation spec. Formulas are searched in `RBD_FORMULA_PATH`, `<store>/formulas/` and `~/.rbd/formulas/`; a name that is empty, holds `/` or `\`, is `.` or `..`, or has a character outside ASCII letters, digits, `.`, `_` and `-` is exit 2 (`usage`); a name no directory holds is exit 3 (`not_found`) naming every directory searched, and the opt-in `--unique-label` guard refuses with exit 4 (`molecule_exists`). `mol show` returns `{root, steps, progress}`, which differs from bd's `{root, issues, dependencies, ...}` subgraph. |
| `import` | Not built as a general command. `export` exists so data is never stuck. The bd-only path is `convert-from-bd` (ADR 0014, `convert-from-bd.md`). |
| GitHub exchange | Already built: it is `sync` (git on the `rbd-data` branch). Nothing else talks to GitHub in v0.1. |

## 1. Common rules

- Every command in this document follows spec section 5: `--json` envelope, exit codes 0, 2, 3, 4, 5, 6, 7, global flags (including `--color <auto|always|never>`), actor resolution. Reads take the shared lock and writes the exclusive lock (ADR 0009). Every write refuses with exit 6 while `<data>/.git/MERGE_HEAD` exists. The text output of `comments`, `memories`, `stats` and `doctor` follows spec section 13 (ADR 0024): styled, glyph-marked and wrapped on a terminal that supports it, plain piped lines as written below.
- Ids and shapes by label (the validation `bad_id` check becomes per label):

| Label | Id shape | Notes |
|---|---|---|
| Issue | `<prefix>-<hash>` and dotted children | parsed from the right by the one id splitter (ADR 0017): the last dash segment is the hash (with any `.n` child suffix), and an Issue id may not parse as a Gate, Comment or Wisp id. Validation checks the store prefix and the hash floor (see the note under the table), with a dotted child's `.n` suffix not counted toward the hash. |
| Wisp | `<prefix>-w-<hash>` | parsed from the right by the one id splitter (ADR 0017): a `w` segment before the hash makes the id a Wisp, whose prefix is everything before that `-w`. No prefix may end in `w`, and the whole prefixes `gate` and `cmt` are reserved, so no id parses as two labels. Validation checks the store prefix and the validation floor of 3 (ADR 0014; ids rbd mints still use `MIN_HASH_LEN`, 4), never `hash_length(count)`. |
| Gate | `gate-<8>` | 8 lowercase base-36 characters, the last 8 of the SHA-256 digest of (issue id, actor, created_at, nonce, attempt). A collision with an existing gate retries with a new nonce and the next attempt, inside the transaction. |
| Comment | `cmt-<8>` | same derivation over (issue id, actor, created_at, nonce, attempt). |
| Memory | slug key | section 5. |

The digest a Gate or Comment id is cut from includes the attempt counter: a colliding id retries with a new nonce and the next attempt inside the transaction, so the two attempts cannot hash to the same 8 characters.

- Validation (`bad_id`) checks an `Issue` or `Wisp` id through the one right-to-left id splitter (ADR 0017) against a validation floor of 3 hash characters (ADR 0014; ids rbd mints still use `MIN_HASH_LEN`, 4, from ADR 0005) and the store's `config.yaml` prefix only: ADR 0005 mints an id at the length the store needed at creation time and never lengthens a pre-existing one, so a shorter pre-existing hash stays valid forever. `Issue` ids get the same prefix and floor check, counting the hash before any `.n` child suffix.

- Text arguments that take free text accept `-` for "read stdin" (UTF-8, trailing newline kept as given).
- Body text is escaped on write (implementation-spec.md section 4, ADR 0023): a line that, after `trim_end`, starts exactly `## ` and whose first word folds (lowercase, then NFC compose) to `description`, `design`, `acceptance` or `notes` gets one leading space in the four body properties of an Issue and a Wisp and in the whole text (`description`) of a Comment and a Memory. All four names are escaped in every body property; a line already carrying a leading space is left alone. A gate's `reason` is frontmatter and is not escaped. The escape is one-way: `show`, `export` and every other reader return the stored text with the added space. A relate body error that still gets through is exit 6.
- Comments, gates, wisps and memories reuse the sync rules unchanged (ADR 0011): comments and gates have `created_at`, so a same-path add/add with differing `created_at` or `created_by` is an `id_collision`; Memory has no `created_at` and takes the scalar rule (section 2.4 of `sync.md`).

## 2. Comments

Storage: a `Comment` note `Comment/cmt-<8>.md`, properties `name`, `author`, `created_at`, body = text, and an `ON` edge from the comment to the issue (no edge properties). Two people commenting never touch the same file. The text is the note's whole `description` body property and takes the body-text escape on write (section 1): a marker line in the text gets one leading space, and `comment add`, `comment list` and `show --comments` return the stored text with the space.

| Command | Behavior |
|---|---|
| `comment add <issue> <text>` | Issue id resolves with the write rules (full id or exact bare hash). Text is `-` for stdin. Empty or whitespace-only text is exit 6; text over 65,536 bytes is exit 6. A closed issue accepts comments. A Wisp id is exit 6 (`comments are for issues`). Sets nothing on the issue (`updated_at` unchanged, so a comment never causes an issue merge). `author` = actor (`unknown` is allowed). Text output: the comment id. |
| `comment list <issue>` | Read rules (abbreviations allowed). Ordered by `created_at`, then id. Text output: piped, `<created_at> <author>: <first line>` blocks, then the full text indented by two spaces; on a terminal, `<author> · <relative age>` above the indented, wrapped text, one blank line between comments (spec section 13). |

`--json` data: add returns the comment object `{id, issue, author, created_at, text}` (the shape list returns; step 7a task 4). List returns `[{id, issue, author, created_at, text}]`.

`show <id> --comments` embeds the same objects under `comments` (the field is absent without the flag); `comment_count` is always filled now (it was 0 until comments existed). `rbd show` counts with one query over `ON` edges.

Comments are immutable in v0.1: no edit, no delete. Validation already deletes stubs and the validator additionally reports a Comment with no `ON` edge (`orphan_comment`, warning in `doctor`, not fixed).

## 3. Gates

A gate holds an issue until someone resolves it (a review, a decision, a deploy window). It is a `Gate` note with a `GATES` edge to the issue; readiness already treats a gate whose state is not `passed` as a `gate` reason (readiness.md, ADR 0006), so nothing in readiness changes.

Properties: `name`, `type` (`human`, `timer`, `gh:run`, `gh:pr`), `state` (`pending`, `passed`), `reason` (optional text), `timeout` (a duration of `s`/`m`/`h`/`d` segments stored as typed; required on `timer`, refused on the other three), `await_id` (1 to 256 bytes of free text with no control characters (C0, DEL, C1), stored as typed; required on `gh:run` and `gh:pr`, refused on `human` and `timer`), `checked_at` (set when the gate passes, otherwise absent), `created_at`, `updated_at`, `created_by`. `timeout` and `await_id` are written on the note only when set, never as nulls, and are fixed at creation. `failed`, `repo` and `target` are reserved and never written. The sync group for gates stays (`state`, `checked_at`) taken together (sync.md section 2); `type`, `timeout` and `await_id` are plain scalars (ADR 0020), so the resolver needs no change.

| Command | Behavior |
|---|---|
| `gate add <issue> [--reason text] [--type <type>] [--timeout <duration>] [--await-id <text>]` | Creates a pending gate on an issue. The issue must be non-closed and not a Wisp (exit 6 otherwise). `--type` is one of `human`, `timer`, `gh:run` or `gh:pr` (default `human`, ADR 0020); `--timeout` is a duration of `s`/`m`/`h`/`d` segments stored as typed, required on `timer` and refused on the other three; `--await-id` is 1 to 256 bytes of free text with no control characters (C0, DEL, C1), required on `gh:run` and `gh:pr` and refused on `human` and `timer`; any refusal is exit 2. `--reason` is free text (`-` reads stdin) and lands on the gate as its `reason` property; a blank or whitespace-only `--reason` is dropped (the gate carries no `reason`); the issue itself is not touched (`updated_at` unchanged). Text output: the gate id. `--json` data: the full gate object `{id, issue, type, state, reason, timeout, await_id, checked_at, created_at, created_by, metadata}` (`timeout` and `await_id` null when unset). |
| `gate list [<issue>] [--all]` | Pending gates whose issue is not closed, ordered by `created_at` then id; `--all` lists every gate (passed ones, and pending gates on closed issues); `<issue>` filters (read rules; a Wisp id is exit 6). Text output: `<id> <state> <type> <issue>`, then `timeout=<duration>` and `await_id=<json-quoted>` when the gate carries them (`await_id` last), then `: <first line of the reason>` when the gate has one. `--json` data: array of the gate object (`id, issue, type, state, reason, timeout, await_id, checked_at, created_at, created_by, metadata`). |
| `gate resolve <gate-id>` | Sets `state` `passed`, `checked_at` now, `updated_at` now. Passed gate: idempotent no-op (`changed:false`), nothing written. Missing gate is exit 3. Returns the gate object plus `changed` and `issue_ready` (true when the gated issue is open and has no remaining reason). Text output: `resolved <gate-id>; issue <issue> is ready` (or `is not ready`), and `already passed <gate-id>; ...` for a no-op. |

Edge cases: closing a gated issue leaves its gates alone (a pending gate on a closed issue is ignored by readiness because a closed issue is never a candidate); `reopen` restores the hold. A pending gate on a closed issue is excluded from `gate list` without `--all` and from the `prime` and `stats` gate counts (section 6); `gate list --all` always lists it. A gate id is resolved exactly (no abbreviation). An orphan gate (a `Gate` with no `GATES` edge) is refused by `gate resolve` with exit 6 (`gate <id> has no issue`). `show` already lists `GATES` in `edges.in`. There is no `gate reopen` or `gate delete` in v0.1.

## 4. Wisps

A wisp is a scratch issue that never leaves this machine. Notes live in `Wisp/<id>.md`, which the data vault's `.gitignore` already excludes; validation already rejects durable-to-wisp edges. Wisps appear only when asked: `--include-wisps` on `list`, `ready` and `export`; `blocked`, `stats` (whose issue counts never include wisps; `wisps` is its separate wisp count) and `prime` have no such flag. On `list` and `ready` (hidden alias `--include-ephemeral`; ADR 0015) it merges wisp rows into the same listing and sort order, marked `wisp: true` with `parent` null and `blocked_by` `[]`, and every filter applies to them; `export` takes its `--include-wisps` as it has since v0.1 (section 8).

v0.1 wisps are standalone: they carry no dependency edges, no comments and no gates (`dep add` and `comment add` already refuse a Wisp endpoint with exit 6). They have the Issue properties with the Wisp id shape (section 1).

| Command | Behavior |
|---|---|
| `wisp create <title> [-t type] [-p n] [-d text] [--design ...] [--acceptance ...] [--notes ...] [--label l]` | Same flags and validation as `create` minus `--parent` and `--external-ref`. Status `open`. `--json` data is the digest. |
| `wisp list [--all]` | Wisps not closed; `--all` includes closed. Same digest and order as `list`. |
| `wisp show <id>` | Full wisp (every property, no `edges`). Wisp ids resolve like issue ids (full id, bare hash is not valid here: a wisp needs the full id or an unambiguous suffix of at least 4 characters after `-w-`; ambiguity exit 6). |
| `wisp close <id> [--reason text]` | Sets `closed`, `closed_at`, `close_reason`. Closing a closed wisp is a no-op. |
| `wisp promote <id>` | Mints a new Issue id (ADR 0005 rules), copies every property and body section (keeping `created_at` and `created_by`, setting `updated_at`), deletes the wisp, all in one transaction. Output `{wisp, issue}` ids. A closed wisp promotes as a closed issue. A promoted issue becomes visible to sync at the next commit. |
| `wisp delete <id> --yes` | Deletes the note. Without `--yes`: exit 2. |
| `wisp gc [--age 24h] [--abandoned] [--force]` | Dry-run unless `--force`. Candidates: closed wisps whose `closed_at` is older than `--age`; with `--abandoned` also `open` wisps whose `updated_at` is older than `--age`. `in_progress` and `deferred` wisps are never candidates. `--age` is `<n>m`, `<n>h` or `<n>d` (other forms exit 2). `--json` data: `{dry_run, age, candidates: [ids], deleted: [ids]}` (`deleted` empty on a dry run). |

`wisp` commands never need the remote and never trigger sync. Deleting `.relate/` and reopening keeps wisps because their notes are on disk; deleting the `Wisp/` folder deletes them (nothing else can restore them).

## 5. Memories

Durable project facts. Note `Memory/<key>.md`: `name` = key, `updated_at`, body (`description`) = text. A Memory carries no `created_at` and no `created_by`: `remember` records no author. They sync like any note. The text is the note's whole `description` body property and takes the body-text escape on write (section 1): a marker line in the text gets one leading space, and `recall`, `memories` and `export` return the stored text with the space.

| Command | Behavior |
|---|---|
| `remember <text> [--key k]` | Text is `-` for stdin. Empty text or over 2,048 bytes is exit 6. With `--key`: the key is validated (`^[a-z0-9]+(-[a-z0-9]+)*$`, at most 60 characters, else exit 6); identical text under that key is a no-op (`changed: false`, `updated_at` untouched), and only differing text overwrites it (`updated_at` set, `changed: true`). Without `--key`: a single token that already looks like a key (matches the key pattern, no spaces) is exit 2 with `give an explicit --key to store a single word`. Otherwise the key is derived (below); if that key exists with different text the base is truncated to 58 characters with the same boundary rule and `-2`, `-3`, ... up to `-9` is appended (the key stays at most 60 characters; no suffix left is exit 6). Identical text under the derived key is a no-op success (`changed:false`). No author is recorded. Text output: the key. |
| `recall <key>` | Prints the text. A missing key is exit 3. Exact key only. |
| `memories [query]` | Newest `updated_at` first, then key. With `query`: case-insensitive substring match over key and text. Text output: piped, `key: first line (truncated to 80 characters)`; on a terminal, the key bold on its own line above the wrapped, two-space indented text, one blank line between memories (spec section 13). `--json` data: `[{key, text, updated_at}]` (full text). |
| `forget <key>` | Deletes the node and the note. Missing key is exit 3. Text output: `forgot <key>`. `--json` data: `null`. |

Derived key: lowercase the text (folding Latin letters with diacritics to their ASCII base letter, so `Ünïcode — ok` derives `unicode-ok`), replace each run of characters outside `[a-z0-9]` with one `-`, take the first 8 words, trim leading and trailing `-`, truncate to 60 characters (cut at a `-` boundary when one exists after character 20), reject an empty result (exit 6).

The spec's old `recall [<key>]` form is replaced by `memories`.

## 6. `prime`

`rbd prime [--lean] [--json] [--budget n]` prints the context an agent loads once per session. It is read-only, deterministic (no timestamps, no clock-dependent text), and states the checkout kind.

Full mode, in order, as plain text; `--budget` (default 6,000 characters) trims later sections first by dropping rows and appending `(N more: rbd <command>)` (memories, then ready, then your claims; the marker for your claims is `(N more: rbd list --status in_progress)`), measured over the whole text including the markers:

1. `# rbd active` then one line `workspace: <prefix> in <kind> (store <path>)` (`kind` is the exact string `where` reports: `primary`, `linked_worktree`, `bare_repository`, `jj_workspace` or `outside_repo`).
2. `counts: <open> open (<ready> ready, <blocked> blocked), <in_progress> in progress, <gates> pending gates` (`<gates>` counts only pending gates whose issue is not closed: the `gate list` rule).
`counts.open` is the count of issues whose stored status is `open`; `counts.blocked` is the open-with-a-reason count, not issues whose stored status is `blocked`.
3. `## Your claims`: in_progress issues whose `claimed_by` is the actor, one digest line each (`<id> P<n> <type> <title>`), ordered as `list`. Omitted when none.
4. `## Ready`: up to 10 ready digests in `ready` order, then `(N more: rbd ready)`.
5. `## Memories`: newest first by `updated_at` then key, `key: text` (newlines collapsed to spaces), up to 4,000 characters in total, then `(N memories not shown: rbd memories)`. Omitted when none.
6. `## Rules`, fixed text: track work in rbd; claim an issue before starting it (`rbd claim <id>`); close it with a reason (`rbd close <id> --reason ...`); record durable facts with `rbd remember`; do not edit files under `.rbd/`. It never mentions git, commits, pushing or any workflow that belongs to the owner.

Lean mode (`--lean`, target 150 tokens, hard cap 700 characters): the workspace line, the counts line, claimed ids (ids only), the top 3 ready digests, one fixed rules line. No memories.

`--json` data: `{mode, workspace: {store, prefix, kind}, counts: {open, ready, blocked, in_progress, gates_pending}, claimed: [digest], ready: [digest], memories: {shown: [{key, text}], omitted}, omitted: {ready}, text}`. `text` is the exact text output.

`rbd stats [--json]`: `{issues: {open, in_progress, blocked, deferred, closed, total}, ready, blocked_by_reasons, by_type: {...}, gates_pending, comments, memories, wisps: {open, closed}}`. `gates_pending` counts only pending gates whose issue is not closed (the `gate list` rule). All counts come from one read transaction. Piped text form: one `key: value` line per top-level field, with the nested counts as `name=count` pairs (for example `issues: open=5 in_progress=1 blocked=1 deferred=1 closed=1 total=9` and `by_type: bug=2 chore=1`). On a terminal the counts print as headed blocks (`ISSUES`, `FRONTIER`, `BY TYPE`, `GATES`, `COMMENTS`, `MEMORIES`, `WISPS`) with the labels of each block spaced to the widest label plus two; an empty `by_type` prints `(none)` under `BY TYPE`, and the terminal `BY TYPE` block is ordered count-descending then by name (spec section 13). `by_type` covers every issue including closed ones and skips a row whose `type` is missing.

## 7. `doctor`

`rbd doctor [--fix] [--stale-days n] [--json]`, plus `doctor conflicts` and `doctor --clear-conflicts --yes`. Without `--fix` it is read-only and takes the shared lock; with `--fix`, the exclusive lock. `--fix` never deletes a note file; it deletes only `.relate/`, relationship entries and stub nodes, exactly what the sync validation rules already do.

Checks, each `{check, status: ok|warn|error, message, fixable, fixed}` in this order:

| Check | What | `--fix` |
|---|---|---|
| `layout` | `.rbd/config.yaml`, `lock` path, `data/` is a git work tree on the configured branch | none (error, exit 6) |
| `ontology` | `ontology.yaml` present, header version equal to the binary's; older or missing is an error | writes the current file (never when the file is newer: error "upgrade rbd") |
| `git_config` | driver registered with this executable, `.gitattributes` and `.gitignore` canonical, `core.autocrlf=false` | re-asserts them |
| `merge_state` | `MERGE_HEAD` present | none (error: run `rbd sync`) |
| `symlinks` | tracked non-regular note paths | none (error) |
| `sidecar` | store opens read-only; `.relate/` readable | deletes `.relate/` and rebuilds by a writable open |
| `notes` | every note parses and every note file is among the nodes the sidecar's read-only open loaded (no per-note relate open); every id matches its label shape (`bad_id`); case-only collisions in the work tree | none (reports) |
| `links` | stubs, dangling targets, durable-to-wisp edges | the validation fixes |
| `graph` | cycles over BLOCKS/WAITS_FOR/PARENT_OF, issues with two parents | the validation fixes |
| `claims` | claim fields inconsistent with status (the normalisation rule) | the validation fix |
| `stale_claims` | `in_progress` claimed more than `--stale-days` ago (default 14), warning only; it scans Issue and Wisp nodes and reports a count of unparseable `claimed_at` values in the message | none (the owner decides; `rbd release <id> --force`) |
| `orphans` | Comments with no `ON` edge, Gates with no `GATES` edge | none |
| `metadata` | `Issue` and `Gate` nodes carrying more than 256 `meta.` properties (a merge never refuses on the limit, so only this check reports the union over it); warning only | none |
| `locks` | leftover `.relate.writer` / `.relate.lock` files beside a missing `.relate/` sidecar; beside a healthy sidecar they are relate's normal state | none; info only, they are harmless (lock-and-claim.md) |
| `conflicts` | unreviewed entries in `conflicts.jsonl` (count by kind) | none |


Severity (owner decision): `status` is `error` for `layout`, `ontology`, `git_config`, `merge_state`, `symlinks`, `sidecar`, `notes`, `links`, `graph` and `claims`, and `warn` for `stale_claims`, `orphans`, `metadata`, `locks` and `conflicts` (a readable `conflicts.jsonl` with entries; an unreadable or damaged one is an `error`).
`doctor` is offline: it never contacts the remote. Exit code: 0 when no `error` remains, 6 otherwise (warnings do not change it). Text form: piped, one `<status> <check>: <message>` line per check then the summary line; on a terminal, each check is marked `✓` (ok), `!` (warn) or `✗` (error) in colour, a blank line follows the checks, and the summary line is unchanged (spec section 13). `--json` data: `{checks: [...], summary: {ok, warn, error, fixed}}`. Fixes made by validation append to `conflicts.jsonl` like sync does; `doctor --fix` does not commit (the next `sync` does).

Corrected in the step 7a build: relate leaves `.relate.lock` and `.relate.writer` beside every healthy sidecar (it never unlinks the writer lease on close, and the read-only open requires `.relate.lock`), so `locks` is `ok` in a healthy store and warns only when one of those files is present beside a missing `.relate/` sidecar, where the `sidecar` check reports the `error`. A directory without `config.yaml` is not a store to resolution, so `rbd doctor` exits 3 there before the `layout` check runs; from the CLI the check reports `data/` that is not a git work tree or not on the configured branch, and its `config.yaml` arm is reached by a direct `rbd-core` call. `doctor --fix` is a write into the data work tree, so it refuses with exit 6 while `<data>/.git/MERGE_HEAD` exists, before any check runs (an error envelope, not a report); `doctor` without `--fix` still reports `merge_state` as an `error`.

Corrected in rbd-220w: `notes` reuses the single read-only open the `sidecar` check already makes and does no per-note relate open; it compares the directory listing with the loaded nodes (a case-only pair is reported once as a collision, and only a remaining unmatched note file is a not-loaded finding), falls back to a per-note parse only for a note the cheap pass flags (git conflict markers) or a parse open failure that names no note, and names the note when the open fails because a note will not parse. When the store does not open for a non-parse reason, `notes` still runs the listing checks and warns with the skip reason; the whole `rbd doctor` budget is 2 s at 2,000 issues (`mise run perf-doctor`).

`doctor conflicts [--json]` prints the entries (`ts, kind, id, fields...`, oldest first). `doctor --clear-conflicts --yes` truncates the file after printing how many entries were removed; without `--yes` it is exit 2.

## 8. `export`

`rbd export [--format jsonl] [--output <path>|-] [--include-wisps]`; default output is stdout. One JSON object per line, ordered by kind (`issue`, `gate`, `comment`, `memory`, `wisp`) then id; timestamps as stored. Reads take a shared lock; the output is a single consistent snapshot (one read transaction). Nothing is written when `--output` cannot be created (exit 1). `--output` is written through a temp file in the same directory and renamed into place, so the destination directory must be writable.

Issue lines use bd's field names where they exist so existing tooling can read them: `id, title, description, design, acceptance_criteria, notes, status, priority, issue_type, assignee, created_at, created_by, updated_at, closed_at, close_reason, labels, external_ref, claimed_by, claimed_at, dependencies, comment_count`, plus `"kind":"issue"`. `dependencies` is bd-shaped (the dependent is `issue_id`): `[{issue_id, depends_on_id, type, created_at, created_by}]` with these mappings: `BLOCKS a→b` is `{issue_id: b, depends_on_id: a, type: "blocks"}`; `WAITS_FOR w→x` is `{issue_id: w, depends_on_id: x, type: "waits-for"}`; `PARENT_OF p→c` is `{issue_id: c, depends_on_id: p, type: "parent-child"}`; `RELATED` and `DISCOVERED_FROM` keep `issue_id` = from, type `related` / `discovered-from`. Gate lines: `{kind:"gate", id, issue, type, state, reason, timeout, await_id, checked_at, created_at, created_by}`. Comment lines: `{kind:"comment", id, issue, author, created_at, text}`. Memory lines: `{kind:"memory", key, text, updated_at}`. Wisp lines follow the issue shape with `kind:"wisp"` and `dependencies: []`.

The JSONL is a one-way exit: there is no general `import` (ADR 0013); bd data comes in through `convert-from-bd` (ADR 0014). `--format` other than `jsonl` is exit 2. The `--json` envelope is not used by `export` (the output is the data); errors still use it when `--json` is given.

## 9. GitHub exchange

The exchange is `sync` (sync.md): a dedicated `rbd-data` branch of the project's own remote. v0.1 does not read or write GitHub issues, pull requests or runs, and has no `gh` integration. The README documents the setup (`rbd init` with a remote; `rbd sync`) and that the branch is ordinary git.

## 10. MCP server

Decision and rationale: ADR 0012. This section is the contract.

**Runtime.** `crates/rbd-mcp` depends on `rmcp` with default features off and `server`, `macros`, `transport-io` (and `schemars`) enabled; `tokio` with the `rt`, `macros` and `io-std` features only. Pin the exact `rmcp` version in `Cargo.toml` and record it in ADR 0012's Evidence. The server runs one current-thread runtime; every tool handler calls `rbd-core` inside `tokio::task::spawn_blocking`, so the synchronous lock wait never stalls the protocol loop. Nothing but protocol frames goes to stdout; diagnostics go to stderr. The workspace is resolved once at startup from the current directory (spec section 2); a missing store makes `rbd mcp` exit 3 with the message on stderr before the handshake. The actor comes from the same resolution as the CLI (`--actor`, `RBD_ACTOR`, git name, `unknown`); `claim` refuses `unknown`, so hosts should set `RBD_ACTOR` per agent.

**Tool results.** Success: `structuredContent` = the CLI's `data`; `content` = one text item with the same JSON, compact. Failure: `isError: true`, `structuredContent` = the envelope's `error` object (`{code, message, retryable, details?}`) and the same JSON as text. No tool returns a bare string. When the CLI `data` is not a JSON object (an array, `null` or a number), `structuredContent` is `{"value": <data>}`; the text item is the compact JSON of `structuredContent`. Tool names are snake_case; arguments mirror CLI flags with `--` removed and `-` replaced by `_`.

**Always loaded (14 tools):** `ready`, `blocked`, `list`, `show`, `create`, `update`, `close`, `claim`, `dep` (`action`: add, rm, list), `comment` (`action`: add, list), `context` (`mode`: lean or full; the `prime` text and data), `stats`, `discover_tools`, `get_tool_info`. `ready` takes an optional `mol` (the `--mol <id>` flag): with it the result is `{molecule_id, molecule_title, total_steps, ready_steps, steps}` (the CLI's `--json` data), not the `{items, next_cursor}` envelope, and `limit` still caps `steps` (ADR 0018). Read tools are annotated `readOnlyHint: true`; `close` and `update` are not destructive (nothing is lost); no tool is `openWorldHint` except `sync`. Every tool states `readOnlyHint`, `destructiveHint` and `openWorldHint` explicitly (MCP defaults the last two to true).

**Behind `discover_tools` / `get_tool_info`:** `reopen`, `release`, `gate_add`, `gate_list`, `gate_resolve`, `wisp_create`, `wisp_list`, `wisp_show`, `wisp_close`, `wisp_promote`, `wisp_delete`, `wisp_gc`, `remember`, `recall`, `memories`, `forget`, `sync`, `doctor`, `export` (returns the JSONL text, capped at 1 MiB with `truncated: true`), `mol_pour`, `mol_show`, `mol_current`, `formula_list` (ADR 0018; `mol_pour` is an ordinary write tool with no `confirm` field, and the other three are read-only). `discover_tools` returns the 23 hidden tools only, in registration order, as `[{name, summary}]`; `query` filters case-insensitively on a substring of name or summary, and no match is an empty success list. `get_tool_info(name)` returns `{name, description, input_schema}` for any registered tool; an unknown name is `not_found`. Hidden tools are still callable by name (they are registered, only left out of the initial `tools/list`). `tools/list` takes `_meta: {"include_hidden": true}` for hosts that want everything: the flag is read from `params._meta.include_hidden`, which rmcp 3.12 delivers to `list_tools` as `RequestContext.meta`.

**Destructive tools** require `confirm: true` (otherwise a `usage` error, nothing done): `forget`, `wisp_delete`, `wisp_gc` when `force` is true, `doctor` with `fix` or `clear_conflicts`. They are annotated `destructiveHint: true` (`doctor` carries `destructiveHint` for every call, since it can write with `fix` or `clear_conflicts`). `doctor` modes: `conflicts` returns the conflict record array, `clear_conflicts` the cleared count, else the report; the CLI combinations that are refused (with `fix` or `stale_days`) are `usage` errors; a report whose checks carry errors is still a successful call.

**Paging.** `list`, `ready` and `blocked` take `limit` (default 50, max 200) and `cursor`; the result is `{items, next_cursor}`. A cursor is the opaque base64 of the next offset, valid because the order is deterministic; a malformed cursor is a `usage` error. The CLI keeps `--limit` only.

**Resources and prompt.** Resource `rbd://prime` (text, the lean prime) and prompt `prime` (the full prime text as one user message). Server `instructions`: two sentences naming `context` and `discover_tools`. No raw Cypher tool, and `rbd mcp` never starts relate's own server (PRD).

**Unknown write outcome.** The core never replays a write. If the handler task is cancelled or panics after a write began, the call returns `unexpected` with `retryable: false` and the message `outcome unknown: read the issue before retrying`; this is the v0.1 form of the PRD's `indeterminate` state and is documented in the README.

**Tests.** The test client is `rmcp`'s own client over `transport-child-process` (a dev-dependency) driving the built `rbd mcp`: handshake; the 14-tool initial list; each always-loaded tool against a real store; one hidden tool through `get_tool_info` then a call; a destructive tool without `confirm`; error mapping for `busy` (a held lock, `RBD_LOCK_WAIT_MS=100`), `not_found`, `conflict`; paging across 120 issues; stdout carries only frames (a deliberately failing startup leaves stdout empty).

## 11. Release packaging

Version 0.1.0 (SemVer; `rbd --version` prints `rbd 0.1.0 (<short git commit>)`). Targets: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`.

- `mise run dist [--target t]` builds `cargo build --release --locked --target t`, then creates `dist/rbd-<version>-<target>.tar.gz` (`.zip` on Windows) holding the `rbd` binary, `LICENSE` if present, `README.md` and `CHANGELOG.md`, and writes `dist/SHA256SUMS` (one line per archive, sorted). Locally only the host target and, through Docker, the Linux targets are built; the other targets are built by the release workflow.
- `.github/workflows/release.yml` triggers on a `v*` tag, builds the five targets in one job per OS (macOS, Linux, Windows), uploads the archives, `SHA256SUMS`, `install.sh` and `install.ps1` (eight files) as a GitHub release. The file is created in the repository like `ci.yml`; nothing runs, and no tag or release is created, until the owner pushes a tag (approval required).
- `install.sh` (POSIX sh) and `install.ps1`: detect OS and architecture, download the matching archive and `SHA256SUMS` from `https://github.com/<owner>/<repo>/releases/download/v<version>/`, verify the checksum (`sha256sum` or `shasum -a 256`; `Get-FileHash` on Windows), install into `$HOME/.local/bin` (Windows: `%LOCALAPPDATA%\rbd\bin`) or `--dir`, and print the PATH hint. `<owner>/<repo>` is a single constant at the top of each script, filled in as `johnstegeman/rbd` when the owner answered on rbd-kt5. The scripts take `RBD_VERSION` (default: the version baked in at packaging) and refuse any checksum mismatch. The scripts ship as release assets; the README one-liners fetch them from `https://github.com/johnstegeman/rbd/releases/latest/download/install.sh` (and `install.ps1`). Tests run the scripts against a local `file://`-style fixture directory (no network) using a `RBD_RELEASE_BASE` override.
- `CHANGELOG.md` (Keep a Changelog format, one `0.1.0` entry listing the command set and the cuts in ADR 0013). `README.md` quickstart: install, `rbd init`, create, ready, claim, close, sync, `rbd mcp` host configuration snippet, and the limits (network file systems, Windows leg status, no import).
- No Homebrew tap, no crates.io publish, no signing/notarization in v0.1 (ADR 0013); the macOS archive carries the quarantine note in the README.

## 12. Spec changes that follow

`implementation-spec.md` section 5 is updated: the `comment`, `gate`, `wisp`, memory, `prime`, `stats`, `doctor`, `export` rows point here and are corrected (no `gate check`, `memories` replaces `recall` without arguments); section 9 points here; section 12 drops the MCP SDK item. The three implementation beads and their order are in this document's section 13.

## 13. Implementation beads

1. **rbd-f8i, step 7a: comments, gates, wisps, memories, prime, stats, doctor, export.** Sections 1 to 9 (the id shapes and per-label `bad_id` check, `show --comments`).
2. **rbd-1gc, step 7b: MCP server.** Section 10 and ADR 0012. Depends on 7a for the hidden tools; the always-loaded tools can start earlier.
3. **rbd-kt5, step 7c: release packaging, docs and CI.** Section 11 and ADR 0013 (the bead's Homebrew tap and winget/scoop drafts are cut for v0.1).

## 14. Test plan (summary)

- 7a (comments to memories): each command's exit codes and JSON shapes; gate lifecycle against readiness (`blocked` shows `gate` and `ready` releases the issue after `gate resolve`); wisp never in `ready`/`list`/`export`; wisp promote preserves fields; `wisp gc` candidate rules table; memory key derivation table (unicode, long text, collisions up to `-9`, a 58+ character base collision yielding `<base>-2` within 60 characters); concurrent `comment add` from two processes; sync of a comment, a gate and a memory across two clones.
- 7a (prime to export): `prime` golden files (full, lean, over budget) with a fixed store; `prime` byte-identical on repeated runs; `doctor` clean store is all `ok`; one corrupted-store case per check and its `--fix`; `export` golden with every kind and a bd-shape check of the dependency mapping.
- 7b: section 10 tests.
- 7c:  `dist` produces the host archive and a verifying `SHA256SUMS`; `install.sh` against a local fixture; `install.ps1` runs on the Windows CI leg and on ubuntu-latest (failing, not skipping, when pwsh/powershell is missing in CI; it may skip on a local machine without it).

## Amendments from the pi-rex adoption epic (accepted, not yet built)

- Section 1 (id shapes): with dashed prefixes the wisp rule "exactly two dashes" is replaced by the shared right-to-left splitter of ADR 0017; no prefix may end in `w`, and `gate` and `cmt` are reserved prefixes, so no id parses as two kinds. (built: rbd-c396)
- Formulas and molecules (ADR 0018): `mol pour`, `mol show`, `mol current`, `ready --mol` and `formula list` (built: rbd-h5g0). Formulas are the strict TOML subset found through `--file`, `RBD_FORMULA_PATH`, `<store>/formulas/` and `~/.rbd/formulas/`; a name no directory holds is exit 3 (`not_found`) naming every directory searched, and `--unique-label` refuses with exit 4 (`molecule_exists`). A molecule root is an Issue of type `molecule`; `mol show` returns `{root, steps, progress}`, which differs from bd's `{root, issues, dependencies, ...}` subgraph.
- Molecule steps in listings (ADR 0022, bead rbd-xs6p): `--exclude-molecule-steps` on `list` and `ready` (MCP `exclude_molecule_steps`) drops an issue with any `PARENT_OF` parent of type `molecule` before `--limit`; the root and wisps stay, the flag is display-only (an excluded step still blocks), `ready --mol` with it is exit 2, and `blocked` and `stats` have no such flag.
- Section 3 (gates): human gates only is superseded by ADR 0020 (types `timer`, `gh:run`, `gh:pr` with `--timeout` and `--await-id`, stored and resolved by callers; no `gate check`).
- Text output (ADR 0024, bead rbd-r79c; built): the text forms of `comments`, `memories`, `stats` and `doctor` follow `implementation-spec.md` section 13 — on a terminal colour, glyphs, light markdown and wrapping; piped, the lines written in this document. The `--color <auto|always|never>` global flag selects the mode over the automatic decision, and `--json` is never styled.
- The full list of amendments is in `implementation-spec.md`, "Amendments from the pi-rex adoption epic".
