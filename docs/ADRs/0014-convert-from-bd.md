# 0014. `rbd convert-from-bd`: a bd to rbd conversion command

Status: accepted (owner request, 2026-12-28). Amends ADR 0013. Amended by ADR 0021 (molecules, typed gates, metadata, issue types, dashed prefixes, ids that do not fit).

## Context

ADR 0013 cut `import` from v0.1: `export` was the one-way exit and there was no bd migration. The owner now runs both bd and rbd and wants the existing bd issues, gates, dependencies, comments and memories in rbd without retyping them.

## Decision

- Add `rbd convert-from-bd`, a command that reads a bd store and creates the matching rbd records. It reads bd through `bd export --all --include-memories` (run by rbd, or a saved file via `--from`). It never modifies the bd store and runs no other bd command.
- There is still no general `import`. The command accepts bd's export format only. `rbd export` stays a one-way exit.
- bd ids are kept. bd's default hash is 3 characters, so the validation floor for an existing id drops from 4 to 3 (`label_shape_reason`: `validate_store` rule 6, `doctor`, the conversion preflight). Ids rbd mints still use at least 4 (ADR 0005 is unchanged). A bd id that fails rbd's id validation (including a different prefix from the store's) is a preflight problem; the conversion is all or nothing unless `--skip-invalid`.
- bd gates of every `await_type` become rbd human gates, with the bd condition kept in the gate's `reason`.
- bd ephemeral issues become wisps with minted ids; pinned issues get a `pinned` label; bd templates become `deferred` issues labelled `template`; molecules and infra beads are skipped and counted.
- Re-running skips existing ids and never modifies them. Gate and comment ids are derived from the bd ids so a re-run finds them.
- The mapping, report and test plan are in `docs/design/convert-from-bd.md`.

## Evidence

Owner answers on input, ids, gates, templates and re-runs; bd's `cmd/bd/export.go` and `internal/types/types.go` (export format, Issue and Dependency fields, dependency types).

## Consequences

- ADR 0013's `import` bullet is read as "no general import"; the PRD non-goal and the README sentence are reworded.
- One new command, CLI only (not an MCP tool). No new exit or error codes, no new dependency (the export is read with `serde_json`, which the workspace already uses).
- A `deferred` + `template` issue is a stopgap. If rbd gains templates, a later pass promotes issues carrying the `template` label.
- gh:pr, gh:run, timer and mail gates become human gates, so a person must resolve them; bd's automatic checks are not carried over.
- Edits made in bd after a conversion are not picked up by a re-run (no merge, by design). Converting again into a fresh store is the supported way to refresh.
- A conversion's wall time is dominated by relate's checkpoint, which writes one note per note at about 9.5 ms per note on APFS (ADR 0001). The scale probe therefore budgets 10 s for the rbd-controlled phase (a dry run over the same export) and 60 s for the whole conversion.
