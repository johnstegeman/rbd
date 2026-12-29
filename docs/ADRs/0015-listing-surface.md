# 0015. Listing surface: label filters, labels and `updated_at` on rows, wisps in `list` and `ready`

Status: accepted (design chat, 2026-12-29; bead rbd-3vyx, epic rbd-3df0). Amends the digest contract in `docs/design/implementation-spec.md` section 5. Extended by ADR 0022 (`--exclude-molecule-steps` on `list` and `ready`).

## Context

pi-rex (packages/pi-beads) calls bd with repeatable `--label`, `--label-any` and `--include-ephemeral`, reads `labels` from list rows, and needs `updated_at` to find stale work. rbd 0.2.0 has a single non-repeatable `--label` on `list`, none on `ready`, digest rows without `labels` or `updated_at`, and wisps visible only through `wisp list`.

## Decision

- **One row shape.** `list`, `ready` and `blocked` rows are the digest plus `labels` (sorted array, `[]` when none) and `updated_at` (stored 24-character UTC millis format). Body sections stay out of rows. Wisp rows, when requested, add `wisp: true`; issue rows omit the field.
- **Label filters on `list` and `ready`** (and the matching MCP parameters). `--label X` is repeatable and means all (AND); a comma inside one value is AND shorthand. `--label-any X` is repeatable, a comma inside a value splits it, and means at least one (OR). Both together: all of `--label` and any of `--label-any`. Matching is exact and case-sensitive. An empty label (including after splitting) is exit 2. Filters combine with `--status` and `--type` by AND; no match is an empty list, exit 0.
- **Wisps.** `--include-wisps` on `list` and `ready` (MCP `include_wisps`) merges wisps into the same listing and sort order. `--include-ephemeral` is a hidden alias so pi-beads can pass bd's spelling through. Wisp rows have no parent and an empty `blocked_by`; label, status and type filters apply to them. The default output is unchanged. `blocked`, `stats` and `export` do not get the flag.
- `where --help`, the spec and the README document that `claim` refuses an unknown actor while other writes accept it.

## Evidence

bd's `--include-ephemeral` (cmd/bd/list.go, ready.go) merges the wisp plane into the same listing and keeps it off by default. pi-beads' list, ready and digest code (packages/pi-beads/src/index.ts). `docs/design/readiness.md`.

## Consequences

- The digest is a documented JSON contract, so the row grows in one place and a snapshot test pins list, ready and blocked.
- MCP tool schemas grow: with `label`, `label_any` and `include_wisps` added to `list` and `ready`, the initial `tools/list` measures 8,171 characters (7,101 before), within the 12,000-character budget of ADR 0012 (`crates/rbd-cli/tests/mcp_protocol.rs` asserts the budget and prints the count).
- `export` has carried `--include-wisps` since v0.1 (v0.1 scope, ADR 0013; `docs/design/remaining-commands.md` section 8), so the Decision's `export` clause records the status quo and this change adds no flag to `export`.
- `rbd stale` (ADR 0019) reuses this row.
