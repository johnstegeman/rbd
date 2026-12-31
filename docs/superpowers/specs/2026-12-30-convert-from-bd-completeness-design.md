# convert-from-bd completeness: molecules, typed gates, metadata, types, minted ids

Bead `rbd-7w8v`, epic `rbd-3df0` (pi-rex adoption, gap R10). The decisions are the owner's:
`docs/ADRs/0021-convert-from-bd-update.md` (already accepted), section 0a of
`docs/design/convert-from-bd.md`, the DESIGN RULINGS comment (2026-12-29) and the RULINGS
ADDENDUM comment (2026-12-30) on the bead, and the owner's corrections and additions to the
playback (2026-12-30). The addendum overrides the rulings where they differ. Where this document
adds a detail nobody ruled on it is marked **(builder call)** so it can be checked and overridden.

Recon was run on a COPY of the pi-rex bd store (`bd export --all --include-memories` from a copy,
the real store never written to and never pointed at by `rbd`). Its figures are in "Verification on
the pi-rex export" below.

## Intent and why

`convert-from-bd` (ADR 0014, 0.2.0) skips molecules and infra beads, flattens every bd gate to a
`human` gate, drops issue `metadata`, maps `decision`, `spike` and `story` to `task` plus a
`bd-type:` label, and refuses a store whose prefix differs from the bd ids'. Four sibling beads have
since landed (rbd-h5g0 molecules, rbd-rx1a gate types, rbd-wcly types and metadata, rbd-c396 dashed
prefixes), and the pi-rex store (prefix `pi-rex`) must convert faithfully: 14 superpowers-workflow
molecule trees, 52 gates, 45 records carrying metadata, and `pi-rex-mol-<hash>` ids that do not fit
an rbd Issue id under a dashed prefix.

## Goals

1. Molecules convert: a non-template bd `molecule` issue whose `mol_type` is empty or `work` becomes
   an rbd molecule root (ADR 0018) with its parent-child descendants, keeping labels (including
   `step:` and `ws:`), statuses and closed state; closed molecules convert. A converted molecule
   works end to end: `mol show <root>`, `mol current <root>` and `ready --mol <root>` answer
   correctly, gates on steps appear, and `doctor` and `validate` are clean.
2. Ids that cannot be kept are minted deterministically (the same export into two fresh stores
   yields the same ids; a re-run finds its own nodes), with the `bd-id:<old id>` label, and every
   edge, parent link, comment and gate attachment is remapped through the one id map.
3. Gates map to the typed gate schema: `timer` with `timeout`, `gh:run`/`gh:pr` with `await_id`,
   `human` as human; an unmappable or invalid gate degrades to a human gate with the condition in
   `reason` and is counted under `gates.degraded`.
4. bd issue `metadata` becomes the flat string metadata map of ADR 0016 through the shared
   `metadata::validate_key` / `validate_value` grammar and limits; overflow and invalid entries are
   dropped and counted by key under `dropped.metadata_keys`.
5. `decision`, `spike` and `story` convert to their real rbd types; `bd-type:<value>` is written
   only for bd types rbd still lacks (such as `milestone`).
6. A dashed store prefix equal to the bd prefix works, with a fixture to prove it.
7. The report gains `minted`, `gates.degraded`, `gates.by_rbd_type`, `dropped.metadata_keys` and the
   molecule and step counts under `created`; the text report carries the same lines.
8. The verification run on the saved pi-rex export reconciles count for count with that export and
   its figures are recorded on the bead.
9. Docs updated (`docs/design/convert-from-bd.md`, README, CHANGELOG; ADR 0014 status pointer;
   two sentences in ADR 0021); `mise run ci` passes.

## Non-goals

- `--refresh` or a re-run that updates a converted record: ruled out (one-shot cutover, bd frozen
  before the real run). Existing ids are still skipped and never modified.
- Inventing `mol.formula` from a title: set only from bd's `source_formula`.
- `mol_type` `swarm` or `patrol`, and the infra types (`message`, `agent`, `role`, `rig`, `convoy`,
  `event`), and `event_kind` records: still skipped and counted under `skipped.infra`.
- Converting bd templates into templates: they keep the `deferred` + `template` treatment.
- Evaluating gates (no `gate check`, no `gh` call, no clock read).
- Changing rbd's id shapes, prefix grammar, splitter, `validate_store`, `doctor`, `mol`, `ready
  --mol`, the merge rules or the MCP surface.
- Any bd command other than `export`, or writing outside the store.

## Anti-goals

- A second id splitter or shape check: preflight calls `ids::label_shape_reason`, and the keep rule
  is that same call.
- A second metadata grammar or limit: `metadata::validate_key` and `metadata::validate_value` are
  the one place; no copy of the key regex or the 256/128/1024 limits.
- A second gate validator or property writer: conversion builds `gates::GateFields`, calls
  `gates::validate_fields`, and shares the `timeout`/`await_id` property rules with
  `gates::add_gate_fields`.
- A second copy of the status, type, label, timestamp or priority tables: the existing mapping
  functions gain the new inputs, no table is duplicated.
- Ids derived from the live store's issue count: minting length comes from the plan's record count,
  so a re-run into a grown store never changes an id.
- Renumbering molecule steps to close gaps: numbers are kept; only a child with no usable suffix
  takes the next free number.
- Null properties on a note: `timeout`, `await_id`, `closed_at` and metadata entries are written
  only when set.
- Losing data silently: every dropped field, key or gate is counted in the report.

## Constraints

- Rust workspace, edition 2021; all logic in `rbd-core`, argument parsing and text output in
  `rbd-cli`. No MCP change (the command is CLI-only).
- Exit codes unchanged: 6 for any preflight problem (`bad_id`, `duplicate_id`, `bad_priority`,
  `bad_timestamp`, `bad_text`), 0 for a conversion with counted notes, 2/3/5/1 as today.
- The whole conversion is one transaction under the exclusive lock, validated by `validate_store`
  with the created set before the explicit checkpoint (as today). A validation record still rolls
  everything back and exits 1.
- Downloads and external resources: none. bd is only read (`bd export`), and verification runs on
  a copy or a saved export, never the real store.
- The pi-rex export is not checked in: fixtures are hand-written in the style of
  `tests/fixtures/convert-from-bd/bd-export.jsonl`.
- `mise run ci` (fmt, clippy, nextest) passes.

## Decided

### Readers: the fields the new rules need

`BdIssue` gains typed accessors, no new parsing: `metadata` as the raw JSON `Value` of the
`metadata` field (`None` when absent or null), `source_formula` (non-empty string), `timeout` as the
raw `Value` (string or integer), `await_id` (non-empty string). A `metadata` value that is not a
JSON object is treated as absent **(builder call)**.

### The id map and the keep-or-mint rule

One map `bd id -> converted rbd id` is built while planning, in dependency order (a parent before
its children), and every later step reads it: notes, `PARENT_OF` and other edges, comment `ON`
targets, gate `GATES` targets and the ids derived from them (a comment's `comment_id` and a gate's
`gate_id` both hash the mapped issue id — identical to today for a kept id). A record's converted
id is decided by the rules below, first match wins:

1. **Kept.** When `ids::label_shape_reason("Issue", bd_id, store_prefix)` is `None` (the one shared
   splitter, including the prefix check and the validation hash floor of 3), the converted id is
   the bd id. No label is added. This is tried first for every Issue-classified record — molecule
   roots and their descendants included.
2. **Descendant of a converted molecule root whose bd id is not kept.** The converted id is a child
   id of its mapped parent `P` (see that section below). It always differs from the bd id (a
   descendant of a minted parent shares the parent's unusable prefix), so it is a minted id and
   gets the label `bd-id:<old id>`. This applies to any non-kept descendant, whatever its bd prefix.
3. **Minted, in the store prefix's namespace.** Minting applies only to a bd id that starts with
   `<store prefix>-` (in pi-rex: `pi-rex-mol-…`, `pi-rex-proto-…`). The converted id is
   `<prefix>-<hash>`: the last `L` characters of the base-36 SHA-256 digest of (`"convert-from-bd"`,
   the bd id) — the same `domain_digest_suffix` call `wisp_id` uses, with no `-w-` tag. `L` starts
   at `ids::hash_length(record_count)` where `record_count` is `source.records` (the export's
   record count), **not** the store's issue count. A candidate already taken by a different record
   (an id in `state.issue_ids`, another planned or kept id in this export) is lengthened by one
   character to the left, deterministically, up to `max_hash_len(prefix, "")` (`MAX_ID_LEN` minus
   `prefix-`; the padded digest's width, as for wisps). Exhausting every length is a `bad_id`
   preflight problem (builder call: same wording shape as the wisp one). The note gets the label
   `bd-id:<old id>`.
4. **Foreign prefix.** An Issue-classified id that is neither kept nor a remapped descendant and
   does not start with `<store prefix>-` is a `bad_id` preflight problem, as today, with the
   `rbd init --prefix <p>` hint naming the prefixes found: converting into a store with the wrong
   prefix still fails clearly. Nothing is minted for it.

A re-run finds a minted record by its `bd-id:` label: `read_state` also reads every `Issue` note's
labels into `StoreState::issue_bd_ids` (`label -> name`, as `wisp_bd_ids` does for wisps), and a
record whose `bd-id:` label is already in the store or the plan is skipped
(`existing_skipped.issues`), never re-minted. A kept id already in `state.issue_ids` is skipped as
today. Labels are deduplicated and sorted as `normalise_labels` already does.

`minted` counts the ids minted in this run under rule 2 and rule 3 (never wisps, which keep
their own count under `created.wisps`; a minted record an earlier run already made is an
`existing_skipped.issues` and mints nothing) with `by_reason`:

| reason | when |
|---|---|
| `issue` | rule 3 on an Issue-classified record that is not a molecule root |
| `molecule_root` | rule 3 on a molecule root |
| `molecule_step` | rule 2 on a direct child of a molecule root |
| `molecule_descendant` | rule 2 on a deeper descendant of a molecule root |

The candidate set for collisions includes ids kept in this export, so a minted id can never collide
with a converted record. **(builder call)** a record whose bd id was skipped as invalid in an
earlier run still counts in `source.records` for `L`; only the record count sets `L`.

### Molecules and steps

`mapping::classify` changes: an `issue_type` of `molecule` is no longer always infra. The order
becomes:

1. `issue_type` `gate` or `await_type` set: **gate** (section on gates).
2. `mol_type` set to anything other than empty or `work` (bd's `swarm`, `patrol`), or `issue_type`
   in {`message`, `agent`, `role`, `rig`, `convoy`, `event`}, or `event_kind` set: **skipped**,
   counted under `skipped.infra` with the per-type counts as today (`molecule` for a skipped
   molecule, `event` for `event_kind`).
3. `is_template` true and `issue_type` `molecule`: a **template molecule root** — an Issue with
   type `epic`, the labels `template` and `bd-type:molecule`, status `deferred` (or `closed` when bd
   had it closed), counted in `templates`, **not** a molecule root. Its children are ordinary
   template issues (`deferred` + `template`). (Addendum B; ADR 0018 is unchanged.)
4. `ephemeral` true: a **wisp**.
5. `issue_type` `molecule` (non-template, `mol_type` empty or `work`): a **molecule root**.
6. Otherwise: an **issue** (with the template treatment as today).

A molecule root is an Issue note with `type` `molecule`, the mapped status (`closed` stays closed),
priority, timestamps, labels, bodies and metadata of the bd record. Its id follows the keep-or-mint
rule (in pi-rex: minted, `molecule_root`).

**Descendants.** A converted Issue whose `PARENT_OF` ancestry reaches a converted molecule root is
in that molecule's tree. Only the direct children of the root are its **steps** (what `mol show`,
`mol current` and `--exclude-molecule-steps` read); deeper descendants are ordinary child issues of
their parent. Descendants are mapped top-down, after their parent's converted id is decided. A
descendant whose bd id is kept by rule 1 keeps it (a kept root with kept dotted children, and a
valid plain child id, stay as bd wrote them); otherwise rule 2 applies:

- The usable suffix of a bd child id is the numeric dotted part after its bd parent's id
  (`<bd-parent>.<n>` with `n` a plain positive integer). It is kept when it is numeric and unique
  among the children of that parent being converted (siblings in the export), and the new id is
  `<P>.<n>`.
- A child with no usable suffix (a plain id, a non-numeric suffix, a repeated suffix) takes
  `<P>.<k>`. Siblings with no usable suffix are ordered by the topological order of the `blocks`
  edges between them (a blocker before what it blocks), taking the lowest `(created_at, id)` among
  the ready siblings at each step; a cycle left over falls back to `(created_at, id)`. `k` starts
  at the lowest positive integer not taken by any sibling's kept or assigned number and increments
  deterministically while the candidate is taken in `state.issue_ids` or by another planned id
  (exhausting `MAX_ID_LEN` is a `bad_id` problem). Existing numbers are never renumbered to close
  gaps. The order matters: on the frozen pi-rex export every molecule's steps tie on `created_at`
  and their `created_at` order differs from the `blocks` order, so the topological order numbers
  them.
- A remapped descendant is minted (`molecule_step` for a direct child, `molecule_descendant`
  deeper) and carries `bd-id:<old id>`.
- The parent that decides `P` is the one the edge rules keep when bd has several `parent-child`
  edges (the dotted id prefix when it names one of the edges, otherwise the earliest `created_at`,
  ties smaller `depends_on_id`).
- A descendant whose ancestry reaches no converted molecule root is an ordinary issue and follows
  rule 1/rule 3.

A gate inside a molecule (a bd gate record that is a child of the root) is a gate, not a step: it
becomes a Gate note on its gated issue per the gates section, with a derived `gate-<8>` id — never
kept and never counted in `minted` — and it is not one of the molecule's steps. Its own labels and
comments are dropped and counted as section 6 of the conversion doc already says.

**`mol.formula`** is set (as metadata key `mol.formula`) only when the bd record carries
`source_formula` (see Metadata). Nothing invents a formula name; the root title stays bd's title.

### Gates

The gate id, the derived `gate_id(bd gate id, converted gated issue id, attempt)`, the `GATES`
edge, the reason text, the state rule (`passed` when the bd gate's status is `closed`) and the
orphan rule are unchanged; the gated issue id is the mapped rbd id from the id map. One bd gate on
N issues is still N rbd gates. The gate's bd `metadata` object is converted by the metadata rules
and copied to every created gate.

`type` and its fields come from the bd gate's `await_type`:

| bd `await_type` | rbd gate | fields |
|---|---|---|
| `timer` | `timer` | `timeout` from bd's `timeout`, converted (below) |
| `gh:run`, `gh:pr` | the same | `await_id` from bd's `await_id` |
| `human` | `human` | none |
| anything else, or absent | `human` | none; the condition stays in `reason` |

Write the fields through `gates::GateFields`, run `gates::validate_fields`, and write `timeout`
and `await_id` only when set, never as null, sharing `add_gate_fields`'s property rules (extract the
property assembly in `gates.rs` into one helper both paths call, rather than copying it).

**Degrade.** A timer or gh gate that cannot be typed becomes a `human` gate with the full condition
in `reason` and is counted under `gates.degraded`:

- bd `timeout` missing, zero, negative, unparseable, or not a whole number of seconds;
- bd `await_id` missing or empty;
- any `gates::validate_fields` refusal (timer without timeout, gh: without await_id, await_id over
  256 bytes or with control characters, and so on).

`gates.degraded` counts **created** gates whose type degraded: a gate that is an orphan creates
nothing and is counted only under `skipped.orphan_gates`, and a gate an earlier run converted was
counted then and is `existing_skipped.gates` now. A gate record's dropped metadata keys are counted
once per gate record considered, whether or not a Gate note is created, as its labels and comments
are today.

**Timeout conversion** (addendum C). Accept both forms, because a real bd export may carry either:
an integer number of nanoseconds (Go's `time.Duration` with no custom marshaller) or a Go duration
string (`"1h"`, `"24h0m0s"`, `"90m"`). Convert to a whole number of seconds (a value that is not a
whole number of seconds degrades) and write rbd's canonical form: units `d`, `h`, `m`, `s`,
largest first, zero parts omitted (`24h` and `24h0m0s` → `1d`; `90m` → `1h30m`;
`1800000000000` → `30m`; `0s` degrades). This canonical form is a property of the conversion only:
`gates::validate_fields` accepts any string its duration grammar allows, unchanged. The sentence
naming this rule goes into ADR 0021 under Gates.

`gates.by_await_type` keeps counting created gates by the bd `await_type` (`none` when absent);
`gates.by_rbd_type` counts created gates by the rbd type written on the Gate note (`human`,
`timer`, `gh:run`, `gh:pr`); a degraded gate appears under its bd await_type and under `human`.

### Metadata

bd issue `metadata` is a JSON object (or absent). It maps to the flat string map of ADR 0016:

- Walk the object in sorted key order; a nested object is flattened with `.` joining the keys,
  recursively, its keys sorted at every level.
- `string` → its text; `true`/`false` → `"true"`/`"false"`; a number → its compact JSON text; an
  array → its compact JSON text (one value, untouched); `null` and an empty object produce no key.
- Validate every entry with `metadata::validate_key` and `metadata::validate_value` (the one
  grammar and limits: dotted segments of ASCII letters, digits, `_` and `-`, 128-byte key,
  1,024-byte value). A refused key or value is dropped.
- A flattened key that appears twice keeps the first in sorted order and drops the rest.
- The map is capped at `MAX_KEYS` (256): the first 256 valid distinct entries in sorted order are
  kept.
- Every dropped entry (invalid key, invalid value, duplicate flattened key, over the cap) is counted
  by key name under `dropped.metadata_keys` — a note, not a problem.

The kept map is written as `meta.<key>` string properties on the Issue note, through the same
property naming `metadata::from_properties` reads.

**`source_formula`**: a converted Issue carrying a non-empty bd `source_formula` gets
`mol.formula` set to it (validated as a metadata value). It wins over a bd metadata key of the same
name: it replaces that value. It is dropped and counted under `dropped.metadata_keys` as
`mol.formula` when the value fails validation (a metadata entry it would have replaced stays), or
when `mol.formula` is not already a key and the map already holds 256 keys **(builder call)**.

`metadata` and `source_formula` leave `DROPPED_FIELDS`. A **wisp** carries no metadata in rbd
(`wisps have no metadata`), so a wisp record's metadata is dropped and its keys counted under
`dropped.metadata_keys` **(builder call)**. A gate record's metadata goes to its created gates
(above), counted once per gate record when keys are dropped. A wisp's, an orphan gate's and a
skipped-infra or preflight-problem record's metadata is never converted; its keys are counted
under `dropped.metadata_keys` once per record, so nothing is lost **(builder call)**.

### Body-section marker lines

relate's markdown codec stores a note's body in its four body properties (`store::BODY_PROPERTIES` =
`description,design,acceptance,notes`): the first renders bare and each later one under a
`## <name>` section heading, and the codec refuses any value that contains a marker heading for one
of those properties (another property's section would silently absorb the text; a duplicate section
fails the open). A bd body text containing such a line therefore cannot be written as it stands —
the pi-rex export has two such records: `pi-rex-b9y` (description has `## Acceptance criteria`) and
`pi-rex-ve8` (`## Acceptance`), both with `acceptance_criteria` set (owner ruling, 2026-12-30).

- **Predicate**: the codec's own recognition (`relate-markdown` `marker_heading`), not a separate
  heading regex: a line that, after `trim_end`, starts with the exact ATX prefix `## ` (no
  leading indent), whose first whitespace-separated word case-folds to one of the four body
  property names. `## Acceptance criteria` matches `acceptance` (the first word is the marker and
  the trailing words stay); `## NOTES` matches `notes` (the fold is case-insensitive);
  `### Acceptance` does not (the prefix is `## ` exactly, so a heading level of three or more is
  prose); `## notebook` does not (the word is a boundary). The vault's fold is
  `compose(to_lowercase)`; for these four ASCII property names equality after NFC composition is
  equality of `str::to_lowercase` (composition cannot turn a non-ASCII sequence into these ASCII
  names), so rbd mirrors the predicate without a new dependency.
- **Neutralisation**: every line of a body-carrying text that matches the predicate gets one leading
  space; the codec then reads it as prose and the text is otherwise kept. Applied to every
  body-carrying text the conversion writes: an Issue's `description`, `design`, `acceptance` and
  `notes` (plain issues, molecule roots, steps, descendants, template molecules), a wisp's body, a
  comment's text (stored in its `description`), a memory's text (its `description`), and a gate's
  `reason`. All four property names are covered whether or not the record also carries the matching
  field (an unmatched marker moves text into another section silently).
- **Report**: `notes.heading_escaped` counts the affected records — one bd issue line, gate record or
  memory line from which at least one marker line was neutralised (pi-rex: 2). The dry run applies
  the same rule, so it reports the same outcome as the real run for such records.
- **Scope**: conversion only and interim; the general write-path fix is bead `rbd-d3xq`. The rule
  is documented in `docs/design/convert-from-bd.md` section 4. No ADR text changes.

### Issue types

`mapping::map_type` reads `issues::TYPES` instead of the frozen `BD_KEPT_TYPES`: a bd `issue_type`
in `TYPES` is kept (`decision`, `spike`, `story` are real types now), absent or empty becomes
`task`, and any other value (`milestone`, ...) becomes `task` plus `bd-type:<value>`. The molecule
type is produced by the molecule-root rule, never by `map_type`; `gate` records stay gates.

### Preflight changes

The preflight problem list keeps the same five codes. An Issue-classified record whose bd id is in
the store prefix's namespace (`<store prefix>-…`) and fails `label_shape_reason` is **no longer a
`bad_id` problem** — it is minted by the keep-or-mint rule, as is a non-kept descendant of a
converted molecule root. An Issue-classified id with any other prefix stays a `bad_id` problem with
the `rbd init --prefix <p>` hint (rule 4), so a wrong-prefix store still fails clearly. `bad_id`
covers: a foreign-prefix Issue id, a minted Issue id (rule 2 or 3) that cannot be made free within
`MAX_ID_LEN`, a wisp whose minted id is taken at every length, a memory key that is invalid and
whose text has no word to derive a key from. The rest (duplicate id, priority, timestamps,
memory length) is unchanged. `source.prefixes` is still the sorted set of prefixes seen on
Issue-classified records, so a pi-rex report lists `["pi-rex", "pi-rex-mol"]` — `pi-rex-mol` is a
bd molecule prefix whose ids are minted, not a fault (there is no longer a prefix to fix). A
blocked conversion zeroes `created` (including `molecules` and
`molecule_steps`), `minted`, `gates.by_await_type`, `gates.by_rbd_type`, `gates.degraded` and
`templates`; dropped and notes counts stay, as today.

### Report shape

The JSON report gains fields (in this order inside their blocks) and the text report gains the same
figures on the existing lines:

```json
{
  "mode": "convert",
  "source": {"kind": "file", "records": 0, "prefixes": ["bd"]},
  "created": {"issues": 0, "wisps": 0, "gates": 0, "comments": 0, "memories": 0, "molecules": 0, "molecule_steps": 0, "edges": {"BLOCKS": 0, "WAITS_FOR": 0, "PARENT_OF": 0, "RELATED": 0, "DISCOVERED_FROM": 0}},
  "existing_skipped": {"issues": 0, "wisps": 0, "gates": 0, "comments": 0, "memories": 0, "edges": 0},
  "skipped": {"infra": {"total": 0, "by_type": {}}, "orphan_gates": [], "unknown_type": 0},
  "gates": {"by_await_type": {}, "by_rbd_type": {}, "degraded": 0},
  "dropped": {"edges": {"dangling": 0, "wisp": 0, "identity": 0, "self": 0, "duplicate": 0}, "fields": {}, "labels": 0, "comments": 0, "metadata_keys": {}},
  "notes": {"blocked_to_open": 0, "in_progress_unclaimed": 0, "extra_parent": 0, "cycle_downgraded": [], "unknown_status": {}, "unknown_dep_type": {}, "memory_key_changed": [], "empty_title": 0, "heading_escaped": 0},
  "minted": {"count": 0, "by_reason": {}},
  "templates": 0,
  "problems": [],
  "conflicts": []
}
```

- `created.issues` counts the Issue notes created — molecule roots, steps and deeper descendants
  included — and never Gate notes (`created.gates` counts those). `created.molecules` and
  `created.molecule_steps` are its breakdown, where `molecule_steps` counts only the direct
  children of molecule roots (deeper descendants count in `created.issues` alone).
- `minted.count` is the sum of `by_reason`; the map is keyed by the four reasons above, sorted.
- `dropped.metadata_keys` is a map keyed by metadata key name, sorted.
- `notes.heading_escaped` counts the records whose body text had marker lines neutralised; the text
  `notes:` line carries it after `empty_title=`.
- The text report lines become: `created: ... molecules=<n> molecule_steps=<n> ...`,
  `gates: await_type=... rbd_type=... degraded=<n>`,
  `dropped: ... metadata_keys=<pairs or none>`, and a new `minted: count=<n> by_reason=<pairs or
  none>` line before `templates`. The last line is unchanged.

### Writing, idempotence, atomicity

Unchanged except: `write_note` writes the metadata map as `meta.<key>` properties; `write_gate`
writes `type` from the planned gate, `timeout` and `await_id` only when set, and the gate's metadata;
`write_plan` writes molecule roots and steps in the existing issues pass (roots and steps are Issue
notes, no new label). A re-run leaves the store byte-identical; a second conversion of the same
export into a fresh store produces the same ids and the same notes.

### Docs

- `docs/design/convert-from-bd.md`: section 0a stops saying "accepted, not yet built" and becomes
  the built behaviour; sections 3, 4, 5, 6, 7, 8 and 9 are amended to match this document (the
  keep-or-mint rule, the molecule and template rules, typed gates and the timeout rule, metadata,
  types, the preflight `bad_id` change, the report shape). Where a later section and section 0a
  disagree, the later section is corrected.
- `README.md` and `CHANGELOG.md`: the conversion surface (molecules, typed gates, metadata, dashed
  prefixes, minted ids).
- ADR 0014: its status line gains `Amended by ADR 0021` (nothing else).
- ADR 0021: two sentences only — one under **Gates** (timeout conversion: whole seconds, canonical
  `d`/`h`/`m`/`s`, otherwise degrade to human) and one under **Molecules** (a template whose
  `issue_type` is molecule converts to `epic` with `bd-type:molecule`). No other ADR or ruling text
  changes. ADR 0021's **Prefix** bullet keeps its text and is read with rule 4 of the id map: a
  store prefix equal to the bd prefix accepts a dashed prefix, and a bd id outside the store
  prefix's namespace still fails preflight with the `rbd init --prefix` hint (nothing is minted
  for it).

## Verification on the pi-rex export

Run on a copy or a saved export only (`rbd convert-from-bd --from <export>`), dry-run first, into a
fresh store created with `rbd init --prefix pi-rex`. Record on the bead: counts by kind, minted ids
by reason, gates created / degraded / orphans, the timeout form seen (none: the pi-rex export has
no `timeout`, `await_id` or typed gate — the fixtures cover both forms), dropped metadata keys (none
expected: the 45 metadata-carrying records are all flat `review.verdict=done`), template roots
turned into epics (none), the number of open molecule roots after conversion, and the records whose
body text had marker lines neutralised (2).

Recon figures from the copy taken on 2026-12-30 (the frozen export for the run is the same data):

| figure | value |
|---|---|
| records | 383 (382 issue lines, 1 memory) |
| issues by `issue_type` | task 287, gate 52, molecule 14, chore 12, bug 11, epic 3, feature 3 |
| open issues | 6 (the gaps doc's 381 / 5 was an earlier snapshot) |
| gates | 52, all `await_type=human`, no `timeout`, no `await_id`, no metadata; every gate attached to exactly 1 issue; 0 orphans |
| gate ids | 10 standalone (`pi-rex-…`, kept); 42 gate records inside molecules are Gate notes with derived `gate-<8>` ids (neither kept nor minted) |
| molecule roots | 14, all closed, `mol_type` empty, no templates, title `superpowers-workflow`, `ws:` label |
| molecule trees | 210 direct `PARENT_OF` children (15 per root; 42 of them gate records, so 168 Issue steps) and 105 deeper dotted descendants inside molecule trees (`…​.1`–`.10`); another 15 dotted ids (`pi-rex-2dzh.1`–`.10`, `pi-rex-40k0.1`–`.5`) are children of standalone non-molecule parents and keep their valid ids |
| expected minted | 287 = 14 `molecule_root` + 168 `molecule_step` + 105 `molecule_descendant` (the 120 dotted ids count 105 in molecules and 15 kept outside) |
| heading-escaped records | 2 (`pi-rex-b9y`, `pi-rex-ve8`) |
| expected created | issues 330 (382 issue lines − 52 gate records), gates 52, molecules 14, molecule_steps 168 |
| suffix-less step order | all 14 molecules: steps tie on `created_at` and their `created_at` order differs from the `blocks` order, so the topological order of `blocks` edges numbers them |
| metadata | 45 records, all `review.verdict=done` (string) |
| absent | templates, protos, wisps, `source_formula`, `mol_type`, infra types, decision/spike/story/milestone |
| dependency types | parent-child 330, blocks 390, discovered-from 14, related 4 |
| open molecule roots after conversion | 0 (all 14 roots closed) |

The report of the dry run and of the real run must reconcile with the export: every issue record is
either created (as an Issue note or as a Gate note), skipped as existing, or a problem;
`created.issues` = (issue lines) − (gate records) − skipped − problems = 330 for the frozen
export, `created.gates` = 52, and `gates` counts add up to 52 (created + existing-skipped + orphan).

## Test plan

### New fixtures (hand-written, `tests/fixtures/convert-from-bd/`)

1. `molecules.jsonl`: an open molecule root (minted) with steps — one gated step (a child gate
   record with a `blocks` edge to the step), a step with no dotted suffix, a step whose bd id is
   already a valid plain Issue id in the store's namespace (it keeps its id and lists after the
   numbered steps in `mol show`), a deeper descendant under a step with a dotted suffix and one
   without (`<step>.1` and `<step>`), a closed molecule root, a template molecule root (proto)
   with a template child, a `mol_type: swarm` molecule (skipped), a `source_formula` record, and a
   `ws:` label on the root and steps.
2. `typed-gates.jsonl`: `human`, `timer` with an integer-nanosecond timeout and with a Go duration
   string (`24h0m0s`, `90m`, `30s`), `gh:run` and `gh:pr` with `await_id`, a `bead` await_type
   (degrades), a `timer` without a timeout, a `gh:pr` without an `await_id`, a `timer` with a zero,
   negative, fractional and unparseable timeout, an `await_id` over 256 bytes with a control
   character, one gate on two issues, a closed gate, gate metadata.
3. `metadata.jsonl`: nested objects (`{"cost":{"total":1}}` → `cost.total=1`), numbers, booleans,
   an array, `null`, an empty object, an invalid key, a value over 1,024 bytes, two paths flattening
   to the same key, a record with 260 keys, `source_formula` overriding a `mol.formula` metadata
   key, metadata on a wisp (dropped and counted), metadata on a gate (copied).
4. `types.jsonl`: `decision`, `spike`, `story` kept; `milestone` and an unknown type → `task` plus
   `bd-type:<value>`.
5. `dashed-prefix.jsonl`: store prefix `pi-rex`; `pi-rex-8qpl` and `pi-rex-8qpl.1` kept;
   `pi-rex-mol-<hash>` and `pi-rex-proto-<hash>` minted with `bd-id:` labels.

### New tests

- **Ids**: keep-or-mint per reason; the minted id is deterministic (same export, two fresh stores,
  same ids); a collision lengthens by one character to the left, deterministically; `L` comes from
  the record count (a re-run into a store with many more issues mints the same ids); a minted record
  is found by its `bd-id:` label on a re-run and skipped, not duplicated (unit and CLI); exhaustion
  is a `bad_id` problem; the `bd-id:` label is deduplicated and sorted.
- **Molecules**: a root converts to type `molecule` with its steps; labels, statuses and closure
  kept; closed roots convert; the template molecule root becomes `epic` + `bd-type:molecule` +
  `template` + `deferred`; swarm/patrol and infra stay skipped; step numbers are kept, gaps not
  closed, a child with no usable suffix takes the next free number in the topological order of
  its `blocks` edges (then `created_at`, id); a step whose bd id is a valid plain Issue id keeps
  its id and lists after the numbered steps; deeper descendants keep their suffix under their
  mapped parent; a gate step becomes a Gate note on its gated step and is not a step;
  `source_formula` sets `mol.formula`.
- **Molecule end to end** (on the open-molecule fixture, and a closed-root case): after conversion
  `mol show <root>`, `mol current <root>` and `ready --mol <root>` return the steps, the gate on the
  gated step, and the current step; a kept plain-id step lists after the numbered steps in
  `mol show`; `doctor` and `validate_store` are clean; the number of open molecule roots is
  asserted.
- **Gates**: each typed row; timeout conversion for integer nanoseconds and Go strings (24h → 1d,
  90m → 1h30m, 1800000000000 → 30m, 0s degrades); every degrade case lands as `human` with the
  condition in `reason` and counts under `gates.degraded`; `gates.by_rbd_type` and `by_await_type`;
  `timeout`/`await_id` written only when set (no null properties); gate metadata copied to each of
  N gates; the gate id derivation is unchanged for kept ids and uses the mapped id for minted ones.
- **Metadata**: every flattening case; the grammar and limits come from `metadata::validate_key` /
  `validate_value` (one test proves an over-long value and a bad key are dropped and counted);
  `dropped.metadata_keys` counts per key; 256-key cap keeps the first 256 in sorted order; the
  `meta.<key>` properties round-trip through `show --json` and `export`; `metadata` and
  `source_formula` are gone from `dropped.fields`.
- **Types**: the four new rows end to end through `show`, `list --type` and `export`.
- **Prefix**: the dashed-prefix fixture converts into a `pi-rex` store; minted ids pass
  `label_shape_reason` and `doctor`.
- **Body-section marker lines**: the predicate (`## Acceptance criteria`, `## NOTES`, `## Notes title`,
  `### Acceptance`, `## notebook`) proved against `pi-rex-b9y` and `pi-rex-ve8`-shaped records and
  variants of case, trailing words and heading level; every body text (issue's four fields, wisp,
  comment, memory, gate reason) is neutralised; `notes.heading_escaped` counts affected records
  once; the escaped text round-trips through a real store and `show`/`export`; the dry run reports
  it too.
- **Atomicity, dry run, re-run**: the existing tests keep passing; a dry run reports the same
  counts as the real run; a second run into the same store creates nothing and leaves every file
  byte-identical; a blocked run zeroes the new created/minted/gates figures too.

### Existing tests that change (addendum H and the bar of the keep-or-mint rule)

- `mapping.rs`: `decision`/`spike`/`story` map to themselves; `molecule` is no longer always infra;
  a template molecule maps to epic.
- `plan.rs`: a test expecting a `bad_id` problem for an in-namespace Issue id (a two-character
  hash) now expects a minted id and a `bd-id:` label; the foreign-prefix `bad_id` tests stay as
  they are (the problem and its `rbd init --prefix` hint are unchanged); tests expecting `metadata`
  or `source_formula` in `dropped.fields` or every gate to be `human`; tests expecting templates
  of type molecule to keep that type; the report-shape snapshot tests gain the new fields.
- `rbd-cli/tests/convert.rs`: text and JSON report expectations gain the new lines and fields; the
  foreign-prefix fixture keeps asserting its `bad_id` problem; the mixed-prefix problem list
  changes only where a prefix is in the store's namespace.
- `rbd-core/tests/convert.rs`: the round trip, idempotence and doctor/validate checks gain the new
  fixture cases.

## Builder checks (answer on the bead before coding)

1. Does `mol show` / `mol current` / `ready --mol` need anything on a converted molecule beyond the
   root's `type: molecule`, the `PARENT_OF` edges and the steps' `step:` labels? (Read
   `ordered_step_ids`, `newest_gate` and `mol_ready` against the fixture.)
2. Is the `meta.<key>` property write on a note enough for `show --json`, `export` and the merge
   driver to read the metadata (the way `metadata::from_properties` does)?
3. Does `validate_store` rule 4 (one parent), rule 6 (id shape, validation hash floor 3) and the
   cycle rules accept the mapped ids of the dashed-prefix and molecule fixtures with no
   `ConflictRecord`?
4. Does `gates::validate_fields` accept every canonical timeout the converter writes (`1d`,
   `1h30m`, `30m`, `1m`)? If a canonical form is outside the duration grammar, fix the converter
   rather than the validator, and record it on the bead.
5. Where in `plan.rs` is the final report assembled so the new fields are set in one place, and
5. Where in `plan.rs` is the final report assembled so the new fields are set in one place, and
   does `zero_blocked_counts` cover every new created/minted/gates field?
6. Check on the frozen pi-rex export that the `created_at` order of the suffix-less steps of each
   of the 14 molecules matches the order of their `blocks` edges, and record the result on the bead
   (the recon found all 14 tie and differ, so the topological rule numbers them).
