# Molecules and formulas: `mol pour|show|current`, `ready --mol`, `formula list`

Bead `rbd-h5g0`, epic `rbd-3df0` (pi-rex adoption, gap R1). The decisions are the owner's:
settled in the design chat of 2026-12-29, recorded in `docs/ADRs/0018-molecules-and-formulas.md`
and the DESIGN RULINGS comment on the bead, with five clarifications from the owner on
2026-12-30 (designer rulings 1 to 5, folded into the sections below where they apply and
listed in "Clarifications" for reference) and the rulings addendum of the same day (the nested
`mol current` frame, `mol_pour` with no confirm field, one permitted ADR 0018 sentence).
`docs/ADRs/0022-exclude-molecule-steps.md` is a later
bead that depends on this one; nothing here implements it, but the step definition it relies on
is fixed here. Where this document adds a detail nobody ruled on it is marked **(builder call)**
so it can be checked and overridden.

## Intent and why

pi-rex's superpowers workflow is a bd *formula*: a TOML file that `bd mol pour` turns into a
molecule (a root issue plus one child per step), and a molecule's progress is what tells an agent
which phase it is in. In rbd none of that exists: there is no `mol` subcommand, no `ready --mol`,
no `formula list`, and `molecule` is not even an accepted issue type, so the superpowers phase
workflow and the pi-beads pour guard (`list --type molecule --label ws:<key>`) have no
representation. pi-beads also scrapes `bd mol pour --dry-run` text to map step keys to ids and
stamps `step:<key>` labels afterwards; rbd can do that inside the pour.

The other two beads this one was blocked by have landed: labels and `updated_at` on rows
(ADR 0015, `rbd-3vyx`) and the issue write path with the `molecule`-capable type list, the
close guard and metadata (ADR 0016, `rbd-wcly`).

## Goals

1. `rbd mol pour`, `rbd mol show`, `rbd mol current`, `rbd ready --mol <id>` and
   `rbd formula list` exist, with `--json` on each, and the real superpowers-workflow formula
   (12 steps, 3 human gates) pours and walks end to end.
2. A formula file is bd-compatible TOML in a strict, validated subset; anything outside it is
   exit 6 naming the offending key.
3. A molecule is a root Issue of type `molecule` with step children whose dotted ids
   (`<root>.1`, `.2`, …) are the workflow order; `--type molecule` is accepted everywhere a
   type is; a template root (a converted template: status `deferred` plus the `template`
   label) is not open, so it is never in `ready` and `claim` refuses it.
4. The pour guard (`--unique-label`) refuses a second unfinished molecule carrying that label
   and names the existing root in the message and in `error.details`.
5. `mol current` emits bd's nested `MoleculeProgress` shape that the pi-rex molecule widget
   parses, and `mol show` the shape below, both pinned by snapshot tests.
6. Two clones pouring concurrently produce a defined, validated outcome, covered by a sync test.
7. MCP exposes `mol_pour`, `mol_show`, `mol_current`, `formula_list` as discoverable tools and
   `ready` gains a `mol` parameter, with the initial `tools/list` still under ADR 0012's
   12,000-character budget.
8. Docs updated (implementation-spec, remaining-commands, PRD, README, CHANGELOG) and ADR
   0018's one permitted sentence corrected, without touching the ruling comments; `mise run ci`
   passes.

## Non-goals

- Wisp molecules (`--wisp`), `mol squash`, `mol promote`, `mol list`, `mol gc`, loops and
  conditions in formulas (ruling 7).
- Gate types beyond `human` in a formula (bead `rbd-rx1a`, ADR 0020) — but the check lives in
  one place so that bead widens it additively.
- `convert-from-bd` molecule handling (bead `rbd-7w8v`, ADR 0021).
- `--exclude-molecule-steps` (bead `rbd-xs6p`, ADR 0022).
- Auto-close of a root when its last step closes; a root is closed explicitly.
- A checkout-local formula directory (the store sits beside the worktrees).

## Anti-goals

- A second id parser: dotted child ids go through the one splitter of ADR 0017 and the existing
  `child_id` allocator in `crates/rbd-core/src/ids.rs`.
- A molecule that is a second kind of node: a root and a step are Issues, gates are Gates, edges
  are the existing `PARENT_OF` and `BLOCKS` edges. `validate_store`, `sync`, `doctor`, `export`
  and the merge driver see no new node or edge type.
- A row that grows into a second `show`: the rows in `mol show`, `mol current` and `ready --mol`
  are the ADR 0015 digest row (plus `created_at` in the `mol current` issue object).
- A dry run that hides a refusal the real pour would make, or one that writes anything.
- A formula loader that silently ignores a key, a misspelt step or a cyclic `needs`.

## Constraints

- Rust workspace, edition 2021; all logic in `rbd-core`, argument parsing and text output in
  `rbd-cli`, a thin mirror in `rbd-mcp`. Tests under `cargo nextest` via `mise run ci`.
- New error code: `molecule_exists`, exit 4 (ADR 0018). The error enum derives its code string
  from the variant (`crates/rbd-core/src/error.rs`), so this needs a variant of its own; the
  exit-code and distinct-codes tests in that file grow with it, and the spec's error table gains
  the row.
- The MCP initial `tools/list` size is asserted in `crates/rbd-cli/tests/mcp_protocol.rs`.
- A TOML parser is a new dependency. Its licence is checked against the tree, it is added to
  the workspace dependencies, and `THIRDPARTY-NOTICES.md` is regenerated with
  `mise run notices` (`crates/rbd-dist/tests/notices.rs` fails while the file is stale). It must
  keep `crates/rbd-core/tests/no_c_dependency.rs` green: pure Rust, no `parquet` or `zstd-sys`.

## Decided

### Formula files (ruling 1, clarifications 3 and 4)

One file is one formula. The strict subset:

| Key | Rule |
|---|---|
| `formula` | string, required, non-empty; must equal the name the file was found under (rule below) |
| `description` | string, optional; `{{var}}` is substituted |
| `version` | integer or string, optional; stored as a string in `mol.formula_version` (an integer `3` becomes `"3"`) |
| `type` | string, optional; if present must be `"workflow"` (clarification 3) |
| `vars.<name>` | table with `description` (string), `required` (bool), `default` (string) — all optional |
| `steps` | array of tables, at least one step |
| `steps[].id` | string, required, unique in the formula |
| `steps[].title` | string, required |
| `steps[].description` | string, optional |
| `steps[].type` | string, optional; any issue type except `molecule` (default `task`) (clarification 4) |
| `steps[].priority` | integer, optional, 0 to 4 (default 2) (clarification 4) |
| `steps[].labels` | array of strings, optional |
| `steps[].needs` | array of strings, optional: step ids |
| `steps[].gate` | table with exactly one key, `type` (clarification 4 / ruling 1) |

Validation, every failure exit 6 with the offending key, step id or variable named in the
message:

- An unknown key at the top level, inside `[vars.<name>]`, inside a `[[steps]]` entry or inside
  `[steps.gate]`, is refused: the message names the key (and the step id when it is a step key).
- `type` at the top level is `"workflow"` or absent; any other value is refused naming it.
- A step id is unique within the formula, non-empty, and a valid label body: lowercase ASCII
  letters, digits, `_` and `-`, starting with a letter or digit, at most 64 characters
  **(builder call)**. Unicode step ids are refused.
- `needs` names a step id defined in the same formula, before or after the step that needs it.
  An unknown target, a self-reference, or a cycle is refused (cycle message names the cycle).
- A `[steps.gate]` `type` that is not in `gates::GATE_TYPES` is refused naming it. This is the
  single place the check lives: the formula validator reads `gates::GATE_TYPES`, so `rbd-rx1a`
  widens gate types by editing that one list (it adds nothing to the formula code for a new
  type unless the type needs its own properties).
- `{{var}}` in a formula `description`, a step `title` or a step `description` names a variable
  the formula does not declare: refused, naming the variable.
- A step `type` of `molecule` is refused: a step is work, not a container.

### Search and `formula list` (ruling 2)

- `mol pour --file <path>` reads that one file: no search, and its `formula` must match the
  positional name (exit 6 when it does not).
- Otherwise the search stops at the first hit by name in: the directories in `RBD_FORMULA_PATH`
  (split on `:`; on Windows `;`), in the order given; `<store>/formulas/` (the `.rbd`
  directory, beside `config.yaml` and `data/` — never synced, never walked by `validate` or
  `doctor`); `~/.rbd/formulas/`. Empty segments in `RBD_FORMULA_PATH` and directories that do not
  exist or cannot be read are skipped **(builder call)**. A relative directory is resolved
  against the working directory. A name with no hit anywhere (and no `--file`) is exit 3
  (`not_found`), and the message names every directory that was searched (owner ruling
  2026-12-30).
- `~` comes from the existing account-home lookup in `resolve.rs` (`account_home_dir`:
  `HOME`, else `USERPROFILE` on Windows, else none — the user directory is then skipped)
  **(builder call)**. No new dependency.
- A formula's name is the file base: `superpowers-workflow.formula.toml` is
  `superpowers-workflow`. Files that do not end in `.formula.toml` are ignored.
- A name is exit 2 (`usage`) when it is empty, contains a path separator (`/` or
  `\`), is `.` or `..`, or holds any character outside ASCII letters, digits,
  `.`, `_` and `-`. The check runs before any directory is read.
- `rbd formula list [--json]` lists every file hit, one row per file: `{name, description,
  version, source, shadowed}` where `version` is normalised to a string as in
  `mol.formula_version`, `source` is the directory that holds it, and `shadowed` is
  true for every hit after the first of the same name (the first is the one `mol pour` uses).
  `description` and `version` are null when the file has none or does not parse **(builder
  call: `formula list` never fails on a broken file; the error surfaces when pouring it)**.
  JSON `data` is the array of rows; text prints one line per hit, a shadowed hit marked.

### Data model (ruling 3, clarifications 1, 4 and 5)

- **Root.** An Issue of type `molecule`, status `open`, priority 2, **title the formula name**
  (owner ruling 2026-12-30: bd sets the root's title to `f.Formula`, and the pi-rex widget's
  topic fallback reads `molecule_title`), description the substituted formula `description`
  (absent when the formula has none). The root carries the formula's own `--label`s, every
  `--label` given to the pour, and any `--unique-label` value.
- **Steps.** One child Issue per step, in formula order, with the dotted ids `<root>.1`,
  `<root>.2`, … minted by the existing `ids::child_id` from the root id — the dotted number is
  the workflow order. Each step carries the label `step:<id>` plus the formula's `labels` plus
  every `--label` given to the pour; `type` and `priority` come from the formula (defaults
  `task` and 2); `title` and `description` are substituted.
- **Edges.** `PARENT_OF` from the root to each step (the existing parent edge). Each `needs`
  entry is a `BLOCKS` edge from the needed step to the needing step. No other edge is created.
- **Gates.** A step with `[steps.gate]` gets a human gate, created through the existing gate
  model (`gates::add_gate`, then `gates::update_gate_metadata` to set the key — `add_gate` takes
  no metadata at creation), with the step id recorded in its metadata as key `step` (value the
  formula step id).
- **Metadata.** Root and every step carry `mol.formula` (the formula name) and, when the
  formula states one, `mol.formula_version` (as a string).
- **A step is an Issue whose parent is an Issue of type `molecule`.** No extra marker field, no
  `step:`-label test, no id-shape test — this is the definition ADR 0022 relies on and the one
  `mol` and the close guard use.
- **`molecule` joins the issue-type allowlist** (`issues::TYPES`, so `--type` help, the MCP
  schema enum, `list --type`, `update --type` and `create -t` all follow). `create -t molecule`
  is accepted; `pour` is the supported way to make one. `convert-from-bd` keeps its frozen
  `BD_KEPT_TYPES` and is unchanged.
- **A root is a container.** Never in `ready` and never in `blocked` (it is excluded from the
  ready frontier whether its steps are done or not); `claim` refuses it with exit 6 and a
  message saying it is a molecule root, before the readiness check. A step is ordinary work: it
  is ready when its needs are closed and it has no pending gate, and it is claimed normally.
- **Closing a root** with open steps emits the existing `close` warning naming the children and
  closes it anyway (not a refusal) — the same warning an issue with open children already gets.
  A gated or blocked step closes by the ADR 0016 close guard: resolve the gate first.

### Pour (ruling 4, clarifications 1 and 2)

```
rbd mol pour <name> [--file <path>] [--var K=V]... [--label L]... [--unique-label L]
               [--dry-run] [--json]
```

- **Variables.** `--var K=V` is repeatable; a key the formula does not declare is exit 6, a key
  given twice is exit 2 **(builder call)**, and a missing variable with `required = true` and no
  `default` is exit 6. `default` applies when the flag is absent. An explicitly empty
  `--var K=` for a required variable is exit 6 **(builder call)**. A variable that is neither
  required nor defaulted and not given is the empty string **(builder call)**. Substitution is
  plain `{{name}}` replacement in the formula `description` and each step's `title` and
  `description`; no escaping, no conditionals.
- **Order of work.** Read and validate the formula, resolve the variables, build the whole
  molecule in memory, then (not `--dry-run`) take the store write lock, open one transaction,
  check the guard, create the notes in one checkpoint.
- **`--unique-label L`** refuses, exit 4 with `error.code: "molecule_exists"` and
  `error.details: {"existing": [{root, title, status, progress}]}` (one entry per unfinished
  molecule carrying label `L`), when such a molecule exists. "Unfinished" is **the root is not
  closed** (clarification 1): a molecule whose steps are all closed but whose root is still open
  counts, and its `progress` is `{done, total}` as in `mol show`. Without `--unique-label` there
  is no guard. Several matching molecules are all listed, sorted by root id, and all named in
  the message. **`--unique-label L` also implies `--label L`** (owner ruling 2026-12-30): the new
  molecule's root and every step carry `L`, whether or not `--label L` was given (giving both is
  harmless), or the guard could never fire on the next pour. The guard is per store: it reads the
  store in the same transaction, under the same lock, as the writes.
- **`--dry-run`** does everything except the write: the formula validation, the variable checks,
  the id and label work, and the `--unique-label` guard — so a dry run that the real pour would
  refuse exits 4 `molecule_exists` (clarification 2). It writes nothing and returns the same
  JSON shape with every id null (`root: null`, each step `id: null, gate_id: null`).
- **Output.** JSON `data`: `{root, formula, steps: [{key, id, title, gate_id}]}`, `root` and
  `gate_id` null only on a dry run. Text prints the root and each step with its id, and **ends
  with the root id** so a script can take the last line.
- **Labels.** `--label` is applied to the root and to every step, together with `step:<id>` and
  the formula's `labels` on the steps, plus the `--unique-label` value on both (ruling 2); all
  labels are normalised as `create`/`update` do (deduplicated, sorted, empty refused). A label
  starting with `step:`, in a formula's `labels` or in a `--label` value, is refused, exit 6
  naming it: that prefix is the caller's step protocol **(builder call)**.
- **Several pours.** Without `--unique-label` two pours of the same formula both succeed, in one
  store and across clones; ids differ because they are minted per root.

### Reads (ruling 5, clarifications 1 and 5)

Field names follow bd, because the pi-rex molecule widget and `beads_molCurrent` parse them.
Every row is the ADR 0015 digest row (`{id, title, status, priority, type, assignee, parent,
blocked_by, labels, updated_at}`).

**`rbd ready --mol <root-or-step> [--json]`** — the ordinary ready rules, restricted to the
descendants of the named molecule:

- The argument resolves with the read rules; a step id resolves to its root **(builder call:
  the ADR says "descendants of that id"; for a step those are empty and useless, so a step
  resolves to its root first, as in `mol show`)**. An id that is not a molecule (or a
  descendant of one) is exit 6; a missing id is exit 3.
- Steps behind an unmet `needs` or a pending gate stay out, closed steps stay out, gates are
  never listed as work, the root itself is never listed. The rest of the ready filter applies:
  `--label`, `--label-any`, `--include-wisps` and `--limit` (ready has no `--priority` flag).
- JSON `data`: `{molecule_id, molecule_title, total_steps, ready_steps, steps}` where
  `total_steps` counts every step of the molecule (closed included) and `ready_steps` counts
  every ready step of the molecule, before `--limit` truncates the rows **(builder call)**.
  The rows are the ADR 0015 digest rows, the shape pi-beads' `fmtMolReady` reads.
- `--mol` with `--exclude-molecule-steps` is exit 2 (ADR 0022, later bead — the combination is
  reserved, not built here).

**`rbd mol current [<root>] [--json]`** — one frame:

- JSON `data` is a **one-element array** of frames in bd's `MoleculeProgress` shape:
  `[{molecule_id, molecule_title, current_step, next_step, steps, completed, total}]`.
- `current_step` and `next_step` are the issue object (below), or null when finished.
- `steps` is `[{issue, status, is_current}]` in dotted order, closed steps included.
- `status` is one of `done` (closed), `current` (`in_progress`), `ready` (open and in the ready
  set), `blocked` (open or deferred with a non-closed blocker or a pending gate), `pending`
  (anything else). `is_current` is true only for the `in_progress` step. The code reports
  `blocked` for any non-closed readiness reason, so a deferred step whose reason is `awaiting`,
  `ancestor` or `deferred_ancestor` is `blocked` too **(builder call)**.
- The issue object is the ADR 0015 digest row plus `created_at` (the widget sorts on it), with
  no `issue_type` alias: the widget defaults it to `task`.
- Each `steps` entry also carries an additive `gate: {id, state}` or null. rbd keeps gates as
  Gate nodes and never models a gate as a step issue, so pi-rex's `waitingReviewStep` scan for
  `issue_type === "gate"` needs a small pi-rex-side change to read this field.
- Without `<root>`: the one unfinished (root not closed) molecule in the store. None is exit 3;
  two or more is exit 6 with `error.details: {"candidates": [{root, title, status, progress}]}`
  **(builder call on the details key)**. With `<root>` (or a step, which resolves to its root)
  that molecule is used whatever its state: a finished molecule returns a frame with
  `current_step: null` and `next_step: null`. A closed root is finished whatever its steps
  say, so a closed molecule returns nulls too, still counting `completed` and `total`.
- `current_step`: the `in_progress` step with the lowest dotted number; failing that the
  lowest-numbered ready step; a step whose gate is pending counts as ready for this purpose.
  `next_step`: the lowest-numbered non-closed step that would become ready once the current
  step closes (its only unmet needs are the current step; a pending gate on it does not
  disqualify it — a gate is not a step). Both are null when the molecule is finished.
- `completed` counts closed steps, `total` every step (clarification 1).

**`rbd mol show <root> [--json]`** — JSON `data`: `{root, steps: [{...row, needs, gate}],
progress: {done, total}}`:

- The argument may be the root or any step of it, resolved to the root **(builder call: same
  resolution as `mol current`)**; a missing id is exit 3, a non-molecule is exit 6.
- `steps` are in dotted order and include closed steps. `needs` is the list of step ids this
  step waits on, as the formula's step keys (the `step:<key>` part), in formula order
  **(builder call)**. `gate` is `{id, state}` for the step's newest gate by `created_at` then id
  (pending preferred over passed when both exist) **(builder call)**, null when the step has
  none.
- `progress` is `{done, total}`: closed steps over all steps, the same pair the guard's
  `molecule_exists` details carry.

**Answered (owner, 2026-12-30): the ruled shape stands.** Checked as asked: bd's real
`mol show --json` is a subgraph, `{root, issues, dependencies, variables, is_compound,
bonded_from}` (`beads/cmd/bd/mol_show.go`), with no `steps` and no `progress`. No pi-rex parser
reads it (pi-beads passes `mol show <id> --json` through verbatim,
`packages/pi-beads/src/index.ts:2414-2433`, under a loose output schema; the widget never calls
it), so nothing depends on bd's subgraph shape. rbd keeps `{root, steps: [...], progress}` and
says in the README and `remaining-commands.md` that it differs from bd's `{root, issues,
dependencies, ...}` subgraph.

### Sync (ruling 6)

Ids differ between clones (a root id is minted from the root title, creation time and a nonce),
so two clones pouring the same formula produce two molecules, both valid; sync keeps both and
`validate_store` accepts the store. The guard is per store only, and the docs say so. One
two-clone test covers it.

### MCP (ruling 8)

- `mol_pour`, `mol_show`, `mol_current`, `formula_list` are registered as hidden tools
  (`crates/rbd-mcp/src/tools/hidden.rs`), reached through `discover_tools` / `get_tool_info`, so
  the initial `tools/list` does not grow by their descriptions. `mol_pour` is an ordinary write
  tool with no `confirm` field (the confirm rule covers only the destructive tools and
  `close --force`); `mol_show`, `mol_current` and `formula_list` are read-only.
- `ready` gains a `mol` parameter (string, optional) mirroring `--mol`. With `mol` set the
  result is the CLI's `--json` data object (`{molecule_id, molecule_title, total_steps,
  ready_steps, steps}`), not the `{items, next_cursor}` paging envelope; `limit` (default 50,
  max 200) still caps the rows.
- The measured initial `tools/list` size is reported in the ADR 0018 consequences and stays
  under 12,000 characters.

### Docs

- `docs/design/implementation-spec.md`: the amendment table row for ADR 0018 (bead `rbd-h5g0`,
  marked built), the data-model section (`molecule` in the type list, dotted step ids, gate
  metadata `step`, `mol.formula` / `mol.formula_version`), the command rows for
  `mol pour|show|current`, `ready --mol` and `formula list`, section 5's JSON shapes, and the
  error table's new `molecule_exists` row, and the `not_found` (exit 3) row for a formula name no
  directory holds, whose message lists every directory searched.
- `docs/design/remaining-commands.md`: formulas and molecules leave the cut row and point at
  ADR 0018, and say that `mol show`'s `{root, steps, progress}` differs from bd's
  `{root, issues, dependencies, ...}` subgraph (owner, 2026-12-30).
- `docs/design/prd.md`: the Molecules row's "refuses when an unfinished molecule of that formula
  exists" becomes the opt-in `--unique-label` guard of ADR 0018.
- `README.md`: the new commands in the command tour, `RBD_FORMULA_PATH` beside the other
  environment variables, the `--unique-label` guard (`L` is also a label on the molecule; a name
  with no hit is exit 3 naming the directories searched), the note that `mol show` differs from
  bd's subgraph shape, and the `tools/list` note if it names a size.
- `CHANGELOG.md`: one entry under the unreleased heading.
- **ADR 0018 edit, in the implementation change and not before** (owner permission 2026-12-30):
  exactly one sentence of the decision text changes, in the "Reads, with bd's field names"
  bullet. Replace

  > `mol current [<root>]` returns a one-element array of frames `{molecule_id, molecule_title, current_step, next_step, completed, total}`: current is the `in_progress` step with the lowest number, else the lowest-numbered ready step (a pending-gate step counts as current); next is the lowest-numbered non-closed step that becomes ready once current closes; both are null when finished.

  with

  > `mol current [<root>]` returns a one-element array of frames in bd's `MoleculeProgress` shape, `{molecule_id, molecule_title, current_step, next_step, steps, completed, total}`: `current_step` and `next_step` are issue rows (the ADR 0015 digest plus `created_at`), and `steps` is `[{issue, status, is_current}]` in dotted order with `status` one of `done`, `current`, `ready`, `blocked`, `pending` and `is_current` true only for the `in_progress` step. Each `steps` entry also carries an additive `gate: {id, state}` or null, because rbd keeps gates as Gate nodes and not as step issues. Current is the `in_progress` step with the lowest number, else the lowest-numbered ready step (a pending-gate step counts as current); next is the lowest-numbered non-closed step that becomes ready once current closes; both are null when finished. Where a field shape here differs from bd's, the shape the pi-rex parsers read wins, unless matching it would need a gate step.

  and add one Consequences line: "pi-rex's molecule widget needs one change: its gate-waiting
  view scans steps for `issue_type === \"gate\"`, which rbd does not emit; it reads the `gate`
  field on each step instead." The Consequences line that records the measured `tools/list`
  size (if the house style records it there) is the only other change to the decision text.
  One Context count is also corrected in the same change (owner permission 2026-12-30): ADR
  0018's Context says the superpowers formula has "13 steps"; version 3 has 12 steps and 3
  human gates, so the count becomes 12. No other ADR text and no ruling comment is touched.

## Clarifications (owner, 2026-12-30)

1. "Unfinished" means the root is not closed; a molecule with every step done and an open root
   still counts for `--unique-label` and `mol current` (null steps, `completed == total`), and
   its `progress` is `{done, total}` as in `mol show`.
2. `--dry-run` does everything except the write: variable checks, validation and the
   `--unique-label` guard. A real pour evaluates the guard inside the same transaction, under
   the lock.
3. A formula `type` must be `"workflow"` or absent; any other value is exit 6 naming it.
4. A step `type` is any rbd issue type except `molecule` (default `task`); `priority` is 0 to 4
   (default 2); anything else is exit 6. `version` may be an integer and is stored as a string
   in `mol.formula_version`.
5. `molecule` is added to the issue-type allowlist so `list --type molecule` works, and
   `create -t molecule` is accepted, but `pour` is the supported way to make one.
6. (rulings addendum, 2026-12-30) `mol current` uses bd's nested `MoleculeProgress` shape:
   `steps` entries `{issue, status, is_current}` plus an additive `gate: {id, state}` or null,
   and `current_step` / `next_step` as issue objects. Where a ruled JSON shape conflicts with
   what a pi-rex parser actually reads, bd's real shape wins, unless matching it would need a
   gate step; additive fields are fine.
7. `mol_pour` is an ordinary write tool with no `confirm` field; confirm covers only the
   destructive tools and `close --force`.
8. ADR 0018 gets exactly one decision-text edit (the `mol current` sentence) and one
   Consequences line, in the implementation change and not before — see Docs.
9. (spec review, 2026-12-30) The root's title is the formula name; the substituted formula
   description goes on the root's description (bd sets the root title to `f.Formula`; the widget's
   topic fallback reads `molecule_title`).
10. `--unique-label L` implies `--label L`: the root and every step carry `L` whether or not
    `--label L` was given, or the guard could never fire on the next pour.
11. A formula name that no directory holds (and no `--file`) is exit 3 `not_found`, and the
    message names every directory searched.
12. ADR 0018's Context count "13 steps" becomes 12 (version 3 has 12 steps and 3 gates), in the
    same implementation change as the other ADR edit.
13. `mol show` keeps the ruled `{root, steps, progress}` shape; the README and
    `remaining-commands.md` state that it differs from bd's `{root, issues, dependencies, ...}`
    subgraph.

## Builder calls

- A step id's charset (`[a-z0-9][a-z0-9_-]*`, at most 64 characters).
- `formula list` never fails: a file that does not parse is listed with null `description` and
  `version`.
- Empty `RBD_FORMULA_PATH` segments and unreadable directories are skipped; `~` is `HOME`, else
  `USERPROFILE` (Windows), else skipped.
- A duplicate `--var` key is exit 2; an explicitly empty required variable is exit 6; a
  non-required, non-defaulted variable left unset is the empty string.
- A formula label starting with `step:` is exit 6.
- `ready --mol <step>` and `mol current <step>` resolve a step to its root.
- `mol show`'s `gate` is the step's newest gate (pending first, then by `created_at`, id).
- `ready --mol`'s `total_steps` counts closed steps too.
- `mol current`'s multiple-molecule details key is `candidates`, with the same entry shape as
  `molecule_exists`'s `existing`.
- The `molecule_exists` code needs its own error variant (the code string is derived from the
  variant), somewhere beside `Error::Blocked`.
- Which TOML crate: pure Rust, permissively licensed (the `toml` crate or `toml_edit`), chosen
  by the plan after checking the licence against the tree and `no_c_dependency`.

## Left to the builder

- The module split in `rbd-core` (a `formula` module for the file, its search and its
  validation; a `mol` module for pour, `mol show`, `mol current` and `ready --mol`; the
  primitive creation inside the one write transaction).
- Whether pour reuses `issues::create_issue` or a transaction-local note writer (the existing
  `create_note` inside one transaction is what metadata, labels and the dotted ids need).
- How the shipped `molecule` type is excluded from ready and blocked (a predicate on the type
  in the frontier, not a status or an edge).
- Where the new CLI subcommand groups (`mol`, `formula`) sit in `main.rs` and the exact help
  text.
- The wording of every new message; only the field names, exit codes, codes and details shapes
  in this document are fixed.
- How the TOML parse error maps to exit 6 naming the unknown key (a `deny_unknown_fields`
  deserializer whose error message carries the key, or a walk of the parsed table — whichever
  gives a reliable message; a test asserts the key appears in it).
- The formula fixture: a checked-in copy of the pi-superpowers-plus formula at version 3
  (`tests/fixtures/formulas/superpowers-workflow.formula.toml`, 12 steps and 3 human gates —
  the rulings' "13 steps" predates version 3), copied from pi-rex
  `packages/pi-superpowers-plus/formulas/superpowers-workflow.formula.toml` (or
  `~/.beads/formulas/`), never from the older v1 `~/Projects/_ai/pi-superpowers-plus` copy and
  never a path into the pi-rex checkout.
- The docs edits listed above.

## Test plan

- **The real formula, end to end** (core and CLI): pour the fixture with `--var topic=...`; the
  root is type `molecule`, titled with the formula name `superpowers-workflow`, its description
  the substituted formula description, and carries `mol.formula` and `mol.formula_version` `"3"`;
  twelve steps with
  dotted ids `<root>.1`…`<root>.12`, each carrying `step:<id>`, `mol.formula` and
  `mol.formula_version`; `needs` as `BLOCKS` edges; three human gates, each carrying metadata
  `step`. Then walk it with `mol current` / `ready --mol`: `current_step` is `explore`; after
  claiming and closing it, `conversation`; at `design-approved` the frame still names it as
  current while its gate is pending; `gate resolve` then `close` succeeds (the ADR 0016 close
  guard refuses the gated step first — assert that refusal); after `smoke-test-approved` and
  `finish` close, `current_step` and `next_step` are null with `completed == total` and the
  root still open.
- **Formula validation matrix** (each exit 6, message naming the offender): unknown top-level
  key; unknown `vars.<name>` key; unknown step key; unknown `[steps.gate]` key; top-level
  `type` not `workflow`; non-human gate type; duplicate step id; `needs` naming an unknown
  step; self-need; two-step and three-step cycles; step type `molecule`; priority 5; unknown
  `{{var}}`; missing required variable; `--var` for an undeclared key; a formula label starting
  with `step:`; a `--file` whose `formula` does not match the name.
- **Valid variants**: `version` integer and string; `description` absent; a step with no type
  (defaults `task`) and no priority (defaults 2); a non-required variable with a default and one
  with neither default nor `--var`; forward `needs`.
- **Pour guard**: a second pour with the same `--unique-label` is exit 4, code
  `molecule_exists`, message naming the existing root, details `existing: [{root, title, status,
  progress}]` (the `title` is the formula name); a closed root does not refuse; a root whose
  steps are all closed but still open does refuse with `done == total`; a different label does
  not refuse; no `--unique-label`, no guard; two pours of the same formula both succeed; a pour
  with *only* `--unique-label ws:k` puts `ws:k` on the root and every step, and a second pour
  with the same flag is refused.
- **Dry run**: writes no note and mints no id (`root: null`, `id: null`, `gate_id: null`);
  a dry run that the guard would refuse exits 4 `molecule_exists`; a dry run of an invalid
  formula exits 6.
- **Ids**: a pour in a store with prefix `pi-rex` produces `pi-rex-<hash>.1` …, resolving
  through the ADR 0017 splitter (`parse_id` → prefix `pi-rex`, hash, child `.1`) and
  `ids::child_id`; no second parser, asserted by a unit test on the splitter with a dotted
  `pi-rex-8qpl.1` id.
- **Type**: `create -t molecule` succeeds; `list --type molecule` returns the roots; `--type`
  help and the MCP schema enum list `molecule`; a root never appears in `ready` or `blocked`; a
  step appears in `ready` once its needs are closed and it has no pending gate; `claim` on a
  root is exit 6 naming it a molecule root; `claim` on a step succeeds; closing a root with open
  steps warns and closes.
- **`ready --mol`**: only descendants; `{molecule_id, molecule_title, total_steps, ready_steps,
  steps}`; a step id resolves to its root; a missing id is exit 3; a non-molecule is exit 6;
  limit after the restriction; label and label-any filters apply.
- **`mol current` / `mol show`**: snapshot tests pin the nested frame shape (keys and order),
  the `steps` entry shape (`issue`, `status`, `is_current`, `gate`), the issue object (digest
  plus `created_at`, no `issue_type`) and `mol show` output; one unfinished molecule with no
  `<root>`;
  none is exit 3; two is exit 6 with `candidates`; a closed molecule gives nulls; `current_step`
  prefers `in_progress` over ready; pending-gate step counts as current; `mol show` accepts a
  step id.
- **Search**: `--file` reads that file instead of searching (a name mismatch is exit 6);
  precedence across
  `RBD_FORMULA_PATH` dirs, `<store>/formulas/` and `~/.rbd/formulas/`; first hit wins; a shadowed
  file is listed with `shadowed: true` and the later one is not used; a missing dir is skipped;
  a broken file is listed with nulls and fails on pour; `RBD_FORMULA_PATH` with several dirs
  and an empty segment; the Windows separator is unit-tested through the same splitter (a pure
  function taking the separator) rather than only on Windows; a name no directory holds (and no
  `--file`) is exit 3 `not_found` with every searched directory named in the message.
- **Two-clone sync**: both clones pour the same formula, sync, both molecules exist, `validate`
  passes, `mol current` without a root is exit 6 with two candidates.
- **MCP**: `discover_tools` lists the four new tools; `mol_pour` is an ordinary write tool
  with no `confirm` field; `ready` takes `mol`; the initial `tools/list` snapshot stays under
  12,000 characters and its size is reported.
- `mise run ci`, and `mise run test-linux` before hand-off.

## Existing tests that change

- `crates/rbd-core/src/error.rs::codes_are_short_and_distinct` (and the exit-code table test) —
  the new `molecule_exists` variant joins the list.
- Any test asserting the exact `TYPES` list, the `--type` help text or the MCP `--type` enum:
  `molecule` joins it (the help is built from `TYPES`, so only a snapshot of the list itself
  needs touching).
- `crates/rbd-cli/tests/mcp_protocol.rs` — the initial `tools/list` character count (the
  budget assertion stays; the printed measurement moves), and its hidden-tool name list and
  count (33 tools today, 37 with the four new ones).
- `crates/rbd-dist/tests/notices.rs` — fails until `THIRDPARTY-NOTICES.md` is regenerated after
  the TOML crate is added.
- No golden-note change: `tests/golden/issue-note.md` pins a `task` issue with no metadata, and
  a `molecule` root's note is a new note, not a change to the canonical form. The builder adds
  a canonical-form check for a molecule root if relate's rendering of the new properties raises
  a question.

## Acceptance

1. `rbd mol pour|show|current`, `rbd ready --mol` and `rbd formula list` exist; the
   superpowers-workflow formula pours and walks end to end, with human gates on the gate steps
   resolved through `gate resolve` before the step closes; a formula name no directory holds is
   exit 3 naming the directories searched.
2. `--type molecule` is accepted everywhere a type is; `create -t molecule` works; a molecule
   root is never in `ready`, never in `blocked` and never claimable; a template root is neither
   claimable nor ready.
3. The `--unique-label` guard refuses a second unfinished molecule carrying the label, exit 4
   code `molecule_exists`, naming the existing root (title = the formula name) and its
   `{done, total}` progress; the label is put on the new molecule as if given with `--label`.
4. `mol current` JSON is bd's nested frame shape the pi-rex widget parses, with the additive
   `gate` field and the pi-rex-side gate-view change noted; `mol show` and `ready --mol` match
   the shapes above; all pinned by snapshot tests.
5. Two clones pouring concurrently both keep a valid molecule, covered by a sync test.
6. ADR 0018's `mol current` sentence is corrected and its Consequences carries the widget line,
   in the implementation change; implementation-spec, remaining-commands, PRD, README and
   CHANGELOG updated; `THIRDPARTY-NOTICES.md` regenerated;
   `mise run ci` passes.
