# rbd convert-from-bd: converting a bd store into rbd

Status: design for bead rbd-gg9k. Authoritative for `rbd convert-from-bd`. Decision record: ADR 0014 (reverses the ADR 0013 "no import" cut for bd to rbd only), amended by ADR 0021 (see section 0a, accepted and not yet built; where section 0a and a later section disagree, section 0a wins once rbd-7w8v lands). Conventions already fixed elsewhere apply unchanged: id shapes (`remaining-commands.md` section 1), exit codes and the JSON envelope (`implementation-spec.md` section 5, ADR 0010), merge and validation rules (ADR 0011, `sync.md`).

## 0. Owner rulings (2026-12-28)

| Topic | Ruling |
|---|---|
| Input | rbd runs `bd export --all --include-memories` itself. `--from <file|->` reads a saved export instead, so conversion works without bd installed. bd is only read. |
| Ids | bd ids are kept as they are. |
| Gates | Every bd gate becomes an rbd human gate on the gated issue. |
| Wisps, pinned | bd ephemeral issues become rbd wisps. Pinned issues become normal issues with a `pinned` label. |
| Templates | rbd has no templates, formulas or molecules in v0.1. bd templates become plain issues labelled `template`. Molecules and infra beads are skipped and counted. |
| Re-run | Existing ids are skipped and never modified. `--dry-run` writes nothing. |
| Target | The existing rbd store, under the exclusive lock. The user runs `rbd sync` afterwards. |

Designer rulings below (sections 3 to 9) fill the rest; each is marked and the owner may overrule any of them.


## 0a. Amendment (ADR 0021, bead rbd-7w8v): accepted, not yet built

Builds after the beads rbd-h5g0 (molecules), rbd-rx1a (gate types), rbd-wcly (types, metadata) and rbd-c396 (dashed prefixes). Until then the sections below describe the shipped 0.2.0 behaviour.

| Topic | Amended rule |
|---|---|
| Ids | Keep a bd id when it is a valid rbd Issue id for the store prefix (the shared splitter of ADR 0017 decides). Otherwise mint a fresh id and add the label `bd-id:<old id>` (as wisps do). Molecule roots and protos (`<prefix>-mol-<hash>`, `<prefix>-proto-<hash>`) fall here; a root's steps become `<newroot>.1..N` in bd's dotted order (then `created_at`, then id). Edges, parents, comments and gate attachments are remapped through the same id map. A re-run finds a minted node by its `bd-id:` label and skips it. |
| Cutover | One-shot with bd frozen before the real run. Re-runs skip existing ids and never modify them. No `--refresh`. |
| Molecules | A non-template `molecule` issue with `mol_type` empty or `work` converts to an rbd molecule root (ADR 0018) with its parent-child descendants as steps, keeping labels (including `step:` and `ws:`), statuses and closed state. Closed molecules convert. `mol_type` swarm or patrol and the infra types stay skipped (`skipped.infra`). Templates and protos keep the `deferred` plus `template` treatment. `mol.formula` is set only when bd carries `source_formula`. |
| Gates | `timer` becomes a timer gate with `timeout`; `gh:run` and `gh:pr` become gh gates with `await_id`; `human` stays human (ADR 0020). Any other `await_type`, or a timer or gh gate missing its timeout or `await_id`, stays a human gate with the condition in `reason` and is counted under `gates.degraded`. One bd gate on N issues is still N rbd gates; gate metadata is copied to each. |
| Metadata | bd issue `metadata` maps to the flat string map of ADR 0016: strings kept, numbers and booleans as JSON text, nested objects flattened with `.`, arrays as JSON text. Keys or values that break the key grammar or limits (256 keys, 128-byte keys, 1,024-byte values) are dropped and counted by key under `dropped.metadata_keys`; this is a note, not a problem. `metadata` leaves the `dropped.fields` list. |
| Issue types | `decision`, `spike`, `story` become real types. `bd-type:<value>` is written only for bd types rbd still lacks (such as `milestone`), which become `task`. |
| Prefix | Preflight accepts a dashed store prefix equal to the bd prefix and uses the shared splitter for every id check. The hash floors (3 existing, 4 minted) are unchanged. |
| Report | Adds `minted` (count and `by_reason`), `gates.degraded`, `dropped.metadata_keys`, and molecule and step counts under `created`. |
| Verification | On a copy or a saved export of the pi-rex store only, never the real store: 381 issues, 52 gate issues, 5 open. Record on the bead: counts by kind, minted ids, gates created and orphans, dropped metadata keys, degraded gates. |

## 1. Command

```
rbd convert-from-bd [--from <file|->] [--bd-dir <path>] [--dry-run] [--skip-invalid] [--report <path>] [--json]
```

- No `--from`: run `bd export --all --include-memories` with the working directory `--bd-dir` (default: the current directory) and read its stdout. `bd` not on PATH is exit 2 with `bd not found on PATH; pass --from <export.jsonl>`. A non-zero `bd` exit is exit 1 (`unexpected`) with `error.details.stderr`. Nothing about the bd store is changed: no `bd` command other than `export` is ever run.
- `--from -` reads stdin. An empty input is exit 2.
- `--dry-run`: runs the whole read, mapping and preflight, prints the report, takes only the shared lock, writes nothing.
- `--skip-invalid`: see section 3.
- `--report <path>`: also writes the full report (JSON) to the path; the path must not exist.
- The command is available in the CLI only. It is not an MCP tool (a migration is a human action).
- The store is resolved as for every other command. A missing store is exit 3 (`rbd init` first). The store's `config.yaml` prefix decides which bd ids are valid (section 3) under the ADR 0017 prefix rule (dashed prefixes are allowed).

Output (text): the counts block of section 8, then one line per problem class with the first five ids and `(+n more)`. `--json`: the envelope with `data` set to the report object of section 8. When preflight fails (exit 6) the report is still printed — with `--json`, a success envelope carrying the report, as `rbd doctor` does — and `--report` is still written; nothing is written to the store.

Exit codes: 0 converted (or dry-run complete), also when records were skipped by design or by `--skip-invalid`; 2 usage (bd missing, bad flags, empty input, an existing `--report` path); 3 missing store or missing `--from` file; 5 busy; 6 preflight validation failure (nothing written); 1 unexpected. No new exit codes or error codes.

## 2. Reading the export

The export is JSONL. Each line is one JSON object:

- `"_type": "memory"`: a memory line `{_type, key, value}`.
- No `_type`, or `"_type": "issue"`: an issue line (older bd versions write no `_type`).
- Any other `_type`: skipped, counted under `skipped.unknown_type`.

A line that is not valid JSON is exit 6 with the line number, before anything is written. Unknown JSON fields on an issue are ignored. Timestamps are parsed as RFC 3339 and written in rbd's stored timestamp format (the same formatter `create` uses); an unparsable required timestamp (`created_at`) fails preflight for that record.

The whole input is read into memory and planned before the first write (a bd store of tens of thousands of issues is a few tens of MB).

## 3. Preflight (all or nothing)

Preflight classifies every record, builds the plan, and checks it. Any record that cannot convert is a **preflight problem**. Without `--skip-invalid`, one or more problems is exit 6, nothing is written, and the report lists them all (not just the first). With `--skip-invalid`, the problem records are dropped and counted, and everything that depended on them is dropped too (dangling-edge rule, section 5).

Problems:

| Code | Condition |
|---|---|
| `bad_id` | The id fails the same shape check `doctor` and `sync` validation use (`label_shape_reason`), including the store prefix check and the validation hash floor of 3 (section 3a). Applies to Issue-classified records only (the ids that are kept); a wisp's or gate's bd id never fails. Preflight and `doctor` must never disagree. The report names the prefixes found among those records and the store's prefix, so the fix is visible: run the conversion into a store created with the bd prefix (`rbd init --prefix <p>`). A memory line whose key is invalid and whose text has no word to derive a key from is also a `bad_id` problem. So is a wisp whose minted id is taken at every hash length the id shape allows (section 7): the collision search stops at the padded digest width or the 64-character id limit instead of looping. |
| `duplicate_id` | The same id twice in the input. |
| `bad_priority` | Priority outside 0 to 4, on an Issue or Wisp record (a gate's priority is not written, so it is never checked). |
| `bad_timestamp` | `created_at` missing or unparsable. |
| `bad_text` | A memory over 2,048 bytes. Never truncated. |

**3a. Hash floor (ruling 2026-12-28).** bd's default ids have a 3-character hash (`bd-lci`), while rbd mints at least 4 (ADR 0005, `MIN_HASH_LEN`). The two are separated: ids rbd mints keep the floor of 4, and the shape check that validates an existing id (`label_shape_reason`, used by `validate_store` rule 6, `doctor` and this preflight) accepts a hash of 3 or more. A converted store therefore passes `doctor`, and a hash under 3 is a `bad_id` problem. The change applies to Issue and Wisp validation alike and to nothing that mints ids.

Everything else (dropped dependency types, dropped fields, skipped templates and so on) is a counted note in the report, not a problem. When preflight blocks a real conversion the report's `created` counts are all zero, `gates.by_await_type` is empty and `templates` is zero; a blocked `--dry-run` keeps the counts it would have made.

## 4. Issues

Classification, first match wins:

1. `issue_type` gate, or `await_type` set: a **gate** (section 6).
2. `mol_type` set, or `issue_type` in {`message`, `molecule`, `agent`, `role`, `rig`, `convoy`, `event`}, or `event_kind` set: **skipped**, counted under `skipped.infra` (with the per-type counts). These never enter rbd and edges to or from them are dropped.
3. `ephemeral` true: a **wisp** (section 7).
4. Otherwise: an **issue**, with `template` handling below.

Mapping:

| rbd property | From bd | Rule |
|---|---|---|
| `name` | `id` | Kept as is. |
| `title`, body sections `description`, `design`, `acceptance` (from `acceptance_criteria`), `notes` | same | Copied unchanged. An empty `title` is `(untitled)`; counted. |
| `status` | `status` | Table below. |
| `type` | `issue_type` | `task`, `bug`, `feature`, `epic`, `chore` kept. Empty becomes `task`. Any other value (`decision`, `spike`, `story`, `milestone`, ...) becomes `task` plus the label `bd-type:<value>`. |
| `priority` | `priority` | Same number, 0 to 4. |
| `assignee` | `assignee` | Copied. |
| `labels` | `labels` | Copied, then deduplicated and sorted (the way `create` stores them), plus the labels added by this section. A blank (empty or whitespace-only) label is dropped and counted under `dropped.labels`; every other label is kept. |
| `created_at`, `updated_at`, `closed_at`, `close_reason` | same | Preserved as in bd. A `closed` issue with no `closed_at` gets `updated_at`. `closed_at` and `close_reason` are written only when the converted status is `closed`. |
| `created_by` | `created_by` | Copied; absent stays absent. |
| `external_ref` | `external_ref` | Copied. |
| `claimed_by`, `claimed_at` | see below | Only for `in_progress`. |

Status:

| bd status | rbd | Notes |
|---|---|---|
| `open` | `open` | |
| `in_progress` | `in_progress` with `claimed_by` = `assignee` and `claimed_at` = `started_at`, else `updated_at` | With no assignee: becomes `open` (the merge rule would do the same), counted under `notes.in_progress_unclaimed`. |
| `hooked` | as `in_progress` | |
| `blocked` | `open` | rbd computes blocking; `blocked` is not settable. Counted under `notes.blocked_to_open`. |
| `deferred` | `deferred` | |
| `closed` | `closed` | |
| `pinned` | `open` plus the label `pinned` | |
| anything else | `open` | Counted, with the value, under `notes.unknown_status`. |

A bd issue with `pinned: true` gets the label `pinned` whatever its status.

**Templates** (`is_template` true): the issue is created with status `deferred` and the label `template`, plus the mapped fields above. `deferred` keeps it out of `ready` and `blocked`, and the `deferred_ancestor` rule keeps template children out too, so a template tree never appears as work. Closed templates stay `closed`. If rbd later gains templates, a one-off pass promotes issues labelled `template`.

Fields rbd has no property for are dropped and counted by name under `dropped.fields`: `spec_id`, `owner`, `estimated_minutes`, `due_at`, `defer_until`, `started_at` (after its use for `claimed_at`), `closed_by_session`, `metadata`, `sender`, `no_history`, `wisp_type`, `storage_class`, `compaction_*`, `source_system`, `source_formula`, `source_location`, `bonded_from`, `work_type`, lease fields. The builder verifies this list against spec section 5's Issue row; a property that row has is mapped, not dropped.

## 5. Dependencies

bd stores every edge on the dependent: `{issue_id, depends_on_id, type}` means `issue_id` depends on `depends_on_id`. The mapping is the inverse of `export` (`remaining-commands.md` section 8):

| bd type | rbd edge | Direction |
|---|---|---|
| `blocks` | `BLOCKS` | `depends_on_id` to `issue_id` (blocker to blocked) |
| `parent-child` | `PARENT_OF` | `depends_on_id` to `issue_id` (parent to child) |
| `waits-for` | `WAITS_FOR` | `issue_id` to `depends_on_id` (waiter to awaited) |
| `related`, `relates-to` | `RELATED` | as stored |
| `discovered-from` | `DISCOVERED_FROM` | `issue_id` to `depends_on_id` (new to origin) |
| `conditional-blocks`, `tracks`, `duplicates`, `supersedes`, `replies-to`, `until`, `caused-by`, `validates`, `delegated-from` | `RELATED` | as stored; `metadata` is `{"bd_type": "<type>"}` (merged into any bd metadata). `conditional-blocks` is deliberately not a `BLOCKS`: it means "runs only if the other fails", which would wrongly hold the issue. |
| `authored-by`, `assigned-to`, `approved-by`, `attests` | none | Identity edges, not issue relations; counted under `dropped.edges.identity`. |
| anything else | `RELATED` with `bd_type` | counted under `notes.unknown_dep_type`. |

Each created edge carries `created_at` and `created_by` from the bd dependency (the issue's `created_at` if the dependency has none).

Edge rules, applied in this order; a dropped edge is counted with its reason under `dropped.edges`:

1. **Wisp endpoint**: wisps carry no edges. Dropped.
2. **Dangling**: either endpoint is not a converted Issue (skipped infra, preflight-dropped, or a gate). Dropped. Exception: an edge whose `depends_on_id` is a bd **gate** issue is the gate attachment (section 6), not an edge.
3. **Second parent**: an issue has at most one `PARENT_OF` parent. When bd has several `parent-child` edges for one child, the kept parent follows `validate_store` rule 4 so a converted store never trips it at sync: for a dotted child id (`<parent>.<n>`) the parent named by the id wins when it is among the edges; otherwise the earliest `created_at` (ties: smaller `depends_on_id`) wins. The other edges become `RELATED` with `bd_type` `parent-child`, counted under `notes.extra_parent`.
4. **Cycle**: the `BLOCKS`/`WAITS_FOR`/`PARENT_OF` edges are added in walk order: `created_at` order, ties by edge type and then the two ids. An edge that would close a cycle in the blocking relation, or a `PARENT_OF` cycle, becomes `RELATED` with `bd_type` set and is counted under `notes.cycle_downgraded`, with the edge named in the report. An edge whose precedence pair the blocking relation already holds without closing a cycle stays as it is: no downgrade, and `notes.cycle_downgraded` stays empty for it. The blocking relation was supposed to be acyclic in bd; this keeps a damaged store from importing a deadlock.
5. **Self edge**: dropped.
6. **Duplicate**: two bd edges that map to the same rbd edge collapse to one.

## 6. Gates

A bd gate is an issue (`issue_type` gate or `await_type` set) that other issues depend on. The gated issues are those with a `blocks` or `waits-for` dependency whose `depends_on_id` is the gate. For each pair (gate G, gated issue X) with X converted as an Issue (not a wisp, not skipped) an rbd `Gate` is created, with a `GATES` edge from the gate to X.

| rbd Gate property | Value |
|---|---|
| `name` | `gate-` plus 8 lowercase base-36 characters: the last 8 of the SHA-256 digest of (`"convert-from-bd"`, G id, X id). Deterministic, so a re-run finds the same id and skips (section 9). A collision with a different existing gate retries with an attempt counter, as for `gate add`. |
| `type` | `human` |
| `state` | `passed` when G's status is `closed` (then `checked_at` = G's `closed_at`, else G's `updated_at`, which is `created_at` when bd has none); otherwise `pending` with no `checked_at`. |
| `reason` | Built text, below. |
| `created_at`, `updated_at`, `created_by` | From G (`updated_at` from G). |

`reason` text (so nothing is lost): the gate's title, a blank line, the gate's description when present, then a final line `bd gate <G id>: await_type=<t> await_id=<id> timeout=<duration> waiters=<a,b>` with the fields that are set. Example: `bd gate bd-x1f3: await_type=gh:pr await_id=42 timeout=24h0m0s`.

Because gh and timer gates are not built in v0.1, a converted gh/timer/mail gate holds its issue like a human gate: a person resolves it with `rbd gate resolve`. That is the ruling (owner: convert as human gates); the report counts them by `await_type` under `gates.by_await_type` so the user can see which gates were automatic in bd.

A gate with no converted gated issue is an **orphan**: not converted, counted under `skipped.orphan_gates` with its id. A gate on an issue that is itself `closed` converts as is (a pending gate on a closed issue is ignored by readiness, `remaining-commands.md` section 3). A gate's own `labels`, `comments` and other dependencies are dropped and counted.

## 7. Wisps

An `ephemeral` bd issue becomes an rbd Wisp (local only, never committed). Properties as for issues (status table, type, priority, labels, timestamps); the dropped-fields rule applies. A wisp carries no edges, comments or gates, so those are counted as dropped.

Wisp ids are **minted**, not kept: bd wisp ids (`bd-wisp-...`) do not have the rbd Wisp shape `<prefix>-w-<hash>`, and nothing references a wisp. The id is `<prefix>-w-<hash>` with the hash cut from the SHA-256 of (`"convert-from-bd"`, bd id), at the length `create` would use for a new wisp (never under `MIN_HASH_LEN`), so a re-run finds the same wisp. The bd id is kept as the label `bd-id:<id>` so it can be traced.

## 8. Comments, memories, report

**Comments.** Each bd comment on a converted Issue becomes an rbd `Comment`: `name` `cmt-<8>` cut from the SHA-256 of (`"convert-from-bd"`, issue id, bd comment id), `author` and `created_at` from bd, the text as the body, an `ON` edge to the issue. Comments on wisps, skipped issues and gates are dropped and counted. An empty text is dropped and counted. A bd comment with no id of its own is hashed with a positional discriminator instead, `#idx-<index>` (its 0-based index on the issue), which keeps two id-less comments on one issue apart but is stable only while the comment list is unchanged.

**Memories.** For each memory line: the key is kept when it matches `^[a-z0-9]+(-[a-z0-9]+)*$` and is at most 60 characters. Otherwise the key is derived as `remember` derives one (lowercase, runs of other characters to one dash, truncated at 58 characters, collision suffix `-2` to `-9`), counted under `notes.memory_key_changed` with old and new keys in the report. A memory is written through the same writer `remember` uses, with no `updated_at` (bd memory lines carry no timestamp and no "now" is invented). An existing memory with that key is never changed: same text is a no-op (counted as skipped-existing), different text is a skip and is listed under `conflicts`. Over 2,048 bytes is a preflight problem (`bad_text`).

**Report** (`--json` `data`, also the text counts):

```json
{
  "mode": "convert" | "dry_run",
  "source": {"kind": "bd_export" | "file", "records": 0, "prefixes": ["bd"]},
  "created": {"issues": 0, "wisps": 0, "gates": 0, "comments": 0, "memories": 0, "edges": {"BLOCKS": 0, "WAITS_FOR": 0, "PARENT_OF": 0, "RELATED": 0, "DISCOVERED_FROM": 0}},
  "existing_skipped": {"issues": 0, "wisps": 0, "gates": 0, "comments": 0, "memories": 0, "edges": 0},
  "skipped": {"infra": {"total": 0, "by_type": {}}, "orphan_gates": [], "unknown_type": 0},
  "gates": {"by_await_type": {}},
  "dropped": {"edges": {"dangling": 0, "wisp": 0, "identity": 0, "self": 0, "duplicate": 0}, "fields": {}, "labels": 0, "comments": 0},
  "notes": {"blocked_to_open": 0, "in_progress_unclaimed": 0, "extra_parent": 0, "cycle_downgraded": [], "unknown_status": {}, "unknown_dep_type": {}, "memory_key_changed": [], "empty_title": 0},
  "templates": 0,
  "problems": [{"code": "bad_id", "id": "...", "detail": "..."}],
  "conflicts": [{"key": "...", "detail": "..."}]
}
```

Maps are keyed by the observed value and sorted. Arrays are sorted: `problems` by code then id, `orphan_gates` by id, `cycle_downgraded` by edge text, `memory_key_changed` by old then new key, `conflicts` by key. A `conflicts` entry is `{"key": "<memory key>", "detail": "..."}` (an existing memory has different text); a `cycle_downgraded` entry is an edge-text string like `"BLOCKS bd-a -> bd-b"`. `source.prefixes` is the sorted set of prefixes seen on Issue-classified records (never wisps or gates). The report is deterministic for one input and one store state.

## 9. Writing, idempotence, atomicity

- One write transaction under the exclusive lock (`busy` is exit 5, retryable). Validation runs before the explicit checkpoint, as for `sync` (ADR 0011), through `validate_store` with one addition: relate writes note files only at checkpoint, so rule 1 (delete every node with no note file) would delete everything this transaction just created. `validate_store` gains a parameter, the set of `(label, name)` nodes created in this transaction, which rule 1 treats as present; `sync` and `doctor` pass an empty set, and no rule is copied into a second function. In a conversion every other rule must find nothing to fix (the plan already guarantees it); any `ConflictRecord` it returns is a bug, not a repair: the transaction rolls back and the command exits 1 (`unexpected`) with the records in `error.details`. Any failure rolls the whole conversion back: either every record is created or none is. The new parameter is covered by a test that a `sync`/`doctor` call with an empty set behaves as before.
- **Existing ids are skipped, never modified**: an Issue or Wisp whose id already exists, a Gate or Comment whose derived id already exists, an edge already present, a memory key already present. A re-run after more bd work adds only what is new. This is deliberately not a merge: an issue edited in bd after the first conversion is not updated in rbd. Re-converting after rbd-side changes is safe; re-converting to pick up bd-side edits is not supported (convert into a fresh store instead).
- An edge whose endpoint exists only in the store from an earlier run is valid (the target is looked up in the store as well as the plan).
- Creation order inside the transaction: issues and wisps, then gates and comments, then edges, then memories. `updated_at` and all timestamps are the bd values, never "now": a converted issue sorts and merges exactly as the bd data says. No converted note gets a "now" timestamp.
- The command never writes outside the store, never runs `rbd sync`, and never touches git or jj. The report says the next step in its last text line: `converted; run rbd sync to publish`, or `converted (<N> records dropped); run rbd sync to publish` when `--skip-invalid` dropped N records. No version-control step is prescribed in this document or in the command's output beyond that line.
- Windows: `bd` is run by name (`bd`, `bd.exe`), paths use the platform separator, and the export is read as UTF-8 with a leading BOM tolerated.

## 10. Spec and doc changes

- ADR 0014 (new). ADR 0013's `import` bullet is amended to point at it.
- `implementation-spec.md` section 5: a `convert-from-bd` row pointing here.
- `remaining-commands.md` section 0 table: the `import` row says "Not built for general input; `convert-from-bd` is the bd-only path (ADR 0014)". Section 8's "one-way exit" sentence keeps `export` as one-way and says the bd path is `convert-from-bd`.
- PRD non-goals bullet and README "no import" bullet: reworded to say there is no general `import`, and that `rbd convert-from-bd` converts a bd store.
- CHANGELOG: an `Unreleased` entry.

## 11. Implementation beads

One bead, rbd-gg9k (this design is its contract). Suggested split inside it, in order: reader and classifier (sections 2 to 4) with the preflight; dependency and gate mapping (sections 5 and 6); the transaction, idempotence and report (sections 8 and 9); the bd subprocess and CLI surface (section 1). Pure functions first (`bd line -> plan`), so the mapping is unit tested without a store.

## 12. Test plan

- **Fixture**: a checked-in `bd-export.jsonl` (hand-written, about 40 lines) covering every row of sections 4 to 8: each status, each mapped and unmapped issue type, pinned, template (with a child), ephemeral, infra (message, molecule, agent), a closed issue without `closed_at`, a gate of each `await_type` with one and two gated issues, an orphan gate, a closed gate, every dependency type including `conditional-blocks`, a second parent, a blocking cycle, a dangling edge, a dotted child id, comments, labels (one invalid), memories (valid key, long key, over 2,048 bytes in a separate negative fixture), an unknown `_type`, and a different prefix in a second negative fixture. A second fixture is the same data captured from a real `bd export --all --include-memories` of a scratch bd store (generated locally with the installed bd, checked in, never from the owner's real stores).
- **Mapping** (unit): one test per table row of sections 4, 5 and 6, including the exact edge directions and the `reason` text.
- **Preflight**: each problem code gives exit 6 and writes nothing (store files byte-identical before and after); `--skip-invalid` converts the rest and drops dependents; report lists every problem.
- **Round trip**: convert the fixture, then `rbd export` and compare against the fixture's expected fields (ids, titles, status, type, priority, dependencies in bd shape, comments, memories); readiness after conversion matches an expected ready/blocked set computed by hand (including a pending converted gate holding its issue, a passed gate not holding, a template tree in neither `ready` nor `blocked`, `conditional-blocks` not blocking).
- **Idempotence**: a second run creates nothing and changes no file (byte-identical store); a run after appending new bd lines adds only those; the `existing_skipped` counts are right.
- **Atomicity**: an injected failure after the issue writes (test seam in the library, `cfg(test)` only, never an environment variable) leaves no partial store.
- **Dry run**: same report as a real run for the same input, no store change, shared lock only (a concurrent reader is not blocked).
- **Source**: `--from file`, `--from -`, empty input exit 2, invalid JSON exit 6 with the line number, `bd` missing exit 2 (PATH override in the test), a fake `bd` script that prints the fixture (and one that fails, giving exit 1 with stderr in details). A test with the real `bd` runs only where bd is installed and is `#[ignore]` otherwise.
- **Sync**: after conversion and `rbd sync`, a clone sees the same issues, gates and comments and no wisps; merging a second clone's converted data of the same fixture gives zero conflicts (deterministic gate and comment ids).
- **Windows**: the CRLF and BOM export, the `bd.exe` lookup, and path separators in `--report`.
- **Scale**: 2,000 issues with 3,000 edges, an `#[ignore]`d perf probe like the others, with two budgets. The phase rbd controls, the read, the mapping, the edge rules and the preflight, runs as a dry run over the same export and stays under 10 seconds. The whole conversion allows 60 seconds, because relate's checkpoint writes one note per note at about 9.5 ms per note on APFS (ADR 0001), roughly 19 s for 2,000 notes, and rbd cannot shorten that.
- **Derivation and time helpers**: golden tests pin the exact `gate add` and `comment add` ids the current `mint_short_id` produces for fixed inputs and keep passing unchanged (existing stores hold those ids); `parse_rfc3339_any_millis` truncates fractions beyond milliseconds (never rounds) and converts offsets to UTC, tested with a nanosecond fraction, a negative offset that crosses midnight into the next UTC day, and a plain `Z`.

## 13. Builder checks (answer in the bead before coding)

1. Does the store's prefix check accept a dotted child id whose parent is in the same batch (section 3)? It must, exactly as `create --parent` does.
2. Is `validate_id` for a Gate and Comment id strict enough that a derived `gate-<8>` and `cmt-<8>` pass it (they do by shape, but confirm)?
3. Which timestamp formatter does `create` use, so converted values match the stored format?
4. Does rbd's label validation have a rule that rejects `bd-type:<value>` or `bd-id:<id>` (a colon)? If so, propose the replacement spelling in the bead; do not change the label rules.
5. Does the cycle check need the existing store's edges as well as the plan (section 5, rule 4)? It must; start from `precedence_edges(conn)`.
