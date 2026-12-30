# 0018. Molecules and formulas

Status: accepted (design chat, 2026-12-29; bead rbd-h5g0, epic rbd-3df0). Amends ADR 0013 (formulas and molecules were cut from v0.1). ADR 0022 adds `--exclude-molecule-steps` to `list` and `ready`. Amended by ADR 0020.

## Context

The pi-rex superpowers workflow is a formula (`superpowers-workflow.formula.toml`: 12 steps, `needs` edges, three human-gated steps). `mol current` is how an agent learns which phase it is in, and pi-beads' pour guard lists `--type molecule --label ws:<key>`. pi-beads scrapes `bd mol pour --dry-run` text to map step keys to ids and stamps `step:<key>` labels afterwards. Its guard is per workspace, not per formula, so one store may hold one molecule of the same formula per workspace.

## Decision

- **Formula files.** bd-compatible TOML, strict subset: `formula`, `description`, `version`, `type`; `[vars.<name>]` with `description`, `required`, `default`; `[[steps]]` with `id`, `title`, `description`, `type`, `priority`, `labels`, `needs`; `[steps.gate]` with `type` (`human|timer|gh:run|gh:pr`), `timeout` and `await_id` under ADR 0020's rules. Any other key is exit 6 naming the key. `{{var}}` is substituted in titles and descriptions; unknown variables are exit 6.
- **Search order.** `mol pour --file <path>`; directories in `RBD_FORMULA_PATH` (`:`, or `;` on Windows); `<store>/formulas/`; `~/.rbd/formulas/`. Files are `<name>.formula.toml`; the first hit by name wins; `rbd formula list` shows every hit with its source and a `shadowed` flag. There is no checkout-local directory: the store sits beside the worktrees.
- **Model.** A molecule root is an Issue of type `molecule`. Each step is a child Issue with a dotted id (`<root>.1`, `.2` in formula order, so the number is the workflow order) and a `step:<key>` label; `needs` becomes `BLOCKS` edges; a gated step gets a human Gate whose metadata records the step key. Root and steps carry metadata `mol.formula` and `mol.formula_version`. The root is a container: never in `ready`, never claimable, closed explicitly. There is no `is_template` field (converted templates stay `deferred` plus the `template` label; rows carry labels).
- **Pour.** `rbd mol pour <name> [--file p] --var k=v... --label l... [--unique-label l] [--dry-run] [--json]`, one lock, one transaction, one checkpoint. Required variables, defaults and undeclared variables as above (exit 6). `--label` is applied to the root and every step. `--unique-label l` refuses with exit 4 (`molecule_exists`, details `existing: [{root, title, status, progress}]`) when an unfinished molecule carrying `l` exists; without the flag there is no guard. `--dry-run` writes nothing and returns the same shape with null ids. `--json` returns `{root, formula, steps: [{key, id, title, gate_id}]}`.
- **Reads, with bd's field names.** `ready --mol <root-or-step>` is the normal ready rules restricted to descendants: `{molecule_id, molecule_title, total_steps, ready_steps, steps}`. `mol current [<root>]` returns a one-element array of frames in bd's `MoleculeProgress` shape, `{molecule_id, molecule_title, current_step, next_step, steps, completed, total}`: `current_step` and `next_step` are issue rows (the ADR 0015 digest plus `created_at`), and `steps` is `[{issue, status, is_current}]` in dotted order with `status` one of `done`, `current`, `ready`, `blocked`, `pending` and `is_current` true only for the `in_progress` step. Each `steps` entry also carries an additive `gate: {id, state}` or null, because rbd keeps gates as Gate nodes and not as step issues. Current is the `in_progress` step with the lowest number, else the lowest-numbered ready step (a pending-gate step counts as current); next is the lowest-numbered non-closed step that becomes ready once current closes; both are null when finished. Where a field shape here differs from bd's, the shape the pi-rex parsers read wins, unless matching it would need a gate step. `mol show <root>` returns `{root, steps: [{row, needs, gate}], progress}` in dotted order. `formula list` lists search hits.
- **Out of scope:** wisp molecules, squash, promote, `mol list`/`gc`, loops and conditions.
- **MCP.** `mol_pour`, `mol_show`, `mol_current`, `formula_list`, loaded on demand and not in the always-loaded set; `ready` gains a `mol` parameter.

## Evidence

pi-beads `index.ts` (pour guard, `molKeyToId`, resume point, `fmtMolReady`); the superpowers formula; the molecule widget parsers; bd's `cmd/bd/formula.go` search paths and `mol` field names. Owner answers in the design chat. At 2,000 issues (release build, macOS arm64) `rbd mol pour` of the 12-step superpowers formula measures about 0.5 s (476–509 ms over three runs, 494 ms on a rerun), so the pour budget is 1 s — a write, one per workflow run, linear in notes written, about 30 ms per note at 2,000 issues — while the reads `rbd mol current` and `rbd mol show` stay under the 500 ms read budget.

## Consequences

- pi-beads' dry-run scraping and label stamping can be deleted; that is pi-rex-side work.
- Two clones pouring concurrently both keep their molecules (different ids); `--unique-label` guards one store only, and the documentation says so.
- Depends on ADR 0015 (labels on rows) and ADR 0016 (the `molecule` type, close guard, metadata).
- pi-rex's molecule widget needs one change: its gate-waiting view scans steps for `issue_type === "gate"`, which rbd does not emit; it reads the `gate` field on each step instead.
- The initial MCP `tools/list` measures 9,129 serialized characters (8,940 before this bead), within the 12,000-character budget of ADR 0012.
