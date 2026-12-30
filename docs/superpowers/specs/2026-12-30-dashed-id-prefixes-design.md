# Design: dashed id prefixes and one id splitter (bead rbd-c396)

Date: 2026-12-30. Bead: rbd-c396 (gap R9 of `~/rbd-gaps.md`), epic rbd-3df0. ADR: 0017 (already in
`docs/ADRs/`, amends ADR 0005 and the id-shape table in `docs/design/remaining-commands.md`).

## Intent and why

pi-rex's store prefix is `pi-rex` (ids such as `pi-rex-8qpl`) and bd's own `pi-packages` is a real
case. rbd accepts only `[a-z0-9]+` prefixes, so `rbd init --prefix my-proj` is refused: the store
cannot be recreated with the same ids and `convert-from-bd` cannot run for it at all, because the
conversion keeps bd ids and its preflight requires the bd prefix to equal the store prefix.

After this change a prefix may contain single dashes (`pi-rex`, `my-proj`, `a-b-c`), so pi-rex's
store can be recreated with its own ids and converted. An issue id, a child id, a wisp id, a gate
id and a comment id each parse as exactly one label, decided by one splitter in `rbd-core`.

## Goals

- `rbd init --prefix pi-rex` works; issues, children, wisps, gates and comments mint and validate
  with dashed prefixes; no id can parse as a different label.
- One shared splitter in `rbd-core` is the only place id shapes are decided; validation, resolution,
  `doctor`, `sync`, the conversion preflight and the MCP use it.
- Existing single-segment stores and ids are unaffected: no id is rewritten, no `schema_version`
  bump, no migration.
- The repo docs listed under "Documentation" below match the code in the same change.

## Non-goals

- `convert-from-bd` of a dashed-prefix export end to end: that is rbd-7w8v (ADR 0021). This bead
  only makes the conversion's preflight use the shared splitter, so a dashed prefix compares equal
  to the same dashed bd prefix and `bad_id` details name the right prefix.
- Any compatibility handling for an older binary reading a dashed-prefix store. Nobody uses rbd
  yet, so that is simply unsupported (ruling 4): no `schema_version` bump, no clear error message
  for old binaries.
- Migrating a store whose `config.yaml` prefix is now reserved (`gate`, `cmt`, `w`, or any prefix
  whose last segment is `w`) or over 32 characters.
- Changing the resolution rules, the hash floors, the id charset or minting length behaviour.

## Anti-goals (a failure even if it works)

- A second place that splits an id (`split_once('-')`, `rsplit_once("-w-")`) left anywhere outside
  the splitter.
- An id that parses as two labels, or a store whose prefix equals `gate` or `cmt`, or an issue id
  of a dashed prefix misreading as a wisp.
- Editing ADR 0005, ADR 0014 or ADR 0016's decision text, writing a new ADR, or altering the
  ruling text in ADR 0017 or the bead comment.

## Approved rulings (source of truth for the details)

From the bead's DESIGN RULINGS comment and the two owner rulings in the design chat. If the build
contradicts one, stop and ask in a bead comment.

1. **Prefix grammar.** One or more segments of `[a-z0-9]+` joined by single `-` (no leading,
   trailing or doubled dash), at most 32 characters. Reserved: the whole prefix `gate`, the whole
   prefix `cmt`, and any prefix whose last segment is `w` (including `w` itself). Existing
   single-segment prefixes are valid exactly as before and no id changes.
2. **Exit code.** Every prefix refusal (grammar, over 32 characters, reserved) is `Error::Usage`,
   exit 2, with a message naming the rule, at `init --prefix`, at `Config::load` and in
   `validate_prefix`. This corrects the "exit 6" in ADR 0017 and the bead comment; the designer is
   correcting those, so the code uses exit 2 everywhere and ADR 0017's text is not touched.
3. **One splitter, parsing from the right**, described below, used by validation
   (`label_shape_reason`, `validate_store` rule 6 and `bad_id`), resolution, `doctor`, `sync`, the
   conversion preflight and the MCP resolver. The rule "wisp ids have exactly two dashes" is
   replaced by this one.
4. **Resolution unchanged.** A bare hash (no dash) keeps today's behaviour; an argument containing
   a dash is full-id-shaped and never abbreviates. Validation floors stay 3 for existing ids and
   minting stays at 4, counting the hash before any `.n` child suffix.
5. **Compatibility.** No `schema_version` bump and no handling for old binaries.
6. **`Config::load` validates the prefix on every open** with the full new grammar, the 32-character
   cap and the reservations. This deliberately retires the old "long explicit prefixes are valid"
   behaviour (`init.rs` test near line 1582, now asserting the refusal), and is said so in the
   README and CHANGELOG. No store is in use yet, so no migration.
7. **`default_prefix` keeps its derivation** (store parent directory name, lowercased, ASCII
   alphanumerics only, first 8 characters, never a dash). If the derived result is a reserved
   prefix (`gate`, `cmt`, `w`), it falls back to `rbd`. Dashed prefixes come only from an explicit
   `--prefix`. Documented in the README.
8. **`branch_prefix_candidates` uses the shared splitter's Issue shape**: a stem that does not
   parse as an Issue id is ignored; child stems like `pi-rex-8qpl.1` count under `pi-rex`. A
   branch of dashed-prefix issues is adopted as that prefix; a mixed branch warns as today.
9. **Docs.** The hold in ruling 5 of the bead comment is lifted: `remaining-commands.md` section 1,
   the prefix/id-shape rows of `implementation-spec.md`, `README.md`, `CHANGELOG.md`, the one
   prefix-requirement sentence in `convert-from-bd.md` (that sentence only, because another worktree
   has a different copy of that file and a larger edit would conflict), and the closing sentence of
   ADR 0016's metadata bullet (the `gate` misroute sentence: the `gate` prefix is reserved now).
   No new ADR. ADR 0017 may only grow an evidence sentence or consequence (a measured number,
   say); its ruling text is not edited.
10. **Extra cases** that must be tested: prefix `foo-w-bar` (both an issue id of that prefix and a
    wisp of prefix `foo`); `snow` and `show` accepted (the segment is not exactly `w`); prefix
    refusal at `Config::load` as well as at `init`.

## The prefix rule

One helper decides whether a prefix is valid and why not, and everything that checks a prefix
calls it: `validate_prefix` (returns `Error::Usage`), `Config::load` (also `Error::Usage`, message
`config.yaml: invalid prefix "<p>": <reason>`), `default_prefix`'s reserved fallback, the splitter
and `branch_prefix_candidates`.

Rules, in check order (exact reason wording is the builder's, each names its rule):

| Check | Refused when |
|---|---|
| empty | no characters |
| characters | any character outside `[a-z0-9-]` (uppercase, space, `_`, `.`…) |
| dash placement | empty first segment, empty last segment, or two adjacent dashes (`-a`, `a-`, `a--b`) |
| length | more than 32 characters (32 is accepted) |
| reserved | the whole prefix is `gate` or `cmt`, or the last dash segment is `w` |

Accepted examples: `rbd`, `pi-rex`, `my-proj`, `a-b-c`, `snow`, `show`, `gate-x`, `cmt-x`,
`foo-w-bar`, a 32-character prefix. Refused: `""`, `-a`, `a-`, `a--b`, `a_b`, `A`, `gate`, `cmt`,
`w`, `foo-w`, a 33-character prefix. `pi-rex` is 6 characters; the 32-character cap counts
characters, not segments.

The prefix grammar lives in one function in `rbd-core` so the splitter, `validate_prefix`,
`Config::load` and the init stem-counting cannot drift. `config::validate_prefix` stays the public
entry point returning `Error::Usage` (CLI and tests call it); `config::Config::load` wraps the same
reason into its own message with `Error::Usage`.

## The one splitter

`crates/rbd-core/src/ids.rs`. One function parses an id from the right and is the only place id
shapes are decided.

```rust
/// What an id names: the label of the note it can be.
pub enum IdKind { Issue, Wisp, Gate, Comment }

/// The parts of a well-formed id, parsed from the right.
pub struct IdShape<'a> {
    pub kind: IdKind,
    pub prefix: &'a str,        // Issue/Wisp: the prefix part; Gate/Comment: "gate"/"cmt"
    pub hash: &'a str,          // base-36 hash, without any child suffix
    pub child: Option<&'a str>, // Issue only: the ".1" / ".1.2" suffix, dots included
}

/// Parse `name` from the right. `Err(reason)` when `name` is not a well-formed
/// id of any kind; `reason` is a `&'static str` naming the rule that failed.
pub fn parse_id(name: &str) -> std::result::Result<IdShape<'_>, &'static str>;
```

Order of the parse (ruling 3):

1. Charset and length: every character in `[a-z0-9.-]`, first character a lowercase letter or
   digit, at most `MAX_ID_LEN` (64) characters. Otherwise `Err` with today's reasons (`empty`,
   `must start with a lowercase letter or digit`, `only lowercase letters, digits, \`.\` and \`-\`
   are allowed`, `longer than 64 characters`).
2. Gate and Comment: if `name` is exactly `gate-<8>` or exactly `cmt-<8>` — two dash segments, the
   second exactly `SHORT_ID_LEN` (8) base-36 characters, no dot — it is a Gate or a Comment with
   that prefix and hash.
   - `gate-1234567` (7), `gate-123456789` (9), `gate-1234567a.1`, `gate-` are not Gate ids.
3. Otherwise the last dash segment is the hash, with any dotted child suffix stripped from it:
   - `name` must contain a `-`; a name with no dash (`8qpl`) is refused (`an id has no prefix`). Let `head` be everything before the last `-` and `tail` the last
     segment after it. `tail` is split at its first `.` (if any): before it the `hash`, from the
     `.` to the end the `child` suffix, exactly as today's `hash_part` and the label checks do
     (so `rbd-abcd.x` keeps parsing and stays valid; `child_id` only ever mints `.` plus digits).
   - `hash` must be non-empty and all base-36; otherwise `Err` (`the hash is not lowercase base
     36`). `parse_id` does not check hash length: every non-empty base-36 hash parses, and the
     floors stay where they are today — `structural_shape_reason` at 4, `label_shape_reason` at 3
     (ruling 4). So `ab-1` and `pi-rex-w` parse and are then refused as too short by the label
     check, not by the splitter.
   - `head` must not be empty (`-8qpl` has no prefix).
4. Wisp: if the last dash segment of `head` is exactly `w` (i.e. `head` is `w` or ends with `-w`),
   the id is a Wisp: `prefix` is `head` without that trailing `-w` (so `pi-rex-w-8qpl` → prefix
   `pi-rex`; `foo-w-bar` → prefix `foo`, hash `bar`), and a child suffix is refused (`a Wisp id
   has no child suffix`), because wisps have no children. A `head` that is exactly `w` leaves an
   empty prefix and is refused (`w-8qpl` is not an id).
5. Issue: otherwise the id is an Issue with `prefix` = `head`.

The prefix part (`head`, minus `-w` for a Wisp) must pass the prefix rule above for the parse to
succeed; a failure carries that rule's reason. This is what makes the parse total and unambiguous:

- a prefix cannot end in `w` (reserved), so an Issue id never has `w` before its hash, and a Wisp
  id always parses as a Wisp;
- `gate` and `cmt` are reserved prefixes, so no Issue id can be `gate-<8>` or `cmt-<8>`; a longer
  or shorter `gate-…` in prefix `gate` is refused by the prefix rule, and `gate-x-12345678` is an
  Issue of the permitted prefix `gate-x`;
- `snow-8qpl` and `show-8qpl` are Issues: the segment before the hash is `snow`/`show`, not `w`.

Callers rebuild on `parse_id` (nothing else may split an id):

| Caller | Today | After |
|---|---|---|
| `ids::id_prefix` | text before the first `-` | removed; callers ask `parse_id` for `prefix` |
| `ids::wisp_shape_reason` | "exactly two dashes" | `parse_id` → `IdKind::Wisp` + hash floor |
| `ids::hash_part` | text after the first `-` | hash + child suffix of a parsed Issue/Wisp (`hash` and `child`), keeping today's value for existing ids; used only by bare-hash resolution |
| `ids::structural_shape_reason(label, name)` | per-label split | `parse_id` → the kind matches `label` (Memory unchanged: slug rule), hash at the minting floor (`MIN_HASH_LEN`, 4) for Wisp, exact 8 for Gate/Comment; prefixes checked by the grammar only |
| `ids::label_shape_reason(label, name, prefix)` | same + prefix compare for Issue/Wisp | `parse_id` → kind matches `label`, hash at the validation floor (`MIN_VALID_HASH_LEN`, 3) for Issue/Wisp, and for Issue/Wisp the parsed `prefix` equals the store's `prefix` (`the prefix is not the store's prefix`) |
| `ids::validate_id`, `id_shape_reason` | charset + 64 cap | unchanged (argument guard; still accepts `pi-rex-8qpl`; used by the driver too) |
| `issues::resolve_id_in` | `hash_part` and `needle.contains('-')` | bare-hash matching uses the parsed hash (with child suffix, as today); the `contains('-')` full-id rule and the abbreviation/ambiguity logic are unchanged |
| `issues::resolve_issue_id_refusing_wisp`, `issues::update_routed` | `structural_shape_reason("Wisp"/"Gate", …)` | unchanged call sites; they now follow `parse_id`'s Wisp/Gate verdict |
| `wisps::is_wisp_reference` | textual: `wisp_suffix_parts` over `rsplit_once("-w-")` | calls the new `ids` wisp-suffix helper (below), staying textual about argument forms — an issue id like `foo-w-bar-8qpl` is no longer a wisp reference (its would-be hash `bar-8qpl` has a dash) |
| `wisps::resolve_wisp_id_in` (~line 456) | `rsplit_once("-w-")` for the own-prefix check | `parse_id` → `Ok(IdKind::Wisp)` with `prefix` == the store prefix gives "wisp not found" before any lookup; the suffix forms go through the new `ids` helper |
| `wisps::wisp_matches` | `rsplit_once("-w-")` on stored ids | `parse_id` → `IdKind::Wisp`, compare `prefix` (suffix match as today) and `hash` |
| `wisps::wisp_suffix_parts` | `w-<hash>` / `-w-<hash>` input forms | removed; replaced by the new `ids` helper |
| `ids.rs` unit test (~line 930) | `rsplit_once("-w-")` on a minted wisp id | `parse_id` |
| `init::branch_prefix_candidates` | `stem.split_once('-')` + `validate_prefix` | ruling 8: `parse_id(stem)` must be `Ok(IdKind::Issue)`, count under `shape.prefix` (a child stem counts under its parent's prefix); `index.md`, `gate-…`, `cmt-…`, `*-w-*` and anything unparseable are ignored |
| `convert/plan.rs::id_prefix` | `split_once('-')` | `parse_id` → `prefix` for the report; a record whose id does not parse at all keeps the textual fallback (text before the first `-`, or the whole id) for `source.prefixes` and the `bad_id` detail only |
| `doctor` (`label_shape_reason`), `validate::report_bad_ids` (rule 6), `sync` | already call `label_shape_reason` | no code change beyond the splitter; they now accept dashed prefixes and reject malformed ones |
| MCP server | routes ids through the core resolve/update functions | no separate parser; a test proves resolution, gate routing and wisp refusal with dashed prefixes |

Beside `parse_id` in `ids.rs`, one helper for the wisp **abbreviation forms** — `w-<hash>`,
`-w-<hash>` and `<partial>-w-<hash>` — which are arguments, not ids:

```rust
/// Split a wisp abbreviation argument into its prefix part (empty for `w-<hash>`
/// and `-w-<hash>`) and its hash abbreviation; `None` unless the hash part is
/// non-empty base-36 with no dash and a `<partial>` is non-empty.
pub fn wisp_suffix(input: &str) -> Option<(&str, &str)>;
```

`is_wisp_reference`, `resolve_wisp_id_in` and `wisp_matches` call this helper or `parse_id`; no
`rsplit_once("-w-")` remains outside `ids.rs`. `memories.rs`'s `slug.split('-')` is a memory slug,
not an id, and is left alone.

`mint_short_id`, `child_id`) for every valid prefix, including `pi-rex` and `foo-w-bar`.

## Minters

Unchanged in behaviour: `generate_id` and `generate_wisp_id` keep `<prefix>-<tag><hash>`;
`max_hash_len` already subtracts the prefix and tag length from `MAX_ID_LEN` (64), so a dashed
prefix simply leaves less room, and a hash of at least 4 characters is still required — a 32-character
prefix leaves 29 characters for the hash after `-w-`, so `child_id` and `max_hash_len` need no
change beyond tests with `pi-rex` and a 32-character prefix. `child_id` produces `<parent>.<n>` and
its `validate_id` stays as is.

## Configuration, init and doctor

- `Config::parse` holds the check (as today) and `Config::load` calls it, so both return
  `Error::Usage` (exit 2) for any prefix failure — charset, uppercase, underscore, dash placement,
  over 32 characters and reserved — with message `config.yaml: invalid prefix "<p>": <reason>`.
  All other `config.yaml` errors keep their exit codes. The existing test that expects
  `Error::Validation` for an uppercase prefix (`crates/rbd-core/tests/config.rs`) is updated to
  `Error::Usage`. `Config::write` round-trips a dashed prefix unchanged.
- `rbd init --prefix p`: validates through `validate_prefix` (`Error::Usage`, exit 2) as today; the
  refusal matrix is the table above. Rerun comparison is unchanged (exact string comparison).
- `default_prefix`: derivation unchanged; after it, if the derived prefix is reserved (`gate`,
  `cmt`, `w` — the only reservations reachable from alphanumerics), return `rbd`. Note `snow` and
  `show` derive to themselves.
- Adoption (`decide_prefix` / `branch_prefix_candidates`): ruling 8. Counting is per parent prefix:
  `pi-rex-8qpl.1.md` counts under `pi-rex`. Mixed-prefix and explicit-disagreement warnings are
  unchanged.
- `doctor`: no new check; the existing `notes` check reports `bad id Issue/<file>.md: <reason>` via
  `label_shape_reason`. A dashed-prefix store passes; a note whose id does not parse or uses
  another prefix is reported.
- `sync`: validation of pulled notes calls `validate_store` with the store prefix from
  `Config::load`, so dashed prefixes pass and malformed ids become the `bad_id` records as today.
  No sync code reads a dash.

## CLI and MCP text

The clap help for `init --prefix` (`crates/rbd-cli/src/main.rs`) and any MCP tool text that
describes the prefix or id shapes state the new rule (segments of `a-z0-9` joined by single dashes,
at most 32 characters, `gate`/`cmt`/last-segment-`w` reserved). No CLI behaviour changes beyond
`init`'s message and exit code.

## Documentation (same change as the code; ruling 9)

- `docs/design/remaining-commands.md` section 1: the id-shape table's Wisp row (replace "exactly two
  dashes" with the right-to-left splitter rule and the reservations), the note under the table,
  and the prefix sentence if it states the old rule (a pointer to ADR 0017 is already at section
  12; keep it).
- `docs/design/implementation-spec.md`: the `config.yaml` row (line 85: prefix matches
  `^[a-z0-9]+$` with no cap), the **Ids.** paragraph (line 93: prefix set at init, explicit prefix
  has no length cap), the output-contract sentence (line 184: `prefix` validated as `^[a-z0-9]+$`
  exit 2), and the `init` row if it names the prefix rule. The **Id resolution.** paragraph (line
  95) is unchanged.
- `README.md`: the prefix grammar, the reservations, the `default_prefix` derivation with its `rbd`
  fallback and that dashed prefixes come only from an explicit `--prefix`, a `rbd init --prefix
  pi-rex` example, and that the prefix is validated on every open (long explicit prefixes are no
  longer accepted).
- `CHANGELOG.md` under `[Unreleased]`: Added — dashed prefixes and reservations, one shared id
  splitter; Changed — the prefix is validated against the full grammar, 32-character cap and
  reservations on every open (previously any `[a-z0-9]+` prefix of any length).
- `docs/design/convert-from-bd.md`: only the one prefix-requirement sentence (the `Prefix` row or
  sentence that states the requirement) — nothing else in that file.
- `docs/ADRs/0016-issue-write-path.md`: the last sentence of the Metadata bullet ("a store whose
  prefix were `gate` could misroute an eight-character issue id") → state that the `gate` prefix is
  reserved (ADR 0017), so that cannot happen. No other ADR 0016 edit.
- `docs/ADRs/0017-dashed-id-prefixes.md`: ruling text untouched. Add a sentence under Evidence or
  Consequences only if the build produces a measured number or consequence worth recording.

## Tests

Unit tests in `crates/rbd-core/src/ids.rs`:

- parse: `pi-rex-8qpl` (Issue, prefix `pi-rex`, hash `8qpl`), `pi-rex-8qpl.1.2` (Issue with child
  `.1.2`), `pi-rex-w-8qpl` (Wisp, prefix `pi-rex`), `gate-12345678`, `cmt-12345678`,
  `rbd-8qpl`, `rbd-w-8qpl`, `foo-w-bar` (Wisp, prefix `foo`), `foo-w-bar-8qpl` (Issue, prefix
  `foo-w-bar`), `snow-8qpl`, `show-8qpl`, `gate-x-12345678` (Issue, prefix `gate-x`),
  `cmt-x-12345678`, `a-b-c-8qpl`.
- parse refusals: `gate-1234567`, `gate-123456789`, `gate-12345678.1`, `-8qpl`, `pi-rex-w-8qpl.1`,
  `w-8qpl`, `gate-12345678x` (9 characters, prefix `gate` reserved), `pi--x-8qpl` (bad prefix),
  `pi-rex-8QPL` (uppercase fails the charset check), `pi-rex-.1` (empty hash), `8qpl` (no dash, no
  prefix), over 64
  characters, empty. Short hashes such as `ab-1` and `pi-rex-w` parse (`parse_id` has no length
  floor); `label_shape_reason`/`structural_shape_reason` refuse them as too short.
- label/structural shapes with dashed prefixes: Issue prefix mismatch (`pi-8qpl` in a `pi-rex`
  store), hash floors 3 and 4, Wisp prefix mismatch, a Wisp id is never an Issue and an Issue id is
  never a Wisp, `label_shape_reason("Gate"/"Comment")` unchanged.
- minters: `generate_id`, `generate_wisp_id`, `child_id` with `pi-rex` and a 32-character prefix;
  every minted id parses; `max_hash_len` bounds.
- prefix rule: the accept and refuse lists above through `validate_prefix` and through
  `Config::load`, asserting `Error::Usage` (exit 2) and that the message names the rule.

Config tests: `Config::load` accepts `pi-rex`; refuses `gate`, `cmt`, `w`, `foo-w`, a 33-character
prefix and a malformed one with `Error::Usage` (exit 2); write/read round-trip; `default_prefix`
for a parent named `gate`, `cmt`, `w` (→ `rbd`), for `snow` (→ `snow`) and for a long directory
name (first 8, as today).

Init tests (`init.rs` and `crates/rbd-cli/tests/init.rs`):

- the accept/refuse matrix through `decide_prefix` and CLI `rbd init --prefix` (exit 2, message names
  the rule): `pi-rex`, `my-proj`, `a-b-c`, `snow`, `show`, `gate-x`, `foo-w-bar`, 32 characters
  accepted; `w`, `foo-w`, `gate`, `cmt`, `-a`, `a-`, `a--b`, `A`, 33 characters refused. The old
  `explicit_prefix_longer_than_eight_characters_is_accepted_verbatim` is replaced by a refusal
  test for a 33-character prefix; the derived default stays capped at 8.
- `branch_prefix_candidates`: a branch of `pi-rex-8qpl.md`, `pi-rex-9abc.md` adopts `pi-rex`;
  `pi-rex-8qpl.1.md` counts under `pi-rex`; a mixed branch warns as today; existing stems such as
  `abc-1.md` and `abc-ok.md` (`ignores_non_issue_names_and_malformed_stems`, `init.rs` ~1428) still
  count because `parse_id` has no hash floor; `index.md`,
  `gate-12345678.md`, `cmt-12345678.md`, `pi-rex-w-8qpl.md` and an unparseable stem are ignored.

Issue, wisp, gate and resolution tests (`issues.rs`, `wisps.rs` units and `crates/rbd-cli/tests/`):

- with prefix `pi-rex`: create, show, update, close, reopen, `create --parent` (`pi-rex-8qpl.1`),
  `dep add`; bare hash `8qpl` resolves for reads and writes as today; a dashed input is
  full-id-shaped and never abbreviates; `pi-rex-8qpl` as an abbreviation is not found.
- wisps with prefix `pi-rex`: create mints `pi-rex-w-<hash>`, show/close/promote/delete resolve the
  full id, the `-w-<hash>` and `w-<hash>` suffixes, and the suffix `rex-w-8qpl` resolving
  `pi-rex-w-8qpl` in a `pi-rex` store; metadata flags on a wisp id still refuse.
- `update_routed`: an issue id `pi-rex-8qpl` takes fields, a wisp id `pi-rex-w-<h>` refuses
  metadata, a gate id still routes as a gate; a store with prefix `gate-x` accepts its issue ids
  and never routes them as gates; in a store with prefix `foo-w-bar`, `update foo-w-bar-8qpl
  --set-metadata k=v` succeeds on that issue and is not refused as a wisp reference.
- `doctor` on a dashed-prefix store is clean; a note with a foreign or malformed id is reported.
- `sync`: a two-clone sync with a `pi-rex` store creates, pushes and pulls; a pulled note with a
  malformed id yields the `bad_id` record.
- MCP: resolve, update and show a `pi-rex-…` issue and a `pi-rex-w-…` wisp through a client.
- Regression: a single-segment store (the existing suite) behaves unchanged, no id rewritten.

## Constraints for the builder

- Run through mise only: `mise run ci`, plus `mise run lint` while iterating. Commit with `jj`.
- Keep the change to the files and callers named here; do not refactor `ids.rs` beyond what the
  splitter needs, and do not change resolution rules or minting lengths.
- If a ruling turns out to be wrong or a build contradicts one, stop and ask in a bead comment
  (`rbd-c396`) rather than choosing.
- The exact error-message wording is free as long as each message names the rule it refused on;
  keep the existing wording for reasons that still apply.

## What is left to the builder

- The exact names (`IdKind`/`IdShape`/`parse_id`/`prefix_reason`) and where the shared prefix check
  lives inside `rbd-core` (suggested: `ids.rs`, with `config::validate_prefix` delegating).
- Whether `hash_part` keeps its name over `parse_id` or is replaced by a small helper.
- How the CLI `init --prefix` help and the MCP tool text are worded.
- The order of edits: prefix rule and splitter with their unit tests → callers (`ids.rs` label
  checks, `wisps.rs`, `init.rs`, `convert/plan.rs`) → config/init/CLI → docs and CHANGELOG →
  integration tests across doctor, sync and MCP.
