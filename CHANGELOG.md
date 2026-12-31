# Changelog

All notable changes to rbd are recorded in this file. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Gate types beyond human (ADR 0020): `rbd gate add` takes `--type human|timer|gh:run|gh:pr`
  (default `human`), `--timeout <duration>` and `--await-id <text>`, stores what is set on
  the `Gate` note and prints it in `gate list` (`timeout=<dur>` bare, then a JSON-quoted
  `await_id=`, only when set) and in the `gate add`, `gate list` and `gate resolve` JSON
  (`timeout` and `await_id` after `reason`, null when unset; `issue`, no `blocks` field and
  no `gate show`). A human gate refuses both; a timer needs `timeout` (segments of `s`, `m`,
  `h` or `d`, stored as typed) and refuses `await_id`; `gh:run` and `gh:pr` need `await_id`
  (1 to 256 bytes, no control characters, stored as typed) and refuse `timeout`; any refusal
  is exit 2. Formulas allow `type`, `timeout` and `await_id` in `[steps.gate]` as literals,
  validated by the same rules and exit 6 naming the step; `mol pour` creates the gate with
  them. Nothing evaluates a gate: readiness, the close guard and time are unchanged and there
  is no `gate check` or `gh` call. `type`, `timeout` and `await_id` merge as plain Gate
  scalars; `export` gate lines carry both fields and the MCP `gate_add` tool takes them. The
  initial MCP `tools/list` still measures 9,425 serialized characters, within the
  12,000-character budget of ADR 0012.

- `rbd stale [--days/-d n] [--status/-s s] [--limit/-n n] [--label l]... [--label-any l]...`
  and `rbd lint [ids...] [--status s] [--type t]` (ADR 0019): read-only hygiene queries
  under the shared lock, both exiting 0 on findings. `stale` lists issues whose stored
  `updated_at` is at least N days old (default 30, boundary inclusive; `--days` or `--limit`
  below 1 is exit 2) with a default limit of 50: `open`, `in_progress` and `blocked` by
  default, `deferred` only with `--status deferred`, closed issues, wisps and gates never
  (`--status closed` is exit 2); rows are the `list` digest plus `days_stale`, oldest first
  with the id as tie-break, and an untimed row sorts first with `days_stale` null; `--json`
  data `{days, status, limit, total, issues}` (`status` null on the default set, `total`
  before the limit). `lint` reports issues missing a required section: with ids, exactly
  those (unknown id exit 3, wisp id exit 6 naming it, in the given order); without ids, open
  issues in `list` order (`--status all` for every status, or one status; `--type`). The
  built-in rule requires a non-empty `acceptance` on `task`, `bug`, `feature`, `epic`,
  `story`, `spike` and `decision` (none on `chore` and `molecule`); `config.yaml` adds
  sections per type with flat keys `lint_sections_<type>` holding a comma list of
  `description`, `design`, `acceptance` and `notes`, additive only and read by `lint` alone
  (CLI and MCP), so a bad key is exit 6
  naming the key from `lint` only and every other command ignores it; `--json` data
  `{total, issues, checked, results: [{id, title, type, missing, warnings}]}`.
  The MCP server adds hidden tools `stale` and `lint` behind `discover_tools`; the initial
  `tools/list` still measures 9,425 serialized characters, within the 12,000-character budget
  of ADR 0012.

- Molecules and formulas (ADR 0018): `rbd mol pour <name> [--file p] [--var k=v]...
  [--label l]... [--unique-label l] [--dry-run]`, `rbd mol show <id>`,
  `rbd mol current [<root>]`, `rbd ready --mol <id>` and `rbd formula list`; issue type
  `molecule`. Formulas are strict-subset TOML files (`<name>.formula.toml`) found through
  `--file`, `RBD_FORMULA_PATH` (`:` on Unix, `;` on Windows), `<store>/formulas/` and
  `~/.rbd/formulas/`; a name no directory holds is exit 3 (`not_found`) naming every
  directory searched. `mol pour` builds a root of type `molecule` with dotted step children
  (`<root>.1`, `.2` in formula order), `step:<key>` labels, `BLOCKS` edges and human gates;
  `--unique-label L` also labels the new molecule with `L` and refuses with exit 4
  (`molecule_exists`, details `existing`) when an unfinished molecule already carries it,
  and the guard is per store only (without the flag there is no guard). `mol current`
  returns bd's `MoleculeProgress` frame array with an additive `gate` field on each step;
  `mol show` returns `{root, steps, progress}`, which differs from bd's `{root, issues,
  dependencies, ...}` subgraph. The MCP server adds hidden tools `mol_pour`, `mol_show`,
  `mol_current` and `formula_list` and a `mol` parameter on `ready`.

- `rbd list` and `rbd ready` take `--exclude-molecule-steps` (ADR 0022), and the MCP
  `list` and `ready` tools take `exclude_molecule_steps: boolean`: drop molecule steps — an
  issue with any `PARENT_OF` parent of type `molecule`, one hop — before `--limit`. The
  root, a child of a step and wisp rows stay; the flag is display-only (an excluded step still
  blocks, and `blocked_by` still names it), `blocked` and `stats` have no such flag, and
  `ready --mol` with it is exit 2 (`usage`, a tool error over MCP). The initial MCP
  `tools/list` measures 9,425 serialized characters (9,163 before this change), within the
  12,000-character budget of ADR 0012.

- The issue write path (ADR 0016): `rbd close` refuses an issue held by an open `BLOCKS`
  blocker or a pending gate (exit 4, `error.code` `blocked`, `details` naming `closed` and
  `refused`), and `--force` skips the check and leaves the gates pending; `close` and
  `reopen` take several ids in one transaction. Issue types widen to `task`, `bug`, `feature`,
  `epic`, `chore`, `decision`, `spike` and `story` (an unknown type is exit 2). Issues and
  gates carry a flat string metadata map through `--set-metadata k=v` and `--remove-metadata k`
  on `create`/`update`, stored as `meta.<key>` properties and returned as `metadata` in
  `show`, `export` and the gate rows (`gate add`, `gate list` and `gate resolve`); `doctor`
  gains a non-fixable `metadata` check warning over 256 keys.
  An `update` carrying only metadata flags succeeds on a closed issue (status, `closed_at` and
  `close_reason` stay as they are; a no-op metadata call still moves nothing); any other field on
  a closed issue is still exit 4, and metadata given alongside one writes nothing.
  The MCP `close` and `reopen` tools take `ids[]`, `close` takes `force` and `confirm`, and
  `create` takes `set_metadata` and `update` takes `set_metadata` and `remove_metadata`.
- `rbd list` and `rbd ready` take repeatable `--label` (every value required; a comma
  inside a value is AND shorthand) and `--label-any` (at least one; a comma inside a value
  splits it), and `--include-wisps` (hidden alias `--include-ephemeral`) merges local-only
  wisp rows into the same listing and sort order, marked `wisp: true`, with every filter
  applied to them. An empty label is exit 2; no match is an empty list, exit 0. The MCP
  `list` and `ready` tools take the same `label`, `label_any` and `include_wisps`
  parameters (ADR 0015).
- `list`, `ready` and `blocked` digests carry `labels` (sorted, `[]` when none) and
  `updated_at`; the `--json` data of the other commands carry them too: `create`, `update`,
  `close`, `reopen`, `claim`, `release`, `wisp create`, `wisp close` and `wisp list`, plus
  the rows inside `prime --json` (ADR 0015).
- `rbd where --help` states that `claim` refuses an unknown actor while other writes accept
  one; `where` output is unchanged.
- Dashed id prefixes (ADR 0017): a store prefix is one or more `[a-z0-9]+` segments joined by
  single dashes, at most 32 characters (`pi-rex`, `my-proj`, `a-b-c`). The whole prefixes `gate`
  and `cmt`, and any prefix whose last segment is `w`, are reserved. One shared id splitter
  parses every id from the right, so no id parses as two kinds; existing single-segment stores
  and ids are unchanged (no `schema_version` bump), except an id of the old permissive shape
  whose text after the prefix carries another dash — `my-proj-8qpl` in a store with prefix `my`
  — which is now a `bad_id` (the parsed prefix is `my-proj`).

### Changed

- `rbd close --json` data changes from a bare digest to
  `{"closed": [...], "refused": [...], "warnings": [...]}` (and `rbd reopen --json` to
  `{"reopened": [...], "refused": [...]}`); a refused batch exits 4 with `details`. The
  initial MCP `tools/list` is 9,129 characters (8,940 before).
- `mise run test` runs the suite under `cargo-nextest` (pinned in `mise.toml` and `mise.lock`),
  so test binaries run in parallel; the full suite takes about 2m20s locally instead of 4m.
- The dev/test Cargo profile carries line-table debug info only, cutting compile, link and
  cached `target/` size.
- CI: pull requests and pushes to `main` run `lint` on Ubuntu and Windows and `test` on Ubuntu
  only; the macOS and Windows test legs run only on `workflow_dispatch` or the `full-ci`
  pull-request label, with the Cargo registry and `target/` cached per job and
  `CARGO_INCREMENTAL=0`. The macOS jobs use `macos-15-intel`, because GitHub's arm64 macOS pool
  is often at capacity. The release workflow also caches Cargo per OS.
- The store prefix is validated against ADR 0017's full rule on every store open: one or more
  `[a-z0-9]+` segments joined by single dashes, at most 32 characters, and not reserved. Every
  prefix refusal (grammar, over 32 characters, reserved) is exit 2 with a message naming the
  rule; previously any `[a-z0-9]+` prefix of any length was accepted, so a long explicit prefix
  is no longer accepted.
- `rbd convert-from-bd` converts molecules, metadata, typed gates and dashed prefixes (ADR 0021).
  A non-template bd `molecule` issue with `mol_type` empty or `work` becomes an rbd molecule root
  with its parent-child descendants as steps (`step:` and `ws:` labels, statuses and closed state
  kept; closed molecules convert), a template molecule root becomes an `epic` labelled `template`
  and `bd-type:molecule`, and `mol_type` swarm or patrol stays skipped. bd issue `metadata` becomes
  the flat string metadata map (`meta.<key>`), with `source_formula` setting `mol.formula` and
  entries that break the grammar or limits dropped and counted under `dropped.metadata_keys`.
  Gates are typed: `timer` with its `timeout` (an integer in nanoseconds or a Go duration string,
  written in whole seconds as `1d`, `1h30m`, `30m`), `gh:run` and `gh:pr` with `await_id`, `human`
  as human; anything else degrades to a human gate with the condition in its reason and counts
  under `gates.degraded`. `decision`, `spike` and `story` are real types now and `bd-type:<value>`
  is written only for types rbd still lacks. A dashed store prefix equal to the bd prefix works; an
  id that is not a valid rbd Issue id for the store prefix is minted deterministically from the
  export's record count (with a `bd-id:<old id>` label, so a re-run finds it and never duplicates
  it), and an id with any other prefix is still a `bad_id` preflight problem with the
  `rbd init --prefix` hint. The report gains `created.molecules`, `created.molecule_steps`,
  `minted` (`count` and `by_reason`), `gates.by_rbd_type`, `gates.degraded` and
  `dropped.metadata_keys`, and a blocked run zeroes them. A body text carrying a line
  relate's codec would read as a `## description`, `## design`, `## acceptance` or
  `## notes` section heading gets one leading space (so the codec reads it as prose),
  and the affected records count under `notes.heading_escaped`.

### Fixed

- Body text on an Issue, Wisp, Comment or Memory note that carries a line reading as a relate
  body-section heading (`## description`, `## design`, `## acceptance` or `## notes`, first word
  compared by the same case fold relate uses) is escaped on write with one leading space instead
  of failing at the codec, and a relate body error is exit 6 instead of exit 1 (ADR 0023).

## [0.2.0] - 2026-12-29

### Added

- `rbd convert-from-bd [--from <file|->] [--bd-dir <path>] [--dry-run] [--skip-invalid] [--report <path>]`:
  converts an existing bd store into rbd records (issues, gates, dependencies, comments, memories,
  wisps and templates) by reading `bd export --all --include-memories`; `--from` reads a saved
  export instead, `--dry-run` writes nothing, `--skip-invalid` drops the records that cannot
  convert, and `--report` writes the JSON report to a new file. There is still no general `import`.
  See `docs/design/convert-from-bd.md` and ADR 0014.

### Changed

- CI runs once per change: pushes to `main` and pull requests only, with superseded runs cancelled.
  `lint` drops the macOS leg (fmt and clippy are platform-independent; the macOS test job still
  compiles and tests the crate), and the duplicate `test-linux` job is gone because `test` on
  Ubuntu covers the same suite. The release workflow builds its five targets in one job per OS
  instead of one job per target, so it queues for three runners (macOS, Ubuntu, Windows) instead
  of five; the macOS jobs use `macos-15-intel`, because GitHub's arm64 macOS pool is often at
  capacity and the Intel runner can build both darwin targets.

## [0.1.0] - 2026-12-28

### Added

- The command set: `where`, `init`, `create`, `show`, `list`, `update`, `close`, `reopen`,
  `dep add|rm|list`, `ready`, `blocked`, `claim`, `release`, `comment add|list`,
  `gate add|list|resolve`, `wisp create|list|show|close|promote|delete|gc`, `remember`, `recall`,
  `memories`, `forget`, `prime`, `stats`, `doctor`, `export`, `sync`, `merge-driver`, `mcp`, and
  `--version` printing `rbd 0.1.0 (<short commit>)`.
- Release archives `rbd-0.1.0-<target>.tar.gz` (`.zip` on Windows), each with a top-level
  `rbd-0.1.0-<target>/` directory holding the `rbd` binary, `README.md`, `CHANGELOG.md` and
  `THIRDPARTY-NOTICES.md`, plus a sorted `SHA256SUMS` and the `install.sh` / `install.ps1` install
  scripts as release assets.

### Not in v0.1

The scope cuts recorded in ADR 0013:

- Gates are human gates only: `gh:pr`, `gh:run`, timer and bead gates and `gate check` are not
  built.
- Formulas, molecules, `mol`, `stale` and `lint` are not built.
- No `import` command; `rbd export` (JSONL) is the exit path.
- No Homebrew tap, no crates.io publish, no signing or notarization.
- Wisp cleanup is the explicit `wisp gc` only; there is no automatic wisp cleanup.
- rbd has no license yet; it is not licensed for reuse until one is added.
