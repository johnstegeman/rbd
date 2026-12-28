# Step 7a: comments, gates, wisps, memories, `prime`, `stats`, `doctor`, `export` — implementation design

Status: agreed in chat with the owner (bead `rbd-f8i`, molecule `rbd-mol-eh9`), 2026-12-23.

The contract is already written and accepted: `docs/design/remaining-commands.md` sections 1 to 9
and 14, ADR 0013 (v0.1 scope cuts), ADR 0012 where it touches the tool set, `docs/design/sync.md`
section 2 (the merge rules for Comment, Gate and Memory), `docs/design/readiness.md` (gates as a
readiness reason) and ADRs 0005, 0009 and 0010 (id shape, the lock, the error envelope). This
document does not restate those semantics. It records the build order the owner decided, the
owner's four changes to the playback, the reminders the builder must not lose, and what is left to
the builder.

## Intent and why

Step 7a is the last command work before v0.1: the four new note types and the commands over them,
plus the three whole-store views and the exit path. The design is settled; the only risk the owner
named is volume. So the work is sequenced into slices that each land green on their own, and the
risky integrations are pulled forward into the slice that creates the exposure rather than left to
the end.

Owner rule (carried over from step 6): if a design point turns out to be wrong or unclear, put the
question as a comment on `rbd-f8i` and keep building the parts that do not depend on it. Do not
silently deviate. Record each deviation in `docs/design/remaining-commands.md` in the same change
that makes it; write a new ADR if a decision in an accepted ADR changes.

## Goals

- Every command of remaining-commands.md sections 2 to 8 exists, with `--json`, with the exit codes
  and JSON shapes the sections give.
- The id shapes and the per-label `bad_id` check of section 1 in slice 1, in all three callers.
- Each slice green under `mise run ci` on its own.
- Section 14's 7a test list covered, including the two-clone sync case for each new note type, the
  `prime` golden files and the 2,000-issue budget, the `doctor` corruption cases and `--fix`, and
  the `export` golden with the bd dependency mapping.
- README quickstart for these commands; `docs/design/implementation-spec.md` updated only where
  the build differs from the design (section 12 of remaining-commands.md).

## Non-goals

- `import`, `gate check`, non-human gate types, `gate reopen`, `gate delete`, comment edit or
  delete, automatic wisp cleanup, formulas, molecules, `stale`, `lint`.
- The MCP server (rbd-1gc) and release packaging (rbd-kt5). Step 7b reuses 7a's core functions; no
  MCP work here.

## Anti-goals

- A slice that leaves a new note type in the work tree without validation and the merge driver
  having seen it.
- `prime` or `stats` counting wisps, or `prime` naming git, commits, pushing or any owner workflow.
- `doctor` writing anything without `--fix`, or `--fix` deleting a note file.
- A write path that bypasses `with_store_write`.

## Constraints the owner set

1. **Sync test per note type, in the slice that adds it.** Memory and comment: slice 2. Gate:
   slice 3. The merge driver and `validate` have only seen Issue notes in real runs. Memory has no
   `created_at` and takes the scalar rule of `sync.md` 2.4; Comment and Gate have `created_at` and
   take the `id_collision` path. If the driver needs a change, fix `docs/design/sync.md` first (and
   write an ADR if a decision changes), then the code.
2. **Per-label `bad_id` in slice 1, in all three callers:** sync validation, `doctor`, and the merge
   path. A Wisp note exists in the work tree (gitignored), so validation must accept the Wisp shape
   and must never report it as a durable note.
3. **`prime` (slice 4).** The Rules section is the fixed text of remaining-commands.md section 6. It
   must not mention git, commits, pushing or any workflow. Byte-identical output on repeated runs is
   a test. `prime` and `stats` count Issues only, never Wisps.
4. **`doctor` (slice 5).** Without `--fix` it is read-only under the shared lock and must not do
   the writable open that rebuilds `.relate/` — report the missing sidecar instead. With `--fix` it
   takes the exclusive lock and does not commit. It never deletes a note file.

## Reminders

- Every new write goes through `with_store_write`, so it inherits the `MERGE_HEAD` refusal and the
  exclusive lock. `wisp promote` (new Issue id, copy, delete the Wisp) is one transaction.
- `export` reads one consistent snapshot in a single read transaction.
- Per-label id shapes (remaining-commands.md section 1): Wisp `<prefix>-w-<hash>` with the ADR 0005
  hash-length rule counted over `Wisp` nodes, Gate `gate-<8>`, Comment `cmt-<8>` (8 lowercase
  base-36 characters, the last 8 of the SHA-256 digest of `(issue id, actor, created_at, nonce,
  attempt)`, retried with a new nonce and the next attempt inside the transaction on collision),
  Memory slug key.
- Free-text arguments accept `-` for stdin (UTF-8, trailing newline kept as given).

## Build order (the slices)

Each slice is a self-contained change: its core functions, its CLI surface, its tests, and green
`mise run ci`.

### Slice 1 — ids, shapes, note types

- The id derivation for Gate and Comment, the Wisp id shape, and the per-label shape rule in the
  validation module, the merge path and sync validation (the model type and the note file of each
  new label arrive in the slice that first needs it: Memory and Comment in slice 2, Gate and Wisp
  in slice 3).
- The Memory slug key rule (its derivation is slice 2).
- The per-label `bad_id` check in the validation module and its three callers: sync validation,
  the merge path, and (when it arrives in slice 5) `doctor`. Validation accepts a Wisp note and
  never reports it as a durable note.
- Tests: id derivation (determinism, nonce retry, collision inside a transaction), the per-label
  shape table, a Wisp note in the work tree accepted by validation and not counted as durable.

### Slice 2 — memories and comments

- `remember`, `recall`, `memories`, `forget`; the derived key, the 2,048-byte limit, the `-2` to
  `-9` collision chain, the single-token refusal, the `changed:false` no-op.
- `comment add`, `comment list`, `show --comments`, `comment_count`.
- Tests: the memory key derivation table (unicode, long text, collisions to `-9`, a base of 58+
  characters that collides and truncates to 58 before the suffix), the comments exit codes and JSON
  shapes, concurrent `comment add` from two processes.
- **Two-clone sync test for a mirror note (Memory, scalar rule) and for a Comment (`id_collision`
  path)**, in this slice. Driver or `sync.md` changes needed are made here, first.

### Slice 3 — gates and wisps

- `gate add`, `gate list`, `gate resolve`. Readiness already treats a non-`passed` gate as a
  reason; nothing in readiness changes.
- `wisp create`, `wisp list`, `wisp show`, `wisp close`, `wisp promote`, `wisp delete`,
  `wisp gc` (explicit only, never automatic). Wisps never appear in `ready`, `blocked`, `list`,
  `stats` issue counts, `prime` or `export` without `--include-wisps`. `dep add` and `comment add`
  refuse a Wisp endpoint with exit 6. `wisp promote` is one transaction.
- Tests: the gate lifecycle against readiness (`blocked` shows `gate`, `ready` releases the issue
  after `gate resolve`), the pending-gate counts on close and reopen (close the gated issue: `stats`,
  `prime` and `gate list` drop it; `reopen` returns it; `gate list --all` always lists it), the wisp
  invisibility checks, promote preserving fields, the `wisp gc` candidate rules table.
- **Two-clone sync test for a Gate**, in this slice.

### Slice 4 — `prime` and `stats`

- `rbd prime [--lean] [--budget n]`, `rbd stats`.
- Tests: golden files for full, lean and over-budget prime against a fixed store; prime
  byte-identical on repeated runs; the 2,000-issue budget; `stats` counts on a seeded store.
- `prime` and `stats` count Issues only. Prime's Rules text mentions none of git, commits or
  pushing.

### Slice 5 — `doctor`

- `doctor [--fix] [--stale-days n]`, `doctor conflicts`, `doctor --clear-conflicts --yes`, built on
  the step 6 validation module. Every check of remaining-commands.md section 7 in the order given.
- Read-only under the shared lock without `--fix` (no writable open, so a missing `.relate/` is
  reported, not rebuilt); exclusive lock with `--fix`, which never commits and never deletes a
  note file; fixes append to `conflicts.jsonl` like sync.
- Tests: a clean store is all `ok`, one corrupted-store case per check, `--fix` repairing only what
  section 7 allows.

### Slice 6 — `export`, then the wrap-up

- `export [--format jsonl] [--output <path>|-] [--include-wisps]`, one JSON object per line in kind
  then id order, one read transaction, the bd field names and the dependency mapping of
  remaining-commands.md section 8. No `import`.
- Tests: an `export` golden with every kind and a bd-shape check of the dependency mapping.
- README quickstart for these commands; implementation-spec.md corrections per remaining-commands.md
  section 12; a final pass over section 14's 7a list so nothing is left uncovered.

## What is left to the builder

- Internal module layout in `crates/rbd-core` and the CLI argument wiring — follow the existing
  shape (`issues`, `deps`, `claims`, `sync`, `validate` module pattern, one clap front end).
- The exact wording of the fixed `prime` Rules text, inside the five items section 6 names and nothing it forbids (no git, commit, push or workflow words).
- Test file names and the deterministic harness for the two-clone cases (reuse the step 6 harness).
- The size of each commit inside a slice.

## Settled by the builder check

A fresh builder read the document and the contract docs and asked six questions. They are settled
below; the one the owner ruled on is in the last section.

- **Per-label `bad_id` (asked: Wisp prefix, hash length, Gate/Comment length, Memory key).** From
  section 1 and ADR 0005: a Wisp id must carry the store's configured prefix (from `config.yaml`)
  and its hash must satisfy the ADR 0005 length rule counted over `Wisp` nodes, with the `<prefix>-w-`
  shape (exactly two dashes). A Gate or Comment id is exactly `gate-`/`cmt-` plus 8 lowercase
  base-36 characters — exact, not "at least". A Memory note whose key breaks the key pattern
  (`^[a-z0-9]+(-[a-z0-9]+)*$`, at most 60 characters) is a `bad_id`, and a key written by `remember`
  always satisfies the pattern, suffix included (see below).
- **Memory derived key details (owner ruling, 2026-12-23).**
  "First 8 words" is counted on the text after lowercasing, replacing each run outside `[a-z0-9]`
  with one `-`, and trimming leading and trailing `-`: the first 8 `-`-separated tokens. Truncation
  to 60 characters cuts at the last `-` boundary before character 60 when that boundary is after
  character 20, otherwise at character 60. When a collision suffix `-2`..`-9` is needed, the base is
  first truncated to 58 characters with the same rule and the suffix appended, so a final key is
  always at most 60 characters.
- **`prime` details (builder's call, except the `kind` which the document answers).** The workspace
  line's `kind` is the exact string `where` reports (`primary`, `linked_worktree`,
  `bare_repository`, `jj_workspace` or `outside_repo`: `where`'s snake_case strings). `--budget` is
  measured over the whole emitted text, including the `(N more: rbd <command>)` markers; `--lean`
  ignores `--budget` and caps at 700 characters. A "digest" in `prime` is the `list` digest line
  `<id> P<n> <type> <title>`.
- **Pending gates on closed issues (owner ruling, 2026-12-23).** They are not counted:
  `stats.gates_pending`, `prime`'s `gates` count and `gate list` without `--all` include only pending
  gates whose issue is not closed. `gate list --all` lists every gate (passed ones, and pending ones
  on closed issues). Closing a gated issue makes the counts drop and `reopen` brings them back.

## Owner rulings on the builder check

- **Memory has no `created_by`.** `Memory/<key>.md` carries `name`, `updated_at` and the text only
  (`implementation-spec.md`'s properties table and `sync.md` 2.4 are right); `remember` records no
  author. `remaining-commands.md` section 5 is corrected.
- **Contract doc corrections land with the code.** These rulings correct the contract; they are not
  deviations. `remaining-commands.md` section 5 (Memory `created_by`, the derived-key truncation at
  58 plus the suffix, the new test row) is edited in the same change as slice 2; section 3 (`gate
  list`) and section 6 (counts) are edited in the same change as slice 3.
