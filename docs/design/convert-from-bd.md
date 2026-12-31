# rbd convert-from-bd: converting a bd store into rbd

Status: design for bead rbd-gg9k, amended and built by bead rbd-7w8v. Authoritative for `rbd convert-from-bd`. Decision record: ADR 0014 (reverses the ADR 0013 "no import" cut for bd to rbd only), amended by ADR 0021 (see section 0a, the built behaviour; sections 3 to 9 are amended to match it, and where anything is still ambiguous section 0a wins). Conventions already fixed elsewhere apply unchanged: id shapes (`remaining-commands.md` section 1), exit codes and the JSON envelope (`implementation-spec.md` section 5, ADR 0010), merge and validation rules (ADR 0011, `sync.md`).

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


## 0a. Amendment (ADR 0021, bead rbd-7w8v): built

Built by rbd-7w8v after the beads rbd-h5g0 (molecules), rbd-rx1a (gate types), rbd-wcly (types, metadata) and rbd-c396 (dashed prefixes). The rules below are the built behaviour and the sections that follow are amended to match them.

| Topic | Amended rule |
|---|---|
| Ids | Keep a bd id when it is a valid rbd Issue id for the store prefix: the shared splitter of ADR 0017 (`label_shape_reason("Issue", id, prefix)`) decides, including the prefix check and the hash floor of 3. Otherwise a record inside a converted molecule tree gets a child id of its mapped parent `P` (a unique numeric dotted suffix after its bd parent is kept as `<P>.<n>`; siblings without one take `<P>.<k>` in the topological order of their `blocks` edges, then `(created_at, id)`, `k` the lowest free positive integer, gaps never closed), and any other Issue-classified id in the store prefix's namespace is minted as `<prefix>-<hash>`: the last `L` base-36 characters of the SHA-256 of (`"convert-from-bd"`, bd id), `L` starting at `hash_length` of the export's record count (never the store's issue count), lengthened one character to the left on a collision up to `MAX_ID_LEN` and the padded digest width, exhaustion being a `bad_id` problem. An Issue-classified id with a foreign prefix is a `bad_id` preflight problem with the `rbd init --prefix <p>` hint and nothing is minted for it. Every minted note carries the label `bd-id:<old id>`; edges, parents, comments and gate attachments are remapped through the one id map. A re-run finds a minted node by its `bd-id:` label and skips it, so the same export into two fresh stores yields the same ids and a re-run adds nothing. |
| Cutover | One-shot with bd frozen before the real run. Re-runs skip existing ids and never modify them. No `--refresh`. |
| Molecules | A non-template bd `molecule` issue with `mol_type` empty or `work` converts to an rbd molecule root (an Issue note of type `molecule`, ADR 0018) with its parent-child descendants, keeping labels (including `step:` and `ws:`), statuses and closed state. Closed molecules convert. Only the direct children of the root are its steps (`mol show`, `mol current`, `ready --mol`, `--exclude-molecule-steps`); deeper descendants are ordinary child issues of their parent. `mol_type` swarm or patrol and the infra types (`message`, `agent`, `role`, `rig`, `convoy`, `event`, `event_kind`) stay skipped under `skipped.infra`. A bd template whose `issue_type` is `molecule` (a proto) is not a molecule root: it converts to an Issue of type `epic` with the labels `template` and `bd-type:molecule`, status `deferred` (or `closed` when bd had it closed), counted in `templates`; its children are ordinary template issues. A gate inside a molecule becomes a Gate note on its gated step — never a step, never kept and never counted in `minted`. `mol.formula` is set only when bd carries `source_formula`. |
| Gates | `type` comes from the bd gate's `await_type`: `timer` becomes a timer gate whose `timeout` is converted from bd's `timeout` (an integer number of nanoseconds or a Go duration string, converted to a whole number of seconds in the canonical form `d`, `h`, `m`, `s`, largest first, zero parts omitted: `24h0m0s` → `1d`, `90m` → `1h30m`, `1800000000000` → `30m`); `gh:run` and `gh:pr` become the same gate with `await_id` from bd's `await_id`; `human` (or no `await_type`) stays human (ADR 0020). Any other `await_type`, or whatever `gates::validate_fields` refuses — a timer with a missing, zero, negative, unparseable or fractional timeout or one that is not a whole number of seconds, a gh gate with a missing or empty `await_id` — becomes a human gate with the full condition in `reason`, counted under `gates.degraded`. `timeout` and `await_id` are written only when set, never as null. One bd gate on N issues is still N rbd gates; gate metadata is copied to each. `gates.by_await_type` counts created gates by the bd `await_type` (`none` when absent); `gates.by_rbd_type` counts them by the rbd type written (`human`, `timer`, `gh:run`, `gh:pr`); a degraded gate appears under its bd await type and under `human`. |
| Metadata | bd issue `metadata` maps to the flat string map of ADR 0016: strings kept, numbers, booleans and arrays as compact JSON text, nested objects flattened with `.` joining the keys (keys sorted at every level), `null` and an empty object producing no key, a non-object `metadata` treated as absent. Keys and values are checked by `metadata::validate_key` and `metadata::validate_value` only (128-byte keys, 1,024-byte values), and the map is capped at `metadata::MAX_KEYS` (256) in sorted key order. Every dropped entry (invalid key or value, duplicate flattened key, over the cap) is counted by key under `dropped.metadata_keys`; this is a note, not a problem. A non-empty `source_formula` sets `mol.formula`, replacing a metadata entry of that name; it is dropped and counted as `mol.formula` when the value fails validation or the map is full without it. A wisp carries no metadata, so a wisp record's keys are dropped and counted; a gate record's metadata is copied to its created gates; an orphan gate's, skipped-infra record's or preflight-problem record's metadata is dropped and counted once per record. `metadata` and `source_formula` leave the `dropped.fields` list. |
| Issue types | `mapping::map_type` reads `issues::TYPES`: `decision`, `spike` and `story` are real types and are kept; absent or empty becomes `task`; any other value (`milestone`, ...) becomes `task` plus `bd-type:<value>`. The molecule type comes from the molecule-root rule, never from `map_type`; `gate` records stay gates. |
| Prefix | Preflight accepts a dashed store prefix equal to the bd prefix and uses the shared splitter for every id check. An Issue-classified id in the store prefix's namespace that fails the shape check is no longer a `bad_id` problem — it is minted or numbered under its molecule parent; an Issue-classified id with any other prefix stays a `bad_id` problem with the `rbd init --prefix <p>` hint and nothing is minted for it. The hash floors (3 existing, 4 minted) are unchanged. `source.prefixes` is still the sorted set of prefixes seen on Issue-classified records, so a pi-rex report lists `["pi-rex", "pi-rex-mol"]`: `pi-rex-mol` is a bd molecule prefix whose ids are minted, not a fault. |
| Report | Adds `created.molecules` and `created.molecule_steps`, `minted` (`count` and `by_reason` keyed `issue`, `molecule_root`, `molecule_step`, `molecule_descendant`), `gates.by_rbd_type` and `gates.degraded`, and `dropped.metadata_keys`, in the documented order (section 8). `created.issues` counts the Issue notes created — molecule roots, steps and deeper descendants included — and never Gate notes. The text report carries the same figures on its existing lines plus a `minted:` line before `templates`. A blocked real conversion zeroes `created` (including `molecules` and `molecule_steps`), `minted`, `gates.by_await_type`, `gates.by_rbd_type`, `gates.degraded` and `templates`; `dropped` and `notes` counts stay, and a blocked `--dry-run` keeps the counts it would have made. |
| Verification | Run on a copy or a saved export of the pi-rex store only, never the real store. The figures — counts by kind, minted ids by reason, gates created, degraded and orphan, dropped metadata keys, template roots, the timeout forms seen and the open molecule roots after conversion — are recorded on the bead and reconcile with the export. |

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
| `bad_id` | An Issue-classified id with a prefix other than the store's (`<store prefix>-…`) that fails the shape check `doctor` and `sync` validation use (`label_shape_reason`, including the store prefix check and the validation hash floor of 3, section 3a): the foreign-prefix case. The report names the prefixes found among those records and the store's prefix, so the fix is visible: run the conversion into a store created with the bd prefix (`rbd init --prefix <p>`). An Issue-classified id in the store prefix's namespace that fails the shape check is not a problem: it is minted, or numbered under its mapped molecule parent (section 4, keep-or-mint). Wisp and gate bd ids never fail. Preflight and `doctor` must never disagree. Also `bad_id`: a minted Issue id or a remapped molecule child that cannot be made free within `MAX_ID_LEN` (or the padded digest width), a wisp whose minted id is taken at every hash length the id shape allows (section 7): the collision search stops at the padded digest width or the 64-character id limit instead of looping; and a memory line whose key is invalid and whose text has no word to derive a key from. |
| `duplicate_id` | The same id twice in the input. |
| `bad_priority` | Priority outside 0 to 4, on an Issue or Wisp record (a gate's priority is not written, so it is never checked). |
| `bad_timestamp` | `created_at` missing or unparsable. |
| `bad_text` | A memory over 2,048 bytes. Never truncated. |

**3a. Hash floor (ruling 2026-12-28).** bd's default ids have a 3-character hash (`bd-lci`), while rbd mints at least 4 (ADR 0005, `MIN_HASH_LEN`). The two are separated: ids rbd mints keep the floor of 4, and the shape check that validates an existing id (`label_shape_reason`, used by `validate_store` rule 6, `doctor` and this preflight) accepts a hash of 3 or more. A converted store therefore passes `doctor`. A bd Issue id with a hash under 3 is not a `bad_id` problem when it is in the store prefix's namespace: the shape check refuses it and the keep-or-mint rule (section 4) mints it, or numbers it under its mapped molecule parent. It is a `bad_id` problem only when it is outside the store prefix's namespace (section 3, the foreign-prefix case) or when the mint cannot be made free within `MAX_ID_LEN`. The change applies to Issue and Wisp validation alike and to nothing that mints ids.

Everything else (dropped dependency types, dropped fields, dropped metadata keys, skipped infra, dropped gate labels and comments and so on) is a counted note in the report, not a problem. When preflight blocks a real conversion the report's `created` counts are all zero — including `molecules` and `molecule_steps` — `minted` is zero, `gates.by_await_type` and `gates.by_rbd_type` are empty, `gates.degraded` and `templates` are zero; `dropped` and `notes` counts stay. A blocked `--dry-run` keeps the counts it would have made (section 9).

## 4. Issues

Classification, first match wins:

1. `issue_type` `gate` or `await_type` set: a **gate** (section 6).
2. `mol_type` set to anything other than empty or `work` (bd's `swarm`, `patrol`), or `issue_type` in {`message`, `agent`, `role`, `rig`, `convoy`, `event`}, or `event_kind` set: **skipped**, counted under `skipped.infra` (with the per-type counts: `molecule` for a skipped molecule, `event` for `event_kind`). These never enter rbd and edges to or from them are dropped.
3. `is_template` true and `issue_type` `molecule`: a **template molecule root** — an Issue with type `epic`, the labels `template` and `bd-type:molecule`, status `deferred` (or `closed` when bd had it closed), counted in `templates`, **not** a molecule root. Its children are ordinary template issues.
4. `ephemeral` true: a **wisp** (section 7).
5. `issue_type` `molecule` (non-template, `mol_type` empty or `work`): a **molecule root** (see "Molecules" below).
6. Otherwise: an **issue**, with `template` handling below.

Mapping:

| rbd property | From bd | Rule |
|---|---|---|
| `name` | `id` | Kept when it is a valid rbd Issue id for the store prefix; otherwise minted, or numbered under its mapped molecule parent (see "Ids: keep or mint" below). A minted note carries the label `bd-id:<old id>`. |
| `title`, body sections `description`, `design`, `acceptance` (from `acceptance_criteria`), `notes` | same | Copied unchanged. An empty `title` is `(untitled)`; counted. |
| `status` | `status` | Table below. |
| `type` | `issue_type` | `task`, `bug`, `feature`, `epic`, `chore`, `decision`, `spike` and `story` are kept (`issues::TYPES`). Empty becomes `task`. Any other value (`milestone`, ...) becomes `task` plus the label `bd-type:<value>`. The `molecule` type comes from the molecule-root rule, never from this mapping. |
| `priority` | `priority` | Same number, 0 to 4. |
| `assignee` | `assignee` | Copied. |
| `labels` | `labels` | Copied, then deduplicated and sorted (the way `create` stores them), plus the labels added by this section. A blank (empty or whitespace-only) label is dropped and counted under `dropped.labels`; every other label is kept. |
| `created_at`, `updated_at`, `closed_at`, `close_reason` | same | Preserved as in bd. A `closed` issue with no `closed_at` gets `updated_at`. `closed_at` and `close_reason` are written only when the converted status is `closed`. |
| `created_by` | `created_by` | Copied; absent stays absent. |
| `external_ref` | `external_ref` | Copied. |
| `claimed_by`, `claimed_at` | see below | Only for `in_progress`. |
| `metadata` | `metadata` | The flat string metadata map of ADR 0016, from bd's JSON object, written as `meta.<key>` properties; see "Metadata" below. |
| `mol.formula` | `source_formula` | Set only when bd carries a non-empty `source_formula`; see "Metadata" below. |

**Body-section marker lines.** relate's markdown codec stores a note's body in its four body properties (`description` bare, then `design`, `acceptance` and `notes` each under a `## <name>` heading) and refuses a value that carries a heading line for one of those names. A line is such a marker when, after `trim_end`, it starts with the exact prefix `## ` (no leading indent) and its first whitespace-separated word folds (lowercase, then NFC compose) to `description`, `design`, `acceptance` or `notes`: `## Acceptance criteria` matches `acceptance` and keeps its trailing words, `## NOTES` matches `notes`, while `### Acceptance`, `## notebook` and `##  notes` (an empty marker word) do not. The conversion uses the one shared function every write uses (`rbd_core::body::escape_body_text`, implementation-spec.md section 4, ADR 0023) for every body property it writes: an Issue's `description`, `design`, `acceptance` and `notes` (plain issues, molecule roots, steps, descendants, template molecules), a wisp's body, a comment's text and a memory's text. Each marker line gets one leading space, so the codec reads it as prose and the text is otherwise kept. All four property names are covered whether or not the record also carries the matching field. A gate's `reason` is frontmatter, not body, and is not escaped. `notes.heading_escaped` counts the bd records whose body-property text had a marker line escaped, once per record however many of its texts changed; gate records never count, and a record that writes no new text — an issue skipped as existing with no new comments, an orphan gate, a preflight-problem record — counts zero. Titles, labels, ids, metadata values and `close_reason` are not body properties and are not changed. A dry run applies the same rule, so it reports the same count as the real run; the `markers` fixture reports 4.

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

**Templates** (`is_template` true): the issue is created with status `deferred` and the label `template`, plus the mapped fields above. A template whose `issue_type` is `molecule` (a bd proto) is a template root of type `epic` with the extra label `bd-type:molecule`, counted in `templates`, and is never a molecule root; its children are ordinary template issues. `deferred` keeps it out of `ready` and `blocked`, and the `deferred_ancestor` rule keeps template children out too, so a template tree never appears as work. Closed templates stay `closed`. If rbd later gains templates, a one-off pass promotes issues labelled `template`.

**Ids: keep or mint.** One map `bd id -> converted rbd id` is built for every Issue-classified record (molecule roots and their descendants included) and every later step reads it: notes, the edges (section 5), comment `ON` targets, gate `GATES` targets and the gate ids derived from them. A record's id is decided by the rules below, first match wins:

1. **Kept.** When `ids::label_shape_reason("Issue", bd_id, store_prefix)` is `None` (the one shared splitter, ADR 0017, including the prefix check and the validation hash floor of 3), the converted id is the bd id and no `bd-id:` label is added. This is tried first for every record, a valid plain step id under a minted molecule root included.
2. **Descendant of a converted molecule root whose bd id is not kept.** The converted id is a child id of its mapped parent `P` (see "Molecules"). The usable suffix of a bd child id is the numeric dotted part after its bd parent's id (`<bd-parent>.<n>` with `n` a plain positive integer); it is kept when it is numeric and unique among the siblings being converted, giving `<P>.<n>`. Every other sibling takes `<P>.<k>`, `k` the lowest positive integer not taken by any sibling's kept or assigned number and free in the store and the plan. Siblings with no usable suffix are ordered by the topology of their `blocks` edges (a blocker before what it blocks, the lowest `(created_at, id)` ready first); a cycle left over falls back to `(created_at, id)`. Existing numbers are never renumbered to close gaps; a child that cannot be made free within `MAX_ID_LEN` is a `bad_id` problem.
3. **Minted, in the store prefix's namespace.** An Issue-classified id starting with `<store prefix>-` becomes `<prefix>-<hash>`: the last `L` base-36 characters of the SHA-256 of (`"convert-from-bd"`, bd id), the same digest suffix `wisp_id` uses with no `-w-` tag. `L` starts at `ids::hash_length` of the export's record count (`source.records`), never the store's issue count, so a re-run into a grown store mints the same ids. A candidate taken by another record (an id in the store, or another kept or planned id in this export) is lengthened by one character to the left, deterministically, up to `MAX_ID_LEN` and the padded digest width; exhausting every length is a `bad_id` problem.
4. **Foreign prefix.** An Issue-classified id that is neither kept nor a remapped molecule descendant and does not start with `<store prefix>-` is a `bad_id` preflight problem (section 3) with the `rbd init --prefix <p>` hint; nothing is minted for it.

Every id minted in this run carries the label `bd-id:<old id>` and is counted under `minted` by reason: `issue` (rule 3 on an Issue-classified record that is not a molecule root), `molecule_root` (rule 3 on a molecule root), `molecule_step` (rule 2 on a direct child of a molecule root), `molecule_descendant` (rule 2 on a deeper descendant). Wisps keep their own count under `created.wisps` and are never counted in `minted`. A re-run finds a minted record by its `bd-id:` label (the store's Issue labels are read) and skips it under `existing_skipped.issues`, so no id is minted twice; the same export converted into two fresh stores yields the same ids and the same notes.

**Molecules.** A molecule root is an Issue note with type `molecule`, the mapped status (`closed` stays `closed`), priority, timestamps, labels (including `step:` and `ws:`), bodies and metadata of the bd record. Its id follows the keep-or-mint rule above. Only the direct children of the root are its **steps** — what `mol show`, `mol current`, `ready --mol` and `--exclude-molecule-steps` read; deeper descendants are ordinary child issues of their parent. Descendants are mapped top-down, after their parent's converted id is decided, under the parent the edge rules keep (section 5, rule 3). A gate record inside a molecule (a bd gate that is a child of the root) is a gate, not a step: it becomes a Gate note on its gated issue (section 6) with a derived `gate-<8>` id by the gate rules, is never kept and never counted in `minted`, and its own labels and comments are dropped and counted. A gate that is a bd child gate with a `blocks` edge to a step becomes a Gate note on that step, so it appears in `mol show` and `mol current` and is not a step. `mol.formula` is set (as metadata key `mol.formula`) only when the bd record carries `source_formula`: nothing invents a formula name and the root title stays bd's title.

**Metadata.** bd issue `metadata` is a JSON object (or absent; a non-object value is treated as absent). It maps to the flat string map of ADR 0016:

- Walk the object in sorted key order; a nested object is flattened with `.` joining the keys, recursively, its keys sorted at every level.
- A `string` becomes its text; `true`/`false` become `"true"`/`"false"`; a number becomes its compact JSON text; an array becomes its compact JSON text, untouched; `null` and an empty object produce no key.
- Every entry is validated by `metadata::validate_key` and `metadata::validate_value` (the one grammar and limits: dotted segments of ASCII letters, digits, `_` and `-`, 128-byte key, 1,024-byte value). A refused key or value is dropped.
- A flattened key that appears twice keeps the first in sorted order and drops the rest.
- The map is capped at `metadata::MAX_KEYS` (256): the first 256 valid distinct entries in sorted order are kept.
- Every dropped entry (invalid key, invalid value, duplicate flattened key, over the cap) is counted by key name under `dropped.metadata_keys` — a note, not a problem.

The kept map is written as `meta.<key>` string properties on the Issue note. A converted Issue carrying a non-empty bd `source_formula` gets `mol.formula` set to it (validated as a metadata value); it replaces a bd metadata entry of the same name and is dropped and counted as `mol.formula` when the value fails validation or when `mol.formula` is not already present and the map already holds 256 keys. A gate record's metadata is converted under the same rules and copied to every gate it creates; a wisp carries no metadata, and a wisp's, an already-converted gate's, an orphan gate's, a skipped-infra or a preflight-problem record's metadata is never converted — its keys are counted under `dropped.metadata_keys` once per record, so nothing is lost.

Fields rbd has no property for are dropped and counted by name under `dropped.fields`: `spec_id`, `owner`, `estimated_minutes`, `due_at`, `defer_until`, `started_at` (after its use for `claimed_at`), `closed_by_session`, `sender`, `no_history`, `wisp_type`, `storage_class`, `compaction_*`, `source_system`, `source_location`, `bonded_from`, `work_type`, lease fields. `metadata` and `source_formula` are no longer in this list: they convert under "Metadata" above. The builder verifies this list against spec section 5's Issue row; a property that row has is mapped, not dropped.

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

Each created edge carries `created_at` and `created_by` from the bd dependency (the issue's `created_at` if the dependency has none). Every endpoint in the table is the mapped rbd id from the id map (section 4): a bd id that was minted, or a molecule descendant that was renumbered, appears under its converted id, and an edge to a gate attachment points at the mapped id of the gated issue. The parent that decides a molecule descendant's converted id is the one the second-parent rule below keeps.

Edge rules, applied in this order; a dropped edge is counted with its reason under `dropped.edges`:

1. **Wisp endpoint**: wisps carry no edges. Dropped.
2. **Dangling**: either endpoint is not a converted Issue (skipped infra, preflight-dropped, or a gate). Dropped. Exception: an edge whose `depends_on_id` is a bd **gate** issue is the gate attachment (section 6), not an edge.
3. **Second parent**: an issue has at most one `PARENT_OF` parent. When bd has several `parent-child` edges for one child, the kept parent follows `validate_store` rule 4 so a converted store never trips it at sync: for a dotted child id (`<parent>.<n>`) the parent named by the id wins when it is among the edges; otherwise the earliest `created_at` (ties: smaller `depends_on_id`) wins. The other edges become `RELATED` with `bd_type` `parent-child`, counted under `notes.extra_parent`.
4. **Cycle**: the `BLOCKS`/`WAITS_FOR`/`PARENT_OF` edges are added in walk order: `created_at` order, ties by edge type and then the two ids. An edge that would close a cycle in the blocking relation, or a `PARENT_OF` cycle, becomes `RELATED` with `bd_type` set and is counted under `notes.cycle_downgraded`, with the edge named in the report. An edge whose precedence pair the blocking relation already holds without closing a cycle stays as it is: no downgrade, and `notes.cycle_downgraded` stays empty for it. The blocking relation was supposed to be acyclic in bd; this keeps a damaged store from importing a deadlock.
5. **Self edge**: dropped.
6. **Duplicate**: two bd edges that map to the same rbd edge collapse to one.

## 6. Gates

A bd gate is an issue (`issue_type` gate or `await_type` set) that other issues depend on. The gated issues are those with a `blocks` or `waits-for` dependency whose `depends_on_id` is the gate. For each pair (gate G, gated issue X) with X converted as an Issue (not a wisp, not skipped) an rbd `Gate` is created, with a `GATES` edge from the gate to the mapped rbd id of X. The gate's fields are built as `gates::GateFields` and checked by `gates::validate_fields`, sharing the property rules of `gate add`.

| rbd Gate property | Value |
|---|---|
| `name` | `gate-` plus 8 lowercase base-36 characters: the last 8 of the SHA-256 digest of (`"convert-from-bd"`, G id, X's mapped rbd id). Deterministic, so a re-run finds the same id and skips (section 9). A collision with a different existing gate retries with an attempt counter, as for `gate add`. |
| `type` | From the bd gate's `await_type`: `timer` becomes `timer`; `gh:run` and `gh:pr` become the same type; `human` or an absent `await_type` stays `human` (ADR 0020). Any other `await_type` degrades to `human` (below). |
| `timeout` | `timer` gates only: converted from bd's `timeout` (below). Written only when set. |
| `await_id` | `gh:run` and `gh:pr` gates only: from bd's `await_id`. Written only when set. |
| `metadata` | The gate record's metadata, converted under the section 4 rules, copied to every gate the record creates (written as `meta.<key>` properties). |
| `state` | `passed` when G's status is `closed` (then `checked_at` = G's `closed_at`, else G's `updated_at`, which is `created_at` when bd has none); otherwise `pending` with no `checked_at`. |
| `reason` | Built text, below. |
| `created_at`, `updated_at`, `created_by` | From G (`updated_at` from G). |

`reason` text (so nothing is lost): the gate's title, a blank line, the gate's description when present, then a final line `bd gate <G id>: await_type=<t> await_id=<id> timeout=<duration> waiters=<a,b>` with the string-valued condition fields that are set. An integer-nanosecond `timeout` is a number, not a string, so it is converted to the gate's `timeout` property but not echoed in the reason. Example: `bd gate bd-x1f3: await_type=gh:pr await_id=42 timeout=24h0m0s`.

**Timeout conversion.** bd's `timeout` arrives in either of the two shapes an export carries: an integer number of nanoseconds (Go's `time.Duration` with no custom marshaller) or a Go duration string (`"1h"`, `"24h0m0s"`, `"90m"`). It is converted to a whole number of seconds and written in rbd's canonical form: units `d`, `h`, `m` and `s`, largest first, zero parts omitted (`24h` and `24h0m0s` → `1d`; `90m` → `1h30m`; `1800000000000` → `30m`; `0s` degrades). This canonical form is a property of the conversion only: `gates::validate_fields` accepts any string its duration grammar allows, unchanged.

**Degrade.** A timer or gh gate that cannot be typed becomes a `human` gate with the full condition in `reason` and is counted under `gates.degraded`: bd `timeout` missing, zero, negative, unparseable, or not a whole number of seconds; bd `await_id` missing or empty; or any `gates::validate_fields` refusal (a timer without `timeout`, a gh gate without `await_id`, an `await_id` over 256 bytes or with control characters, and so on). `gates.degraded` counts **created** gates whose type degraded: a gate that is an orphan creates nothing and is counted only under `skipped.orphan_gates`, and a gate an earlier run converted is `existing_skipped.gates` now. `timeout` and `await_id` are never written as null.

`gates.by_await_type` keeps counting created gates by the bd `await_type` (`none` when absent); `gates.by_rbd_type` counts created gates by the rbd type written on the Gate note (`human`, `timer`, `gh:run`, `gh:pr`). A degraded gate appears under its bd await type and under `human`. A converted gate of any type holds its issue until a person resolves it with `rbd gate resolve`: nothing evaluates a gate (no `gate check`, no `gh` call, no clock read), and readiness, the close guard and `export` are unchanged.

A gate with no converted gated issue is an **orphan**: not converted, counted under `skipped.orphan_gates` with its id. A gate on an issue that is itself `closed` converts as is (a pending gate on a closed issue is ignored by readiness, `remaining-commands.md` section 3). A gate's own `labels` and `comments` are dropped and counted; its `metadata` is converted under the section 4 metadata rules, its dropped keys counted once per record considered whether or not a Gate note is created, and its kept map copied to every gate the record creates.

## 7. Wisps

An `ephemeral` bd issue becomes an rbd Wisp (local only, never committed). Properties as for issues (status table, type, priority, labels, timestamps); the dropped-fields rule applies. A wisp carries no metadata in rbd, so a wisp record's bd `metadata` is dropped and its keys counted under `dropped.metadata_keys`. A wisp carries no edges, comments or gates, so those are counted as dropped.

Wisp ids are **minted**, not kept: bd wisp ids (`bd-wisp-...`) do not have the rbd Wisp shape `<prefix>-w-<hash>`, and nothing references a wisp. The id is `<prefix>-w-<hash>` with the hash cut from the SHA-256 of (`"convert-from-bd"`, bd id), at the length `create` would use for a new wisp (never under `MIN_HASH_LEN`), so a re-run finds the same wisp. The bd id is kept as the label `bd-id:<id>` so it can be traced. A wisp whose minted id is taken at every hash length the Wisp shape allows is a `bad_id` problem (section 3).

## 8. Comments, memories, report

**Comments.** Each bd comment on a converted Issue becomes an rbd `Comment`: `name` `cmt-<8>` cut from the SHA-256 of (`"convert-from-bd"`, issue id, bd comment id), `author` and `created_at` from bd, the text as the body, an `ON` edge to the issue. Comments on wisps, skipped issues and gates are dropped and counted. An empty text is dropped and counted. A bd comment with no id of its own is hashed with a positional discriminator instead, `#idx-<index>` (its 0-based index on the issue), which keeps two id-less comments on one issue apart but is stable only while the comment list is unchanged.

**Memories.** For each memory line: the key is kept when it matches `^[a-z0-9]+(-[a-z0-9]+)*$` and is at most 60 characters. Otherwise the key is derived as `remember` derives one (lowercase, runs of other characters to one dash, truncated at 58 characters, collision suffix `-2` to `-9`), counted under `notes.memory_key_changed` with old and new keys in the report. A memory is written through the same writer `remember` uses, with no `updated_at` (bd memory lines carry no timestamp and no "now" is invented). An existing memory with that key is never changed: same text is a no-op (counted as skipped-existing), different text is a skip and is listed under `conflicts`. Over 2,048 bytes is a preflight problem (`bad_text`). The limit applies to the text as stored, after body marker lines are escaped (section 4): a memory that reaches 2,049 bytes once a marker line gains its leading space is a problem.

**Report** (`--json` `data`, also the text counts):

```json
{
  "mode": "convert" | "dry_run",
  "source": {"kind": "bd_export" | "file", "records": 0, "prefixes": ["bd"]},
  "created": {"issues": 0, "wisps": 0, "gates": 0, "comments": 0, "memories": 0, "molecules": 0, "molecule_steps": 0, "edges": {"BLOCKS": 0, "WAITS_FOR": 0, "PARENT_OF": 0, "RELATED": 0, "DISCOVERED_FROM": 0}},
  "existing_skipped": {"issues": 0, "wisps": 0, "gates": 0, "comments": 0, "memories": 0, "edges": 0},
  "skipped": {"infra": {"total": 0, "by_type": {}}, "orphan_gates": [], "unknown_type": 0},
  "gates": {"by_await_type": {}, "by_rbd_type": {}, "degraded": 0},
  "dropped": {"edges": {"dangling": 0, "wisp": 0, "identity": 0, "self": 0, "duplicate": 0}, "fields": {}, "labels": 0, "comments": 0, "metadata_keys": {}},
  "notes": {"blocked_to_open": 0, "in_progress_unclaimed": 0, "extra_parent": 0, "cycle_downgraded": [], "unknown_status": {}, "unknown_dep_type": {}, "memory_key_changed": [], "empty_title": 0, "heading_escaped": 0},
  "minted": {"count": 0, "by_reason": {}},
  "templates": 0,
  "problems": [{"code": "bad_id", "id": "...", "detail": "..."}],
  "conflicts": [{"key": "...", "detail": "..."}]
}
```

Maps are keyed by the observed value and sorted. Arrays are sorted: `problems` by code then id, `orphan_gates` by id, `cycle_downgraded` by edge text, `memory_key_changed` by old then new key, `conflicts` by key. A `conflicts` entry is `{"key": "<memory key>", "detail": "..."}` (an existing memory has different text); a `cycle_downgraded` entry is an edge-text string like `"BLOCKS bd-a -> bd-b"`. `source.prefixes` is the sorted set of prefixes seen on Issue-classified records (never wisps or gates); a pi-rex report lists `["pi-rex", "pi-rex-mol"]` and that is not a fault. `dropped.metadata_keys` is keyed by metadata key name, sorted; `minted.by_reason` is keyed by the four mint reasons, sorted. The report is deterministic for one input and one store state.

- `created.issues` counts the Issue notes created — molecule roots, steps and deeper descendants included — and never Gate notes (`created.gates` counts those). `created.molecules` and `created.molecule_steps` are its breakdown, where `molecule_steps` counts only the direct children of molecule roots (deeper descendants count in `created.issues` alone). `minted.count` is the sum of `minted.by_reason`.
- `notes.heading_escaped` counts the records whose body-property text had body-section marker lines escaped (section 4), once per bd record, never a gate record; the `notes:` text line carries it after `empty_title=<n>`.
- The text report prints the same figures on the existing lines: `created: issues=<n> wisps=<n> gates=<n> comments=<n> memories=<n> molecules=<n> molecule_steps=<n> edges=BLOCKS=<n> WAITS_FOR=<n> PARENT_OF=<n> RELATED=<n> DISCOVERED_FROM=<n>`, `gates: await_type=<pairs or none> rbd_type=<pairs or none> degraded=<n>`, `dropped: edges=dangling=<n> wisp=<n> identity=<n> self=<n> duplicate=<n> fields=<pairs or none> labels=<n> comments=<n> metadata_keys=<pairs or none>`, and a `minted: count=<n> by_reason=<pairs or none>` line immediately before `templates: <n>`. Maps print as sorted `k=v` pairs joined by `,`, or `none` when empty. The last line is unchanged (section 9).

## 9. Writing, idempotence, atomicity

- One write transaction under the exclusive lock (`busy` is exit 5, retryable). Validation runs before the explicit checkpoint, as for `sync` (ADR 0011), through `validate_store` with one addition: relate writes note files only at checkpoint, so rule 1 (delete every node with no note file) would delete everything this transaction just created. `validate_store` gains a parameter, the set of `(label, name)` nodes created in this transaction, which rule 1 treats as present; `sync` and `doctor` pass an empty set, and no rule is copied into a second function. In a conversion every other rule must find nothing to fix (the plan already guarantees it); any `ConflictRecord` it returns is a bug, not a repair: the transaction rolls back and the command exits 1 (`unexpected`) with the records in `error.details`. Any failure rolls the whole conversion back: either every record is created or none is. The new parameter is covered by a test that a `sync`/`doctor` call with an empty set behaves as before.
- **Existing ids are skipped, never modified**: an Issue or Wisp whose id already exists, a Gate or Comment whose derived id already exists, an edge already present, a memory key already present. A record an earlier run minted is found by its `bd-id:` label (the store's Issue labels are read into the plan), so it is skipped under `existing_skipped.issues` and is never re-minted or duplicated, even into a store that has grown past the length the mint would choose now. A re-run after more bd work adds only what is new. This is deliberately not a merge: an issue edited in bd after the first conversion is not updated in rbd. Re-converting after rbd-side changes is safe; re-converting to pick up bd-side edits is not supported (convert into a fresh store instead).
- An edge whose endpoint exists only in the store from an earlier run is valid (the target is looked up in the store as well as the plan).
- Creation order inside the transaction: issues and wisps, then gates and comments, then edges, then memories. Molecule roots and their steps are written in the existing issues pass (both are Issue notes, with no new label). `write_note` writes the metadata map as `meta.<key>` properties; `write_gate` writes `type` from the planned gate, `timeout` and `await_id` only when set, and the gate's metadata. `updated_at` and all timestamps are the bd values, never "now": a converted issue sorts and merges exactly as the bd data says. No converted note gets a "now" timestamp.
- Determinism and a blocked run: a re-run leaves the store byte-identical, and a second conversion of the same export into a fresh store produces the same ids and the same notes (the mint length comes from the export's record count, never the store's). When preflight blocks a real conversion, `zero_blocked_counts` zeroes `created` (including `molecules` and `molecule_steps`), `minted` (count and `by_reason`), `gates.by_await_type`, `gates.by_rbd_type`, `gates.degraded` and `templates`; `dropped` and `notes` counts stay, and a blocked `--dry-run` keeps the counts it would have made.
- The command never writes outside the store, never runs `rbd sync`, and never touches git or jj. The report says the next step in its last text line: `converted; run rbd sync to publish`, or `converted (<N> records dropped); run rbd sync to publish` when `--skip-invalid` dropped N records. No version-control step is prescribed in this document or in the command's output beyond that line.
- Windows: `bd` is run by name (`bd`, `bd.exe`), paths use the platform separator, and the export is read as UTF-8 with a leading BOM tolerated.

## 10. Spec and doc changes

- ADR 0014 (new). ADR 0013's `import` bullet is amended to point at it.
- `implementation-spec.md` section 5: a `convert-from-bd` row pointing here.
- `remaining-commands.md` section 0 table: the `import` row says "Not built for general input; `convert-from-bd` is the bd-only path (ADR 0014)". Section 8's "one-way exit" sentence keeps `export` as one-way and says the bd path is `convert-from-bd`.
- PRD non-goals bullet and README "no import" bullet: reworded to say there is no general `import`, and that `rbd convert-from-bd` converts a bd store.
- CHANGELOG: an `Unreleased` entry.

## 11. Implementation beads

One bead, rbd-gg9k (this design is its contract); the completeness amendment (section 0a) was tracked under rbd-7w8v. Suggested split inside it, in order: reader and classifier (sections 2 to 4) with the preflight; dependency and gate mapping (sections 5 and 6); the transaction, idempotence and report (sections 8 and 9); the bd subprocess and CLI surface (section 1). Pure functions first (`bd line -> plan`), so the mapping is unit tested without a store.

## 12. Test plan

- **Fixture**: a checked-in `bd-export.jsonl` (hand-written, about 40 lines) covering every row of sections 4 to 8: each status, each mapped and unmapped issue type, pinned, template (with a child), ephemeral, infra (message, molecule, agent), a closed issue without `closed_at`, a gate of each `await_type` with one and two gated issues, an orphan gate, a closed gate, every dependency type including `conditional-blocks`, a second parent, a blocking cycle, a dangling edge, a dotted child id, comments, labels (one invalid), memories (valid key, long key, over 2,048 bytes in a separate negative fixture), an unknown `_type`, and a different prefix in a second negative fixture. A second fixture is the same data captured from a real `bd export --all --include-memories` of a scratch bd store (generated locally with the installed bd, checked in, never from the owner's real stores). Five hand-written fixtures in the same directory cover the amendment (section 0a): `molecules.jsonl` (an open molecule root with a gated step, a suffix-less step, a step keeping a valid plain Issue id, deeper descendants, a closed root, a template molecule root with a template child, a `mol_type: swarm` molecule, a `source_formula` record and `ws:` labels), `typed-gates.jsonl` (each gate type, integer-nanosecond and Go-duration timeouts, the degrade cases, a gate on two issues, a closed gate and gate metadata), `metadata.jsonl` (nested flattening, numbers, booleans, arrays, `null`, an empty object, an invalid key, an over-long value, a duplicate flattened key, 260 keys, `source_formula` overriding `mol.formula`, metadata on a wisp and on a gate), `types.jsonl` (`decision`, `spike` and `story` kept; `milestone` and an unknown type as `task` plus `bd-type:<value>`) and `dashed-prefix.jsonl` (a `pi-rex` store: `pi-rex-8qpl` and `pi-rex-8qpl.1` kept, `pi-rex-mol-<hash>` and `pi-rex-proto-<hash>` minted with `bd-id:` labels).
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
