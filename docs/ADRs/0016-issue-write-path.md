# 0016. Issue write path: close guard, issue types, metadata

Status: accepted (design chat, 2026-12-29; bead rbd-wcly, epic rbd-3df0). Amends ADR 0005 (issue types) and the PRD data model (`metadata`).

## Context

pi-rex relies on bd refusing to close a blocked or gate-held issue, passes issue types `decision`, `spike` and `story` straight through, and records cost and review verdicts with `--set-metadata k=v` (keys such as `cost.agents.<id>.tokens.cacheRead` and `review.verdict`, the latter set on a gate id). rbd closes a blocked issue silently, accepts five types, and has no metadata writer.

## Decision

- **Close guard.** `close` refuses when the issue has an open `BLOCKS` blocker or a pending gate: exit 4, `error.code` `blocked`, `error.details` `{"blockers": [ids], "gates": [{"id","type","reason"}]}`, message `cannot close blocked issue X: blocked by [..], held by gate [..] (use --force to override)`. Open children, ancestors and `WAITS_FOR` only warn or do not matter. `--force` only skips the check: nothing is recorded and gates are left alone. `close` and `reopen` take several ids, best effort under one lock and one checkpoint; the result lists `closed` and `refused`, and the exit is 4 when any id was refused. The MCP `close` tool takes `ids[]` and `force`, and `force: true` falls under the destructive-confirm rule of ADR 0012. `reopen` has no guard.
- **Types.** The closed list widens to task, bug, feature, epic, chore, decision, spike, story (`molecule` is added by ADR 0018). Anything else is exit 2 (`usage`), as today. `stats` `by_type`, `validate_store`, MCP enums, `list --type` and `export` follow.
- **Metadata.** A flat string map. Keys match `^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*$`; values are UTF-8 strings; at most 256 keys per node, keys up to 128 bytes, values up to 1,024 bytes (exit 6 beyond). Stored as one `meta.<key>` property per key. `--set-metadata k=v` (repeatable, split on the first `=`) on `create` and `update`, `--remove-metadata k` on `update`. `show` and `export` carry a flat `metadata` object (always present, `{}` when empty) with string values. Merge per key under ADR 0011's scalar rule, so edits to different keys merge and a conflict record needs a true clash. Metadata-only updates are also allowed on a closed issue (status, `closed_at` and the close reason stay untouched), because pi-rex's cost tracking writes `cost.*` after the agent may have closed its bead; any other field on a closed issue stays a conflict (exit 4). Gates carry metadata too: `update --set-metadata` accepts a gate id and touches metadata only; every other field on a gate id is exit 2.

## Evidence

bd's close guard and `--force` (cmd/bd/close.go); pi-beads close handling and `cost-tracking.ts`; pi-superpowers-plus `verdict-recording.md` and `creating-task-beads.md` (`review.verdict` on a gate id). Owner answers in the design chat.

## Consequences

- A human, a subagent and the MCP surface can no longer close held work by accident; pi-rex's `blocked --json` preflight stays valid but is no longer the only protection.
- How a metadata removal merges against a concurrent set of the same key is decided by the existing absent-versus-present scalar rule; the build states it in `docs/design/sync.md` and flags a gap if ADR 0011 does not cover it.
- Free-form types and nested or typed metadata values were rejected: they make `by_type`, MCP enums and per-key merge unbounded.
