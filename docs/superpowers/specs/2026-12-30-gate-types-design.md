# Gate types beyond human: `--type timer|gh:run|gh:pr`, `--timeout`, `--await-id`

Bead `rbd-rx1a`, epic `rbd-3df0` (pi-rex adoption, gap R6). The decisions are the owner's:
`docs/ADRs/0020-gate-types.md` (already accepted) and the DESIGN RULINGS comment on the bead, with
the addendum the owner recorded on 2026-12-30 (the gate JSON keeps `issue`; there is no `blocks`
field and no `gate show` command) and the review of the playback the same day (rulings 1 to 9
below). Where this document adds a detail nobody ruled on it is marked **(builder call)** so it can
be checked and overridden.

## Intent and why

pi-beads' `beads_gate_create` exposes `human|timer|gh:run|gh:pr` with `reason`, `timeout` and
`awaitId`, and validates against exactly that list (`packages/pi-beads/src/index.ts:196-202`,
`2240-2258`). rbd refuses anything but `human` (`gate type "gh:pr" is not available in v0.1`,
exit 2) and has no `--timeout` or `--await-id` flag, so pi-rex cannot move its gate creation across.

Every gate pi-rex actually creates today is `--type human` (plan gates in `beads_create_list`, the
superpowers formula gates). The types `timer`, `gh:run` and `gh:pr` appear only in the parameter
list and the validation. The need is therefore to **accept and keep** the fields, not to evaluate
anything.

## Goals

1. `gate add` accepts `--type human|timer|gh:run|gh:pr` (default `human`), `--timeout <duration>`
   and `--await-id <text>`, stores what is set on the `Gate` note and shows it in `gate add`,
   `gate list` and `gate resolve` JSON (and in `gate list`'s text form, which prints them only when
   set; `gate resolve`'s text form is unchanged) and in the MCP gate tools.
2. The validation rules live in one shared validator that both `gate add` and the formula
   validator call.
3. Formulas may declare a `timer` or `gh:` gate with its `timeout` / `await_id`; `mol pour` creates
   the gate with those properties.
4. Nothing evaluates gates: readiness, the close guard and the timer hold are unchanged and never
   read the clock; `gate check` stays unbuilt and there is still no `gh` dependency.
5. Existing human gates are unchanged byte for byte (the Gate note writes no null properties), so
   no golden test and no existing human-gate test changes.
6. Sync, `validate_store`, `doctor`, `merge` and the merge driver accept the new types and
   properties; two clones converge, covered by a test; `export` carries the two new fields
   additively.
7. Docs updated (ADR 0020's one permitted Output edit, ADR 0018's pointer and Formula-files bullet,
   `remaining-commands.md`, `implementation-spec.md`, PRD, README, CHANGELOG); `mise run ci`
   passes.

## Non-goals

- Evaluating a gate: no `gate check`, no clock read for readiness, no `gh` invocation, no
  escalation on timeout expiry (ADR 0020).
- The reserved Gate properties `failed`, `repo` and `target`: still never written.
- Editing `type`, `timeout` or `await_id` after creation: to change one, resolve and add a new
  gate.
- `convert-from-bd` gate-type mapping (bead `rbd-7w8v`, ADR 0021).
- Any change to `gate resolve`, the Gate id shape, the `GATES` edge or the gate metadata rules
  (ADR 0016).
- A new Gate state.

## Anti-goals

- A second validation path: `gate add` and `formula.rs` call the same validator; neither repeats
  the duration grammar or the `await_id` check.
- A second gate type list: `gates::GATE_TYPES` is the one list `formula.rs` reads.
- A `blocks` JSON field or a `gate show` command (owner addendum, 2026-12-30).
- Null properties on a Gate note: an unset `timeout` or `await_id` is an absent property, never
  `timeout: null` on disk.
- Substituting `{{var}}` inside `timeout` or `await_id` in a formula.

## Constraints

- Rust workspace, edition 2021; all logic in `rbd-core`, argument parsing and text output in
  `rbd-cli`, a thin mirror in `rbd-mcp`. Tests under `cargo nextest` via `mise run ci`.
- Exit codes: a usage error in `gate add` (unknown type, refused or missing `--timeout` /
  `--await-id`, bad duration, bad `await_id`) is exit 2 (`Error::Usage`); the same fault in a
  formula is exit 6 (`Error::Validation`) naming the formula and the step id.
- The initial MCP `tools/list` size is asserted in `crates/rbd-cli/tests/mcp_protocol.rs`.
  `gate_add` is a hidden tool, so the number must not move; the measured number is reported (in
  the bead comment only: ADR 0020 gets the one Output edit and no other change).
- No new dependency.

## Decided

### The Gate schema

`gates::GATE_TYPES` becomes `["human", "timer", "gh:run", "gh:pr"]`. `formula.rs` already reads
this constant, so this edit alone admits the new types in a formula.

| Property | Type | Rule |
|---|---|---|
| `type` | string | one of `GATE_TYPES`; required, default `human` in `gate add`; required in `[steps.gate]` |
| `timeout` | string | duration (grammar below), stored exactly as typed; required on `timer`; refused on the other three |
| `await_id` | string | free text, 1 to 256 bytes, no control characters (C0, DEL, C1), stored exactly as typed; required on `gh:run` and `gh:pr`; refused on `human` and `timer` |
| `state` | string | `pending` or `passed` — unchanged |
| `failed`, `repo`, `target` | — | reserved, never written (unchanged) |

- `timeout` and `await_id` are written on the `Gate` note only when set. A human gate's note is
  byte-identical to today (goals 5): no null property is ever written.
- All three are set at creation and not editable afterwards. `rbd update <gate-id>` already
  accepts metadata flags only (ADR 0016), so nothing there changes.
- Gates still carry metadata (`meta.<key>`), unchanged.

### Validation grammar and the shared validator

One public function in `gates.rs` (name and return shape are the builder's; a typed
`GateFieldError` that implements `Display` is the obvious shape) takes `(type_, timeout: Option<&str>,
await_id: Option<&str>)` and returns the refusal message; `add_gate` maps it to `Error::Usage`
(exit 2) and `formula.rs` maps it to `Error::Validation` (exit 6) prefixed with `formula <name>: step
<id>:`, so the step id is named (rulings 2, 7, 8).

**Duration grammar** (`timeout`):

- One or more segments, each `<digits><unit>`, back to back, no separators, no whitespace.
- Unit is one of `s`, `m`, `h`, `d`, lowercase only. Each unit appears at most once, in any order
  (`30m`, `90s`, `1h30m`, `2h`, `1d`, `30s1d` are valid; `1h1h` is refused because the unit
  repeats).
- Digits are ASCII `0`-`9`, 1 to 9 of them per segment. A leading zero is allowed **(builder
  call)**; a segment whose value cannot be summed without overflow is refused **(builder call)**.
- The whole string must be consumed; empty, unit-less (`90`), mixed case (`1H`), a sign, a
  decimal point or a fraction is refused.
- The total must be strictly greater than zero, so `0s` and `0m` are refused; `0m30s` is accepted
  because its total is 30 seconds **(builder call)**.
- Stored exactly as typed: no normalisation, no conversion to seconds.

**`await_id`**:

- Refused when empty after trimming, or when it contains any control character: C0 `U+0000` to
  `U+001F`, DEL `U+007F` and C1 `U+0080` to `U+009F` (`char::is_control` refuses both control
  blocks).
- At most 256 bytes (measured on the typed text) and at least 1. It is stored exactly as typed —
  not trimmed **(builder call: the length is measured on the typed text, and leading or trailing
  spaces that leaves non-empty are kept)**.

**Per-type rules** (applied first, then the duration and `await_id` grammars):

| `type` | `--timeout` | `--await-id` |
|---|---|---|
| `human` | refused (exit 2 / exit 6 in a formula) | refused |
| `timer` | required | refused |
| `gh:run` | refused | required |
| `gh:pr` | refused | required |

Messages name the offending value or flag; the exact wording is the builder's. The old message
`gate type "<t>" is not available in v0.1` goes away (every one of the four types is now
available).

### `gate add` and the Gate object

```
rbd gate add <issue> [--reason <text>|-] [--type <type>] [--timeout <duration>] [--await-id <text>]
```

- `--type` defaults to `human` (`GATE_TYPES[0]`) as today. `--reason` (`-` reads stdin, blank
  dropped) is unchanged.
- The issue must be open and not a Wisp (exit 6), unchanged.
- Text output is still the gate id; `--json` data is the gate object.
- The Gate object (`gate add`, `gate list`, `gate resolve`, `GateResolution` and the MCP gate
  tools) is the existing object plus two fields, in the existing field order, with the two new
  ones after `reason` **(builder call on position)**:

  `{id, issue, type, state, reason, timeout, await_id, checked_at, created_at, created_by,
  metadata}`

  `timeout` and `await_id` are `null` when unset. `issue` keeps its name; there is no `blocks`
  field, no `gate show` command, and `created_by` stays (owner addendum, 2026-12-30).
- Text output (`gate list`, `print_gate`) prints `timeout` and `await_id` **only when set**
  (owner ruling), appended to the existing `<id> <state> <type> <issue>` line before the reason,
  with `await_id` last and always JSON-quoted (owner ruling, 2026-12-30: `await_id` may contain
  spaces, so an unquoted value would be ambiguous). `timeout` is printed bare, since the duration
  grammar has no spaces. For example:
  `<id> pending gh:run <issue> timeout=30m await_id="1700000" : <reason>`.
- `gate resolve` is unchanged for every type: `state` `passed`, `checked_at` and `updated_at` set,
  idempotent on a passed gate, exit 3 on a missing gate, exit 6 on an orphan gate.
- `gate list`, `--all`, `stats`, `prime` gate counts and `mol` gate references are unchanged.

### Readiness, the close guard and time

No change. A gate whose `state` is not `passed` holds its issue whatever its `type`; an expired
`timer` still holds, and nothing escalates. No new query reads `timeout` or `await_id`.

### Formula gates (owner ruling, 2026-12-30: widen)

`[steps.gate]` allows exactly three keys: `type` (required string, as today: h5g0's `RawGate`
has no default for it and it stays required), `timeout` (optional string)
and `await_id` (optional string). Any other key is the existing exit 6 naming the key and the
step id (`formula.rs::check_unknown_keys` / `unknown_step_key`).

- **Literals.** `{{var}}` is not substituted in `type`, `timeout` or `await_id` (ruling 1). A
  `{{var}}` left in `timeout` fails the duration grammar (exit 6 naming the step id); one in
  `await_id` is kept as the literal text it is, as long as it meets the `await_id` rules.
- **Validation** goes through the shared validator, so a `timer` without `timeout`, a `gh:run`
  without `await_id`, a `timeout` on a `human` gate or an unknown type is exit 6 naming the
  formula and the step id (ruling 2). The `GATE_TYPES` check that lives in `formula.rs` today
  becomes part of this call.
- **`GateSpec`** gains `timeout: Option<String>` and `await_id: Option<String>`; `RawGate` gains
  the two optional fields and `check_unknown_keys`'s `[steps.gate]` key list grows with them.
- **`mol pour`** passes the three values to `add_gate` when it creates the gate; the gate then
  carries them like any other typed gate. `mol show` / `mol current` gate references stay
  `{id, state}`.

### Sync, merge, `validate_store`, `doctor`

- The two new properties are plain scalars on the `Gate` note. Under `docs/design/sync.md` section
  2 they already fall under rule 5 (everything not a group, an identity or immutable property is a
  plain scalar) and rule 7 (unknown properties follow rule 2), and `GATE_STATUS_GROUP` stays
  `["state", "checked_at"]`. `docs/design/sync.md` gets one sentence saying so explicitly, in the
  gate/merge text and not in a new section. That sentence also says: after an id collision a merged
  gate can hold a combination `gate add` would have refused (for example `type: human` with a
  `timeout`); it still holds and resolves, and the `id_collision` record names both originals
  (owner ruling, 2026-12-30: plain scalars, no merge group — the fields are immutable after
  creation, so the only way two sides differ is an add/add id collision, which already needs a
  person to repair).
- `validate_store` and `doctor` accept the new types and properties with no code change; tests
  prove it (a store holding each type validates and doctors clean). No new `validate_store` or
  `doctor` check is added: a crafted mixed gate (for example `type: human` with a `timeout` set)
  does no harm — `gate list`, `gate resolve`, `export` and `mol show` handle it and `doctor` does
  not fail on it — covered by a test.
- One two-clone test merges two gates that differ on `type`, `timeout` and `await_id` (the later
  note clock wins per field, a `field` record is written, both clones converge and validate).

### `export`

The gate line (`crates/rbd-core/src/export.rs`, `GateLine`) gains `timeout` and `await_id`
additively, `null` when unset (ruling 7), in the same position as the Gate object — after
`reason` **(builder call on position)**. `remaining-commands.md` section 8's gate line shape is
updated to match. This is additive for every existing consumer; if the builder finds it awkward
(another exported shape breaks), it flags it in the change rather than deciding. The export golden
(`tests/golden/export.jsonl`) carries a human gate line, so it is re-blessed with the two null
fields.

### MCP

- `gate_add` (`crates/rbd-mcp/src/tools/hidden.rs`, `GateAddArgs`) takes optional `type`, `timeout`
  and `await_id`, passed straight to `add_gate` so the validation and the JSON come from the one
  core function. The tool's summary is updated (no longer "human gate").
- `gate_list` and `gate_resolve` output matches the CLI JSON automatically (same `Gate` struct).
- `gate_add` is a hidden tool, so the initial `tools/list` snapshot does not grow; the measured
  size is reported.

### Docs

- **ADR 0020, one permitted edit** (owner, 2026-12-30): in the Output bullet, remove `gate show,`
  so it reads "`gate list`, `gate add` and `gate resolve` carry ..." and replace `blocks` in the
  field list with `issue`. Nothing else in ADR 0020 changes.
- **ADR 0018, two permitted edits** (owner, 2026-12-30): the status line gains "Amended by ADR
  0020" beside the ADR 0022 pointer, and the **Formula files** bullet's `[steps.gate]` clause is
  corrected to allow `type` (`human|timer|gh:run|gh:pr`), `timeout` and `await_id` under ADR
  0020's rules. No other decision text changes; the **Model** bullet's "human Gate" sentence is
  left as written and covered by the pointer.
- `docs/design/remaining-commands.md`: section 3's heading and the `gate add`/`gate list` rows,
  the properties paragraph (the two new properties, what is required on which type) and the
  `gate list` text form; section 8's gate line gains the two fields. The update note at the end
  of the file (the gates row, line 221) already points at ADR 0020.
- `docs/design/implementation-spec.md`: the command row for `gate add` and the amendment table
  row for ADR 0020.
- `docs/design/prd.md` and `README.md`: the gate lines (types, flags, no evaluation).
- `CHANGELOG.md`: one entry under the unreleased heading.

## Clarifications (owner, 2026-12-30)

1. Gate keys in formulas are literals; no `{{var}}` substitution in `timeout` or `await_id`.
2. Formula gate errors are exit 6 naming the step id; `gate add` is exit 2; one shared validator.
   `[steps.gate]` allows exactly `type`, `timeout`, `await_id`.
3. ADR 0018's pointer and Formula-files bullet are the only permitted ADR 0018 edits.
4. The h5g0 formula tests that assert a non-human gate type is exit 6 are listed as changing.
5. A human gate's note stays byte-identical: no null properties, no golden test change.
6. `doctor`, `validate_store` and `merge.rs` accept the new types and properties (tests); the new
   scalars follow the existing gate merge rules; `GATE_STATUS_GROUP` is unaffected; two-clone
   merge test.
7. `export` gate lines carry `timeout` and `await_id` additively (null when unset); flag it in the
   spec if awkward (done above).
8. Duration: `<digits><unit>` segments, units `s|m|h|d` lowercase each at most once in any order,
   1 to 9 digits per segment, total > 0, empty and `0s` refused, stored as typed. `await_id`:
   refused if empty after trim or containing control characters; stored as typed, 1 to 256 bytes.
9. `gate resolve` works for every type, unchanged; MCP `gate_add` is hidden so `tools/list` size
   should not move (state the measured number); `convert-from-bd` mapping is `rbd-7w8v`'s job.
10. (addendum) The gate JSON keeps `issue`; there is no `blocks` field and no `gate show` command.
11. (spec review, 2026-12-30) `type`, `timeout` and `await_id` stay plain Gate scalars; no merge
    group; `GATE_STATUS_GROUP` stays `["state", "checked_at"]`. A merged gate after an id collision
    may hold a combination `gate add` would refuse; it still holds and resolves, and the
    `id_collision` record names both originals. No new `validate_store` or `doctor` check; a
    crafted mixed gate does no harm (tests). `type` in `[steps.gate]` is required today and stays
    required. The `gate list` text form prints `timeout` bare and `await_id` last, always
    JSON-quoted, before the reason.

## Builder calls

- The shared validator's name, signature and return type; the shape of the message for each fault
  (only what it names is fixed).
- Leading zeros, `0m30s` and overflow handling in the duration grammar (above).
- The `await_id` length is measured on the typed text; the value is not trimmed.
- The two new JSON fields sit immediately after `reason` in the Gate object, keeping the existing
  field order and `created_by`.
- The exact `gate list` line layout around the ruled order (`timeout` bare, then `await_id`
  JSON-quoted last, before the reason).
- The sentence added to `docs/design/sync.md`.
- The `CHANGELOG`, README and PRD wording.
- Whether the tests live in `crates/rbd-cli/tests/gates.rs`, `crates/rbd-core/tests/gates.rs` or
  both (the core tests drive `add_gate` directly where the CLI cannot express a case).

## Left to the builder

- Where the shared validator sits in `gates.rs` and how `add_gate`'s signature grows (it is
  called from `mol.rs` and from the CLI and MCP fronts).
- Whether `GateSpec` validation happens once at parse time or again in `resolve` (almost certainly
  once, in parse, beside the existing gate type check).
- How `print_gate` lays out its line with the new optional fields.
- The module/test split and new test names.

## Test plan

- **`gate add` per type**: each of `human`, `timer`, `gh:run`, `gh:pr` with its required flag;
  JSON has `timeout` / `await_id` set or `null`; text prints them only when set; `gate add` text
  output stays the id.
- **Refusals, every combination**: unknown type; `--timeout` on `human`, `gh:run`, `gh:pr`; a
  `timer` with no `--timeout`; `--await-id` on `human` or `timer`; a `gh:run` / `gh:pr` with no
  `--await-id`; each exit 2 with the offending value or flag named.
- **Duration grammar table**: valid (`90s`, `30m`, `2h`, `1h30m`, `1d`, `30s1d`, `0m30s`) and
  invalid (``, `90`, `1H`, `1h1h`, `-5s`, `1.5h`, `0s`, `1 h`, ten-digit segment), each with its
  exit 2. The same table drives the formula path (exit 6 naming the step id).
- **`await_id` table**: empty, whitespace-only, a control character, 256 bytes (ok) and 257 bytes
  refused, leading/trailing spaces kept.
- **Gate object**: `gate list --json`, `gate resolve --json` and `GateResolution` carry the two
  fields; `issue` is present and `blocks` is not.
- **Human gate unchanged**: `gate add <issue>` writes the same note bytes as before (a golden or
  byte comparison), no `timeout`/`await_id` property on disk.
- **Readiness with each type**: a pending `timer` / `gh:run` / `gh:pr` holds the issue in
  `blocked` with the `gate` reason and releases it after `gate resolve`; an expired `timeout`
  changes nothing (a test with a `created_at` far in the past still holds).
- **Formulas**: `timer` with `timeout`, `gh:run`/`gh:pr` with `await_id` parse and pour, and the
  poured gate carries the properties; refusals by the shared validator are exit 6 naming the
  step id; `{{var}}` in `timeout` is refused and in `await_id` kept literally; unknown key in
  `[steps.gate]` still exit 6.
- **Merge and sync**: `crates/rbd-core/tests/merge.rs` covers the new scalars (rule 2 and rule 7,
  `GATE_STATUS_GROUP` unaffected); one two-clone test (`crates/rbd-cli/tests/sync_gates.rs`) adds
  gates of each type on one clone, syncs, and merges two gates differing on `timeout` /
  `await_id` (later clock wins, `field` record written, converged, `validate` clean).
- **`validate_store` and `doctor`**: a store holding a `timer`, a `gh:run` and a `gh:pr` gate
  validates and doctors clean. A crafted mixed gate (a note with `type: human` and a `timeout`
  set, written directly) is handled by `gate list`, `gate resolve`, `export` and `mol show`, and
  `doctor` passes it (no new check).
- **`export`**: a typed gate's JSONL line carries `timeout` and `await_id`; a human gate's line
  has both as `null`.
- **MCP**: `gate_add` takes `type`, `timeout`, `await_id` and returns the same gate object as the
  CLI; a bad value is the same error; `discover_tools` still lists the 23 hidden tools; the
  initial `tools/list` character count is unchanged and its measured size reported.
- `mise run ci`, and `mise run test-linux` before hand-off.

## Existing tests that change

- `crates/rbd-core/tests/formula.rs::parse_rejects_a_non_human_gate_type` (h5g0) — a `timer` gate
  without a `timeout` is still refused, but for the new reason; the test becomes the new-type and
  missing-timeout coverage.
- Any h5g0 formula test asserting a `gh:run` / `gh:pr` / `timer` type is rejected as "not
  supported" (`crates/rbd-core/tests/formula.rs`, `crates/rbd-cli/tests/formula.rs` if it duplicates
  it) — those assertions become acceptance or missing-field refusals.
- `crates/rbd-cli/tests/gates.rs` — the assertion on `gate type "gh:pr" is not available in v0.1`
  (around line 252) changes to the new unknown-type message and to acceptance for each type.
- Any snapshot of a gate JSON object (including `tests/golden/export.jsonl`'s gate line) grows the
  two null fields in `--json`; the human text forms of `gate add`, `gate list` and `gate resolve`
  are unchanged.
- `crates/rbd-cli/tests/mcp_protocol.rs` — the initial `tools/list` size assertion stays; only the
  printed measurement moves if it is spelled out.
- No issue-note golden change: `tests/golden/issue-note.md` pins a `task` issue, and a human
  gate's note is unchanged byte for byte. The export golden does change (see above).

## Acceptance

1. `gate add` accepts `--type human|timer|gh:run|gh:pr`, `--timeout` and `--await-id`, stores what
   is set on the Gate note, and shows it in `gate add`, `gate list` (JSON, and text when set),
   `gate resolve` JSON and the MCP gate tools, with the refusals above through one shared validator.
2. Formulas admit the new types with `timeout` / `await_id` literals, validated by the same
   validator (exit 6 naming the step id), and `mol pour` creates the gate with them.
3. Readiness is unchanged and time-independent; every type holds until `gate resolve`; a human
   gate's note, readiness and tests are unchanged.
4. The JSON is `{id, issue, type, state, reason, timeout, await_id, checked_at, created_at,
   created_by, metadata}` with the two new fields null when unset; no `blocks`; no `gate show`;
   `gate resolve` unchanged for every type.
5. `doctor`, `validate_store`, `merge.rs` and the merge driver accept the new types and properties,
   confirmed by tests including a two-clone merge; `docs/design/sync.md` says so; `export` carries
   the two fields additively; the measured initial `tools/list` size is reported.
6. ADR 0020's Output edit, ADR 0018's pointer and Formula-files bullet, and the spec, PRD, README
   and CHANGELOG updates are in the implementation change; `mise run ci` passes.
