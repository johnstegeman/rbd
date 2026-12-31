# 0021. `convert-from-bd` update: molecules, typed gates, metadata, types, dashed prefixes

Status: accepted (design chat, 2026-12-29; bead rbd-7w8v, epic rbd-3df0). Amends ADR 0014.

## Context

ADR 0014 skips molecules, flattens every gate to human, drops metadata and maps `decision`, `spike` and `story` to `task`. It cannot run for the pi-rex store (prefix `pi-rex`). The sibling ADRs 0016 to 0020 supply what was missing. bd mints molecule roots as `<prefix>-mol-<hash>` and protos as `<prefix>-proto-<hash>`, which are not valid rbd issue ids under a dashed prefix (ADR 0017).

## Decision

- **Ids.** Keep a bd id when it is a valid rbd Issue id for the store prefix (decided by the shared splitter). Otherwise mint a fresh id and add the label `bd-id:<old id>`, as wisps do today. A molecule root gets a new id and its steps `<newroot>.1..N` in bd's dotted order (then `created_at`, then id); edges, parents, comments and gate attachments are remapped. A re-run finds a minted node by its `bd-id:` label and skips it.
- **Cutover.** One-shot, with bd frozen before the real run. Re-runs skip existing ids and never modify them; there is no `--refresh`.
- **Molecules.** A non-template bd `molecule` issue with `mol_type` empty or `work` converts to an rbd molecule root with its parent-child descendants as steps, keeping labels (including `step:` and `ws:`), statuses and closed state. `mol_type` swarm or patrol and the infra types stay skipped and counted. Templates and protos keep the `deferred` plus `template` treatment; a template whose `issue_type` is `molecule` converts to an `epic` with `bd-type:molecule`. `mol.formula` is set only when bd carries `source_formula`.
- **Gates.** `timer` becomes a timer gate with its timeout; `gh:run` and `gh:pr` become gh gates with `await_id`; `human` stays human. Any other `await_type`, or a timer or gh gate missing its timeout or `await_id`, stays a human gate with the condition in `reason`, counted under `gates.degraded`. One bd gate on N issues is still N rbd gates; gate metadata is copied to each. A bd `timeout` converts to a whole number of seconds in the canonical `d`/`h`/`m`/`s` form, and one that is not a whole number of seconds degrades the gate to human.
- **Metadata.** bd issue metadata maps to the flat string map of ADR 0016: strings kept, numbers and booleans as their JSON text, nested objects flattened with `.`, arrays as JSON text. Keys or values that do not fit the grammar or limits are dropped and counted by key under `dropped.metadata_keys` (a note, not a problem). `metadata` leaves `dropped.fields`.
- **Types.** `decision`, `spike` and `story` become real types; `bd-type:<value>` is written only for bd types rbd still lacks (such as `milestone`), which become `task`.
- **Prefix.** Preflight accepts a dashed store prefix equal to the bd prefix and uses the shared splitter for every id check. The hash floors of ADR 0014 are unchanged.
- **Verification.** Run on a copy or a saved export of the pi-rex store only, never the real store: 381 issues, 52 gate issues, 5 open. The counts (gates created, orphans, molecules and steps, minted ids, dropped metadata keys, degraded gates) are recorded on the bead.

## Evidence

bd's `internal/types/types.go` (id prefixes, `IsTemplate`, `MolType`); pi-beads' molecule id handling and tests; the pi-rex gap analysis. Owner answers on ids and cutover.

## Consequences

- The report gains `minted`, `gates.degraded`, `dropped.metadata_keys` and molecule and step counts.
- Builds after ADRs 0016 (types, metadata), 0017 (splitter), 0018 (molecules) and 0020 (gate types).
