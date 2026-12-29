# 0020. Gate types beyond human: stored, resolved by callers

Status: accepted (design chat, 2026-12-29; bead rbd-rx1a, epic rbd-3df0). Amends ADR 0013 (gates were human only).

## Context

pi-beads' `beads_gate_create` exposes `human|timer|gh:run|gh:pr`, `timeout` and `awaitId`, and validates against exactly that list. Every gate pi-rex actually creates is `--type human`. ADR 0013 chose no `gh` dependency.

## Decision

- **Store only; callers resolve.** `gate add --type human|timer|gh:run|gh:pr` (default `human`), `--timeout <duration>`, `--await-id <text>`. rbd never reads the clock for readiness and never calls `gh`. A timer or `gh:` gate holds its issue until `gate resolve`, like a human gate; an expired timeout changes nothing. `gate check` stays unbuilt and no gh dependency is added.
- **Properties.** `timeout`: a duration with units `s`, `m`, `h`, `d`, combinable (`90s`, `1h30m`), stored as typed; required on timer gates and refused (exit 2) on others. `await_id`: free text of 1 to 256 bytes with no control characters; required on `gh:` gates and refused on others. Both are set at creation and not editable. `state` stays pending or passed; `failed`, `repo` and `target` stay reserved. Gates also carry metadata (ADR 0016).
- **Readiness unchanged.** Any gate whose state is not `passed` holds.
- **Merge.** The new properties are scalars on the Gate note under the existing gate rules of ADR 0011 (the build confirms this in `docs/design/sync.md`).
- **Output.** `gate list`, `gate show`, `gate add` and `gate resolve` carry `{id, type, state, reason, timeout, await_id, blocks, created_at, checked_at, metadata}` (null when unset); MCP `gate_add` takes `type`, `timeout`, `await_id`.

## Evidence

pi-beads `GATE_TYPES` and `beads_gate_create`, `beads_create_list` (human gates only); bd `await_type`, `await_id` and `timeout` on gate issues.

## Consequences

- Readiness stays independent of time, so two clones never disagree about `ready` without a write.
- `convert-from-bd` maps typed bd gates onto these types (ADR 0021).
