# 0016. Issue write path: close guard, issue types, metadata

Status: accepted (design chat, 2026-12-29; bead rbd-wcly, epic rbd-3df0). Amends ADR 0005 (issue types) and the PRD data model (`metadata`).

## Context

pi-rex relies on bd refusing to close a blocked or gate-held issue, passes issue types `decision`, `spike` and `story` straight through, and records cost and review verdicts with `--set-metadata k=v` (keys such as `cost.agents.<id>.tokens.cacheRead` and `review.verdict`, the latter set on a gate id). rbd closes a blocked issue silently, accepts five types, and has no metadata writer.

## Decision

- **Close guard.** `close` refuses when the issue has an open `BLOCKS` blocker or a pending gate (any gate whose `state` is not `passed`): exit 4, `Error::Blocked`, `error.code` `blocked`, `error.details` `{"closed": [ids sorted], "refused": [{"id", "blockers": [ids], "gates": [{"id", "type", "reason"}]}]}` (the `closed` field holds ids), message `cannot close blocked issue X: blocked by [..], held by gate [..] (use --force to override)` (a clause is omitted when its list is empty). Open children warn only; `WAITS_FOR` and ancestors neither refuse nor warn. `--force` only skips the check: nothing is recorded and gates are left alone. `close` and `reopen` take several ids in one transaction under one lock and one checkpoint; the success result is `{"closed": [digests], "refused": [], "warnings": [{"id", "children": [ids]}]}` for `close` and `{"reopened": [digests], "refused": []}` for `reopen`, and the exit is 4 when any id was refused. A batch refusal joins the per-id messages with `"; "`. A reopen refusal is an exit-4 `conflict` envelope whose `refused` entries carry `error` (`{"code": "conflict", "message": ...}`) and whose details are `{"reopened": [ids sorted], "refused": [...]}`. An id that cannot be resolved fails the whole batch with nothing written; an already-closed id counts as closed for its dependents and appears in `closed` with no write. The MCP `close` tool takes `ids[]`, `reason`, `force` and `confirm`, and `force: true` requires `confirm: true` under ADR 0012. `reopen` has no guard.
- **Types.** The closed list widens to task, bug, feature, epic, chore, decision, spike, story (`molecule` is added by ADR 0018). Anything else is exit 2 (`usage`). `stats` `by_type`, `validate_store`, MCP enums, `list --type` and `export` follow.
- **Metadata.** A flat string map. Keys match `^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*$`; values are UTF-8 strings; at most 256 keys per node, keys up to 128 bytes, values up to 1,024 bytes (exit 6 beyond; a value with no `=` and setting and removing one key in the same call are exit 2). Stored as one `meta.<key>` property per key. `--set-metadata k=v` (repeatable, split on the first `=`) on `create` and `update`, `--remove-metadata k` on `update`. `show` and `export` carry a flat `metadata` object (always present, `{}` when empty) with string values. Metadata merges per property under ADR 0011's scalar rule: two clones editing different keys on one node both keep their edit with no conflict record, and a conflict record needs a true clash on one key. Gates carry metadata too: `update` with metadata flags accepts a gate id and touches metadata only; every other field on a gate id is exit 2, and a wisp id with metadata flags is exit 2 (`wisps have no metadata`). Id routing happens by shape before any issue lookup: a gate id is `gate-` followed by eight base-36 characters (ADR 0017), so a store whose prefix were `gate` could misroute an eight-character issue id.

## Evidence

bd's close guard and `--force` (cmd/bd/close.go); pi-beads close handling and `cost-tracking.ts`; pi-superpowers-plus `verdict-recording.md` and `creating-task-beads.md` (`review.verdict` on a gate id). Owner answers in the design chat. The initial MCP `tools/list` is measured by `crates/rbd-cli/tests/mcp_protocol.rs`, which asserts the 12,000-character budget and prints the count.

## Consequences

- A human, a subagent and the MCP surface can no longer close held work by accident; pi-rex's `blocked --json` preflight stays valid but is no longer the only protection.
- How a metadata removal merges against a concurrent set of the same key is decided by the existing absent-versus-present scalar rule; `docs/design/sync.md` states it (the later note clock wins; on equal clocks the present value wins; a `field` conflict record is written).
- Free-form types and nested or typed metadata values were rejected: they make `by_type`, MCP enums and per-key merge unbounded.
- An unknown issue type is a usage error (exit 2), not a validation error, matching the classification of an unknown priority.
- The initial MCP `tools/list` measures 8,940 serialized characters (8,171 before this bead), within the 12,000-character budget of ADR 0012.
- Metadata merges per property: `meta.<key>` entries are plain scalars, so two clones editing different keys on one node both keep their edit and no conflict record is raised.
- A merge never refuses on the metadata key limit: the union of two clones may exceed 256 keys and is kept; `doctor` reports it as a non-fixable `metadata` warning.
