# 0019. `rbd stale` and `rbd lint`

Status: accepted (design chat, 2026-12-29; bead rbd-wg15, epic rbd-3df0). Amends ADR 0013 (`stale` and `lint` were cut from v0.1).

## Context

pi-beads calls `bd stale --json -n 50 [-d days] [-s status]` to surface abandoned in-progress work and `bd lint [ids] --json [--type t]` to find task issues without acceptance criteria. The only rbd alternatives are one `show` per issue or a full export. `doctor --stale-days` checks claims, not issues.

## Decision

- **`rbd stale [--days/-d N] [--status/-s S] [--limit/-n N] [--label ..] [--label-any ..]`.** Defaults: 30 days, limit 50; `--days` below 1 is exit 2. An issue is stale when `updated_at` is at least N days old (boundary inclusive). Default statuses: open, in_progress, blocked; `deferred` only with `--status deferred`; closed issues, wisps and gates never. Order: oldest first, then id. Rows are the ADR 0015 digest plus `days_stale`. `--json` data: `{days, status, limit, total, issues}` (`total` counts matches before the limit). Always exit 0; read-only under the shared lock.
- **`rbd lint [ids...] [--status S] [--type T]`.** With ids, lints exactly those (an unknown id is exit 3). Without ids, lints open issues by default (`--status all` for every status). Wisps and gates are never linted. Findings are data, exit 0 either way. Default rule: a non-empty `acceptance` section is required on task, bug, feature, epic, story, spike and decision; chore and molecule have none. `config.yaml` adds required sections per type with flat keys `lint_sections_<type>: <description|design|acceptance|notes list>`, additive only (never relaxing the built-ins); unknown names or types are exit 6. `--json` data uses bd's field names: `{total, issues, checked, results: [{id, title, type, missing, warnings}]}`.
- **MCP.** Both are read-only tools behind `discover_tools`, not in the always-loaded set.

## Evidence

bd's `cmd/bd/stale.go` and `lint.go`; pi-beads `beads_stale`, `beads_lint` and `fmtLint`.

## Consequences

- No new exit codes. Lint exit 0 means a CI gate reads the counts instead of the status; a flag could add a failing exit later.
- Depends on ADR 0015 (digest row, label filters).
