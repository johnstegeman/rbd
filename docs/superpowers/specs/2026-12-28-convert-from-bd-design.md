# rbd convert-from-bd: implementation design

Status: design document for bead rbd-gg9k. The product contract is
`docs/design/convert-from-bd.md` (sections 0 to 13, patched with the amendments this conversation
made) and ADR 0014. This document records what the design conversation settled on top of that
contract and the shape of the build. The additions the conversation made are the numbered
decisions below; the contract is patched to match in the same change.

## Intent and why

The owner runs bd and rbd side by side and wants real bd work — issues, dependencies, gates,
comments, labels, memories — to carry on in rbd without retyping, and then leave the machine by
ordinary `rbd sync`. This reverses ADR 0013's "no import" cut for the bd-to-rbd direction only
(ADR 0014). v0.1 is shipped, so the store format, ids, sync, merge and validation are fixed: the
conversion has to land inside those rules rather than bend them. Converted data must merge,
validate and sync exactly like hand-made data.

## Goals

- `rbd convert-from-bd` reads a bd store (through `bd export --all --include-memories`, or a
  saved export via `--from <file|->`) and creates the matching records in the existing rbd store,
  all or nothing, under the store's exclusive lock.
- Every row of the mapping tables and edge rules in sections 4 to 8 of the contract is
  implemented as pure functions over parsed export lines, so it is unit tested without a store.
- A re-run adds only what is new; a second run over the same input leaves the store
  byte-identical.
- A converted store passes `rbd doctor`, and two clones converting the same fixture merge with
  zero conflicts.

## Non-goals

- No general `import`, no other input format, no bd history or versioning, no molecules or
  formulas, no `gh:pr`/`gh:run`/timer/mail gate machinery.
- No MCP tool: a migration is a human action.
- No new exit codes, error codes, dependencies or label rules. No change to id shapes, merge
  rules or readiness.

## Anti-goals

- A converted store that `rbd doctor` complains about, or that makes `validate_store` fix
  something at the next sync.
- Touching bd beyond `bd export --all --include-memories`, or writing outside the store (no
  git, no jj, no `rbd sync`).
- Silent loss: every dropped record, field, edge, label and comment is counted in the report;
  every id that cannot convert is a preflight problem naming the exact mismatch.
- A re-run that duplicates or edits anything.
- Inventing a timestamp ("now") for converted data.

## Constraints fixed elsewhere

- Store layout, exit codes and the JSON envelope: `implementation-spec.md` section 5, ADR 0010.
  Id shapes by label: `remaining-commands.md` section 1. Merge and validation: ADR 0011 and
  `sync.md`. Scope: ADR 0013, ADR 0014.
- bd is read-only. Test seams are `cfg(test)` only, never environment variables. Local resources
  and Docker only. Windows in scope. Documentation is plain, direct prose.

## Decisions taken in the design conversation

1. **Empty title.** A missing or blank bd title becomes `(untitled)` and is counted as
   `notes.empty_title` — an addition to the section 8 report schema.
2. **Memory timestamps.** A bd memory line (`{"_type":"memory","key":...,"value":...}`) carries
   no timestamp. A converted `Memory` note is written through the same writer `remember` uses,
   with no `updated_at` (never "now"): the writer takes an optional timestamp, the conversion
   passes none, and `remember` keeps passing its clock. Relate's markdown codec writes only the
   properties a node has, doctor's notes check does not look at `updated_at`, and the merge scalar
   rule reads a missing `updated_at` as the empty string (the oldest clock, still total and
   side-independent), so two identical converted notes merge with no record. Pinned by tests:
   `memories`, `prime` and `export` handle a converted memory without `updated_at`; `remember`
   with the same key and identical text is a no-op; `remember` with changed text updates it and
   sets `updated_at`; doctor's notes check stays `Ok`; and a two-clone sync of the converted
   fixture has zero conflicts.
3. **`--from` read errors.** A missing file is exit 3 (`not_found`). Any other read error is
   exit 1 (`unexpected`) with the path and the OS error in `error.details`.
4. **`--report`.** An existing path is exit 2 (usage), checked before any read or write,
   including in `--dry-run`. The file is written after the conversion transaction has committed.
   If that write fails the command exits 1 with `error.details` saying the conversion itself was
   committed.
5. **Orphan gates** (no converted gated issue) are skipped and reported under
   `skipped.orphan_gates`.
6. **Validation before the checkpoint.** `validate_store` gains one parameter: the set of
   `(label, name)` nodes created in this transaction, which rule 1 (stub removal) treats as
   present. `sync` and `doctor` pass an empty set; no rule is copied. In a conversion any other
   rule must find nothing to fix, so any `ConflictRecord` it returns is a bug: the transaction
   rolls back and the command exits 1 with the records in `error.details`.
7. **Cycle check.** The plan's precedence edge set starts from `precedence_edges(conn)` (the
   store's existing BLOCKS/WAITS_FOR/PARENT_OF edges) plus the plan's accepted edges, added in
   `created_at` order (ties by ids).
8. **Second parent on a dotted child.** Where bd has several `parent-child` edges for one child,
   the kept parent follows `validate_store` rule 4: for a dotted child id (`<parent>.<n>`) the
   parent named by the id wins when it is among the edges; otherwise the earliest `created_at`
   (ties: smaller `depends_on_id`) wins. The rest become `RELATED` with `bd_type: parent-child`,
   counted under `notes.extra_parent`. A child that already has a `PARENT_OF` parent in the
   store (from an earlier run) keeps it, and new candidate edges become `RELATED` the same way;
   existing edges are never modified.
10. **Validation hash floor of 3 for existing ids (ruling 2026-12-28, contract section 3a).**
    bd's default ids have a 3-character hash (`bd-lci`) while rbd mints at least 4
    (`MIN_HASH_LEN`, ADR 0005). The two are separated: `ids::label_shape_reason` — the shape
    check used by `validate_store` rule 6, doctor's notes check and the conversion preflight —
    accepts a hash of 3 or more, through a separate named constant for the validation floor;
    `MIN_HASH_LEN = 4` stays for minting and ADR 0005 is unchanged. It applies to Issue and Wisp
    validation alike (dotted children count the hash before the `.n` suffix, as now). Preflight
    `bad_id` uses `label_shape_reason` itself, so preflight and doctor can never disagree; a hash
    under 3 is still a `bad_id` problem. Tests: `bd-lci` validates, a 2-character hash fails,
    every id rbd mints is still at least 4 characters, the real bd fixture converts with no
    `bad_id` problems and doctor reports no errors afterwards, and sync's validation of a
    converted store appends no `bad_id` record. Id resolution is not widened: `show bd-lci`
    works, and the bare hash `lci` resolves too (exact bare-hash match, no floor).
9. **Builder checks (contract section 13).** Dotted child ids pass the prefix check without a
   store lookup; `gate-<8>` and `cmt-<8>` pass `validate_id` and the shape check; the stored
   timestamp format is `time::format_rfc3339_millis`; no label rule rejects a colon and relate's
   YAML codec round-trips `bd-type:decision` plain; the cycle check needs the store's existing
   edges.

## The build

### `crates/rbd-core/src/convert.rs`

Pure layer (no store, no process), the part section 11 asks for first:

- `Record` — `Issue(BdIssue)`, `Memory { key, value }`, `Unknown(String)` — and
  `parse_export(text) -> Result<Vec<Record>>`: one JSON object per line, blank lines skipped,
  `_type` absent or `"issue"` is an issue, `"memory"` is a memory, any other `_type` is
  `Unknown`. A line that is not valid JSON, or not an object, is exit 6 with the line number.
  CRLF endings are tolerated (the reader also strips a leading BOM).
- `BdIssue { id, map: serde_json::Map<String, Value> }` with small typed accessors (non-empty
  string, bool, integer, raw value).
- `classify(&BdIssue) -> Class` in the contract's order: `Gate` (`issue_type == "gate"` or
  `await_type` set), `Infra(kind)` (`mol_type`, or `issue_type` in {message, molecule, agent,
  role, rig, convoy, event}, or `event_kind`; the kind is the infra issue_type, else
  `molecule`, else `event`), `Wisp` (`ephemeral` true), `Issue`.
- Table functions, one per contract table row: `map_status` (status, claim flag and note
  flags), `map_type` (kept types; anything else is `task` plus `bd-type:<value>`),
  `parse_priority` (0 to 4; absent is the default 2), `map_dependency` (the section 5 table;
  `Identity` for the four identity types; `bd_type` set for the downgraded, conditional and
  unknown types; `unknown` flag for the last row), `gate_reason` (title, blank line,
  description when present, blank line, `bd gate <id>: await_type=... await_id=... timeout=...
  waiters=...` with only the set fields), `gate_id`, `comment_id`, `wisp_id`,
  `normalise_ts` (through `time::parse_rfc3339_any_millis` then `format_rfc3339_millis`),
  `normalise_labels` (drop and count empty labels, add the extra labels, sort and dedup).
- `StoreState`: existing Issue/Wisp/Gate/Comment names, each existing gate's issue and reason
  (to tell "this pair's gate from an earlier run" from an id collision), existing Wisp
  `bd-id:` labels, existing memory `key -> text`, existing Issue-to-Issue edges as
  `(type, from, to)`, existing `PARENT_OF` parents by child, and `precedence_edges`.
- `plan(records, state, prefix, skip_invalid) -> Plan`: classification, preflight, mapping,
  gate and comment derivation, the six edge rules, memories, and the report counts. Pure over
  `records` and `StoreState`, so every table row and rule is unit tested without a store.

Store and process layer:

- `read_state(conn)` reads `StoreState` inside the caller's connection.
- `write_plan(conn, plan)` creates in the contract's order: issues and wisps (full property
  set, no "now"), gates (`Gate` note plus `GATES` edge) and comments (`Comment` note plus `ON`
  edge), edges (`created_at`, `created_by`, optional `metadata` as a JSON string), memories
  through the `remember` writer with no timestamp (`memories::create_memory` takes an
  `Option<&str>`; `remember` passes its clock, the conversion passes `None`).
- `convert_from_bd(&ConvertRequest)` where `ConvertRequest` carries the data directory, prefix,
  `ConvertInput` (`Bd { dir }`, `File(path)`, `Stdin`), `dry_run`, `skip_invalid` and the actor
  for validation records. It reads the input, parses it (empty input is exit 2), then either
  runs the plan under `with_store_read` (dry run: shared lock, no writes) or opens the store
  writable under the exclusive lock, mirroring `store::write_once` (one wait deadline, relate
  write-write conflict retries), plans and writes in one transaction, runs `validate_store`
  with the created set, and rolls back with exit 1 and the records in `details` if any record
  comes back; then commits, `checkpoint_explicit()`, closes, and returns the report.
- `run_bd_export(dir)`: `bd export --all --include-memories` in `dir` by program name (`bd`,
  `bd.exe` on Windows). `NotFound` is exit 2 with
  `bd not found on PATH; pass --from <export.jsonl>`; a non-zero exit is exit 1 with stderr in
  `details`. The text is read as UTF-8 with a leading BOM tolerated.
- `cfg(test)` seam: a hook called after the issue writes (compile-time only) so a test can
  force a failure and prove the transaction rolls back.

### `crates/rbd-core/src/validate.rs`

`validate_store` takes one new parameter, `created: &BTreeSet<(String, String)>`, the
`(label, name)` nodes created in the current transaction. Rule 1 skips a node whose pair is in
the set; every other rule is unchanged. `sync` and `doctor` pass an empty set, and a new test
asserts they behave exactly as before.

### `crates/rbd-core/src/ids.rs` and `time.rs`

- `ids::domain_digest_suffix(parts, attempt, length) -> String`: the last `length` characters of
  the left-padded base-36 SHA-256 digest of the NUL-separated parts, with the attempt counter
  appended only when above zero. Behind `gate_id`, `comment_id` and the wisp hash.
  **Existing derivations do not change.** `ids::mint_short_id` (the `gate add` and `comment add`
  ids) keeps its exact input layout — issue id, actor, created_at, nonce, attempt, with the attempt
  always hashed — and is not refactored onto the new helper unless the bytes come out identical.
  Before `domain_digest_suffix` is added, golden tests pin the exact ids `gate add` and
  `comment add` produce today for fixed inputs (fixed issue id, actor, created_at, nonce and
  attempt), and they keep passing unchanged: existing stores already contain those ids.
- `time::parse_rfc3339_any_millis(text) -> Option<u128>`: general RFC 3339 (any fraction
  length, `Z` or `±HH:MM`) to epoch milliseconds. A fraction beyond milliseconds is truncated,
  never rounded, and an offset is converted to UTC; bd's second-precision timestamps become
  `2026-12-28T18:55:54.000Z`. Tests: a nanosecond fraction (truncated), a negative offset that
  crosses midnight into the next UTC day, and a plain `Z`.

### Report

The section 8 object exactly (field order and names), with `notes.empty_title` added after
`memory_key_changed`. Maps are `BTreeMap`s. Arrays are sorted: `problems` by code then id,
`orphan_gates` by id, `cycle_downgraded` by edge text, `memory_key_changed` by old then new
key, `conflicts` by key. A `conflicts` entry is `{"key": "<memory key>", "detail": "..."}`; a
`cycle_downgraded` entry is an edge-text string like `"BLOCKS bd-a -> bd-b"`. The whole report is
deterministic for one input and one store state. `source.kind` is `bd_export` when bd was run,
`file` for `--from` (including stdin). `source.prefixes` is the sorted set of id prefixes seen on
Issue-classified records (never wisps or gates, never dependency endpoints).
Text form: the counts block (one line per report key, nested values as `key=value` pairs), then
one line per problem class with the first five ids and `(+n more)`, then the last line:
`converted; run rbd sync to publish` on a conversion, `converted (<N> records dropped); run rbd
sync to publish` when `--skip-invalid` dropped N records, `dry run; nothing written` on a dry
run, and `nothing written; N preflight problems` when preflight blocked the conversion. When
preflight blocks a real conversion the report's `created` counts are all zero, `gates.by_await_type`
is empty and `templates` is zero; a blocked `--dry-run` keeps the counts it would have made.

### Exit codes and output

- 0: converted, or dry run complete (also when records were skipped by design or dropped by
  `--skip-invalid`; the dropped records stay listed in `problems`).
- 2: usage — bd missing, bad flags, empty input, an existing `--report` path.
- 3: the store (or the `--from` file) is missing.
- 5: busy (the lock could not be taken).
- 6: preflight failed, nothing written. The report is still printed (with `--json`, a success
  envelope carrying the report, exactly as `rbd doctor` prints its report and exits 6) and
  `--report` is still written.
- 1: unexpected — bd exited non-zero, a `--from` read error other than missing, a failed
  `--report` write after the commit, or validation records from the conversion.

### CLI (`crates/rbd-cli/src/main.rs`)

`Command::ConvertFromBd { from: Option<String>, bd_dir: Option<PathBuf>, dry_run: bool,
skip_invalid: bool, report: Option<PathBuf> }`. `--from` takes a path (`-` is stdin); with no
`--from`, `--bd-dir` (default the current directory) is the working directory for `bd export`.
The command resolves the store with `resolved(cli)`, checks `--report` does not exist before
touching anything, calls `convert_from_bd`, prints the report (or the envelope), writes
`--report` after the commit, and returns the exit code. It is not an MCP tool.

## Settled at the builder check

The builder check asked eight questions. Five are answered by the contract or by existing code and
are restated here so nothing is guessed: `--skip-invalid` drops the problem records and they stay
listed in `problems` (the schema has no other counter), and the command still exits 0; comment text
is written as it is, because the 65,536-byte and non-empty limits are `comment add`'s, not
validation's; `validate_store` does not look at comment text; a bd comment's `created_at` is a
required rbd property; and `wisp_id` lengths come from the store's wisp count at plan time, with the
`bd-id:` label as the fallback lookup so a re-run finds a wisp even if the count crossed a
hash-length step.

Two went to the owner and are answered: a `conflicts` entry is `{"key": "...", "detail": "..."}`
sorted by key, a `cycle_downgraded` entry is an edge-text string like `"BLOCKS bd-a -> bd-b"`;
`--skip-invalid` exits 0 with the dropped records still listed in `problems`, and the text report's
last line is `converted (<N> records dropped); run rbd sync to publish` when N > 0; `source.prefixes`
and the prefix-mismatch problem text use Issue-classified records only, never wisps or gates.

Five more were minor and are my calls:

- **`duplicate_id` with `--skip-invalid`.** The first occurrence of an id is kept; each later
  occurrence is a dropped problem record. The duplicate problem's `id` is the duplicated id and
  there is one problem entry per extra occurrence. Dependents of a dropped record drop the usual
  way (dangling edges, comments dropped).
- **`--report` on a dry run.** There is no commit, so the file is written after the planning pass:
  on a successful dry run and on a blocked-preflight exit 6, never before the input is read.
- **Missing or unparsable optional fields.** `updated_at` falls back to `created_at`; a gate's
  `updated_at` falls back to its `created_at`; a dependency's `created_at` falls back to the
  owning issue's `created_at` (the contract's rule); a comment's `created_at` falls back to the
  issue's `created_at`; a comment with no author is `unknown`. An unparsable optional timestamp is
  treated as absent, which includes Go's zero time (`0001-01-01T00:00:00Z`, before 1970).
- **Scope of the id checks.** `bad_id` and `duplicate_id` apply to Issue-classified records only,
  ones whose id is kept: a wisp mints its id, a gate's id is derived, so neither bd id can
  fail. `source.prefixes` counts Issue-classified records only, never wisps, gates or dependency
  endpoints.
- **`gates.by_await_type`** counts the rbd gates created in this run, keyed by the gate's
  `await_type` or `none` when the gate was classified by `issue_type: gate` alone.
## What is left to the builder

- Exact wording of problem `detail` strings and the text output beyond the shapes above.
- The `metadata` merge for an edge that carries `bd_type`: bd's dependency `metadata` is a JSON
  string (`"{}"` in a real export); merge `bd_type` into it when it is a JSON object.
- The order edges are processed within one dependency list, beyond the ordering rules the
  contract fixes.
- Fixture content beyond the coverage list in contract section 12, and the capture of the real
  bd export fixture from a scratch bd store (bd 1.4.1 is available locally).

## Tests

Contract section 12 (fixture, mapping rows, preflight, round trip, idempotence, atomicity, dry
run, source, sync, Windows, scale), plus:

- `notes.empty_title` counted for an empty or blank bd title.
- Memory notes are written through the `remember` writer with no `updated_at`: `memories`, `prime`
  and `export` handle a converted memory without one; `remember` with the same key and identical
  text is a no-op; `remember` with changed text updates it and sets `updated_at`; doctor's notes
  check stays `Ok`; a two-clone sync of the converted fixture has zero conflicts.
- `--skip-invalid`: exit 0, the dropped records stay in `problems`, and the last text line is
  `converted (N records dropped); run rbd sync to publish`.
- Validation floor of 3 for existing ids: `bd-lci` validates under `label_shape_reason`, a
  2-character hash fails, ids rbd mints stay at least 4 characters, the real bd fixture converts
  with zero `bad_id` problems and doctor reports no errors, sync validation of a converted store
  appends no `bad_id` record, and `show bd-lci` (and the bare hash `lci`) resolves.
- `--from`: missing file exit 3; unreadable file exit 1 with the path and the OS error in
  `error.details`.
- `--report`: existing path exit 2 before any read or write (also in `--dry-run`); the file is
  written after the commit; a failed write exits 1 with details saying the conversion committed.
- `validate_store` with an empty created set behaves exactly as before for `sync` and `doctor`.
- A dotted child with two bd parents keeps the dotted parent (rule 4 tie-break), the other
  becomes `RELATED`.
- A new edge that closes a cycle with an existing store edge is downgraded to `RELATED`.
- Golden ids for the existing derivation: fixed issue id, actor, created_at, nonce and attempt
  through `mint_short_id`, pinning the exact `gate add` and `comment add` ids, unchanged after the
  conversion helpers land.
- `parse_rfc3339_any_millis`: a nanosecond fraction (truncated, never rounded), a negative offset
  that crosses midnight into the next UTC day, and a plain `Z`.

## Documentation

Contract section 10 is already satisfied for ADR 0013, `remaining-commands.md`,
`implementation-spec.md`, `prd.md` and `README.md`. The contract is patched in this change for
`notes.empty_title`, the `conflicts` and `cycle_downgraded` element shapes, the exit-6 report
print and `--report` write, `--skip-invalid` exiting 0 with the dropped-count last line,
`source.prefixes` and the prefix-mismatch text using Issue-classified records only, and the memory
writer. Still to do: the `Unreleased` entry in `CHANGELOG.md`.
