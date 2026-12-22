# Step 4: dependencies and readiness — implementation design

Status: approved in chat by the owner (bead `rbd-ejd`, molecule `rbd-mol-toe`), 2026-12-22.

The contract is already written and accepted: `docs/design/readiness.md`, ADR 0006 and
`docs/design/implementation-spec.md` sections 4 and 5. This document does not restate
those semantics. It records what the owner decided for the build, what is left to the
builder, and where the work lands.

## Intent and why

Step 4 of rbd v0.1 gives the tracker its graph: typed edges between issues, and a ready
frontier computed from them. Until now the digest has carried an empty `blocked_by`, the
full issue has returned empty edge lists, and there is no way to add, remove or list an
edge. After this step `rbd dep add|rm|list`, `rbd ready` and `rbd blocked` exist, and
every command that returns a digest fills `blocked_by` for real.

## Goals

- `dep add`, `dep rm`, `dep list`, `ready`, `blocked` as specified in the spec section 5
  and `readiness.md` sections 3 and 5.
- `show` (and `dep list`) return the real edges for all seven types (BLOCKS, WAITS_FOR,
  PARENT_OF, RELATED, DISCOVERED_FROM, GATES, ON), each `{"out": [...], "in": [...]}`
  with entries `{id, created_at, created_by, metadata}` sorted by the other end's id,
  empty arrays when there are none.
- Digest `blocked_by` is filled from query 3.4 for every command that returns a digest
  (`create`, `show`, `list`, `update`, `close`, `reopen`, `ready`, `blocked`). Digest
  `parent` comes from `PARENT_OF`.
- The whole corpus in `tests/readiness/cases.yaml` (37 readiness cases) and
  `tests/readiness/cycles.yaml` (23 `dep add` attempts, 8 whole-graph validation cases)
  passes against a real markdown store through the production code.
- `mise run ci` green on the three platforms; `perf-issues` still inside its 500 ms
  budget with `blocked_by` filled and edges in the fixture.

## Non-goals and anti-goals

- Claims (step 5), gate commands and the Gate lifecycle (step 7; this step only reads
  `GATES` edges, and tests create Gate nodes with a helper), wisp commands (step 7),
  sync validation wiring (step 6) — `find_cycles` and the single-parent check are written
  so step 6 can call them, but nothing calls them from sync yet.
- No stored readiness flag: closing and reopening change readiness by recomputation.
- Anti-goal: an implementation that computes `blocked_by` with a query per row, or that
  passes the corpus only by driving step 3 commands instead of building the graphs the
  corpus describes.

## Constraints

- Rust workspace as it stands; `relate` 1.7.0 markdown codec only; the no-C-dependency
  check stays green; `mise run lint` (fmt + clippy `-D warnings`) and `mise run ci` are
  the gates; macOS, Linux and Windows all supported (no Unix-only assumptions).
- Every operation lives in `rbd-core`; `rbd-cli` only parses arguments and formats output.
- Commits with `jj`. No new ADR: ADR 0006 and `readiness.md` already cover these
  decisions, and nothing here departs from the PRD or the spec.

## Decisions the owner made

1. **Real edges in `show` and `dep list`.** `dep list <id>` returns the same `edges`
   object as `show`, built from stored edges. Check that `parent` in the digest is read
   from `PARENT_OF` rather than from a separate property.
2. **`blocked_by` cost.** Fill it with one grouped run of query 3.4 per command for the
   whole result set, never one query per row. Extend the `perf-issues` fixture with edges
   and re-run it: cold `rbd list` at 2,000 issues must stay under 500 ms with `blocked_by`
   filled.
3. **Wisp endpoints.** `resolve_issue_id` only looks under label `Issue`, so a Wisp id
   would come back exit 3. `dep add` (and the other edge checks) must also look the id up
   under label `Wisp` and return exit 6 for it. Test with a Wisp node created by a test
   helper. Wisps are never read by readiness (D7).
4. **`dep add` check order.** Resolve both ids (exit 3) → Wisp endpoint (exit 6) → self
   edge on `related`/`discovered_from` (exit 6) → existing identical edge (no-op success,
   nothing written, `updated_at` untouched) → second parent / dotted-id parent rule
   (exit 6) → cycle (exit 6). All inside the write transaction.
5. **Closed issues.** `dep add` and `dep rm` are allowed on closed issues: they are not
   field updates, so the step 3 rule that updating a closed issue is exit 4 does not
   apply (reparenting a closed child to an epic is normal cleanup). A real add or remove
   sets `updated_at` on the source issue (the `from` argument — the note that is rewritten),
   nothing else on either issue. Tests for add and remove on closed issues.
6. **Building corpus graphs.** The test helper builds each graph with raw relate calls,
   not through the step 3 commands: the corpus uses statuses the commands cannot set
   (`blocked`), Wisp and Gate nodes, and parents on non-dotted ids. Ids are written as
   given, without id validation. The helper closes the store after building so the notes
   are canonical. The tests assert the case counts (37 readiness, 23 attempts, 8
   validation) so a reader that silently drops cases fails.
7. **YAML reader.** Strict: fails loudly on an unknown key or an unparsable line. A
   pure-Rust YAML dev-dependency is acceptable (dev-dependencies do not ship, and only
   the no-C-dependency check applies); the owner leans to that as less code to get wrong.
8. **Cycle functions.** `find_cycles` is iterative (no recursion — a 10,000-issue chain
   would overflow the stack), SCC-based, reporting the shortest cycle through the
   component's lowest id with the same tie-break as `find_cycle`, not one cycle per back
   edge (`chord_reports_the_shortest` catches that). `WAITS_FOR` is reversed into
   precedence order (awaited → waiter) both when mapping the new edge for `find_cycle`
   and when loading edges for `find_cycles`.
9. **`ready` and the queries.** `ready` has no default limit; `--limit` applies after
   ordering. The one-query form 3.3 lives in test code only as the cross-check; the
   product path is the reasons query 3.1.
10. **Scale test and documentation.** A `#[ignore]`d release scale test with its own
    `mise` task, mirroring `perf-issues`. Run it once and put the Rust timing next to
    the Python numbers in `readiness.md` section 3.6, recording any Python/Rust
    difference in section 4. Text output of the new commands is the builder's call as
    long as it mirrors `list` and is deterministic.
11. **`dep add` and `dep rm` output.** `--json` data is a small record, not a digest and
    not the edges object: `{"from": "<full id>", "type": "blocks", "to": "<full id>",
    "changed": true}`. `from` and `to` are the resolved full ids (write-mode resolution
    accepts a bare hash, so this tells the caller exactly which issues were touched).
    `changed` is false only for `dep add` of an edge that already exists (the no-op
    success); for `dep rm` it is always true, and the field is kept so both commands
    have one shape. Text form, one line: `added <from> <type> <to>`,
    `exists <from> <type> <to>` (the no-op), `removed <from> <type> <to>`.
12. **`dep list` on a Wisp.** Exit 6 with the same message as `dep add` (dependency
    commands apply to issues only), not exit 3 and not a listing. Read-mode resolution
    still looks under both labels so the message can say it is a wisp. A bare hash that
    matches both an Issue and a Wisp is ambiguous: exit 6 with the candidates named.
13. **Edge entries.** `{id, created_at, created_by, metadata}` for every edge type; for
    `GATES` and `ON`, which store no properties, `created_at`, `created_by` and
    `metadata` are null. `dep add` has no metadata flag in v0, so `metadata` is null on
    edges it writes, and `created_by` comes from the same lazy actor resolution as
    step 3.

## Builder's calls

- **Dependency for the corpus reader:** `serde_norway` 0.9 as a dev-dependency of
  `rbd-core`. Pure Rust (no C), maintained fork of `serde_yaml`, already in the local
  cargo cache, and it keeps the reader honest in `cycles.yaml` where attempts appear as
  `expect: ok` (a string) or `expect: {cycle: [...]}` / `{error: second_parent}` (a
  mapping). Deserialisation goes into typed structs with `deny_unknown_fields` so an
  unknown key fails the test.
- **Module layout in `rbd-core`:** a readiness module (reasons query 3.1, grouped
  `blocked_by` from 3.4, digest assembly, `ready` and `blocked` operations) and a deps
  module (edge reads for `show`/`dep list`, `dep_add`, `dep_remove`, `find_cycle`,
  `find_cycles`, the Wisp/Gate lookups). Exact names are the builder's.
- **Text output.** `list`, `ready` and `blocked` share the digest line `list` already
  prints: `<id> <status> p<priority> <type> <title>`. `blocked` appends ` (kind: id,
  kind: id, ...)` for the issue's reasons, in the same sorted order as the JSON.
  `dep list` prints one line per edge type that has edges, in the fixed order BLOCKS,
  WAITS_FOR, PARENT_OF, RELATED, DISCOVERED_FROM, GATES, ON: `<TYPE> out: <id>, <id>`
  and `<TYPE> in: <id>, <id>`, each side omitted when empty, ids sorted; nothing at all
  when the issue has no edges. `show`'s text form is unchanged (edges are in its JSON
  `edges` object and in `dep list`).
- **Endpoint resolution for the dep commands.** Resolve against label `Issue` and label
  `Wisp`: a Wisp is exit 6 in `dep add`, `dep rm` and `dep list` (see decisions 3 and 12);
  a node that is neither (Gate, Comment, a stub from a missing note) is not an endpoint
  and is exit 3. `dep add`/`dep rm` use the write-mode rules, `dep list` the read-mode
  rules, for both labels. The step 3 commands keep their `resolve_issue_id` behavior: an
  unknown or Wisp id there stays exit 3.
- **`parent` when a merged graph has two parents.** The digest takes the lowest id after
  sorting the inbound `PARENT_OF` edges by id — the rule `show` already uses — in every
  command that returns a digest.
- **Unknown dep type.** Anything but the five lowercase names (`blocks`, `waits_for`,
  `parent_of`, `related`, `discovered_from`) is a usage error, exit 2, as an unknown
  `--type` is on `create`.
- **Test placement:** corpus tests and the cycle-function tests in `crates/rbd-core/tests/`
  against a temporary markdown store; CLI shape and exit-code tests in
  `crates/rbd-cli/tests/`; the scale test `#[ignore]`d with a `mise` task (name is the
  builder's; `perf-ready` fits the existing `perf-issues`).
- **Documentation touch-ups:** wherever the spec or `readiness.md` states something the
  build settles (for example Rust timings or a Python/Rust difference), update it in the
  same change. In `docs/design/implementation-spec.md` section 5, the `dep` row and the
  edge-entry description must record decisions 11, 12 and 13: the `dep add`/`dep rm`
  `--json` record `{from, type, to, changed}` and the `added`/`exists`/`removed` text
  lines; `dep list` on a Wisp id being exit 6 (dependency commands apply to issues only);
  edge entries carrying null `created_at`, `created_by` and `metadata` for `GATES` and
  `ON`, and no metadata flag on `dep add` in v0.

## Acceptance

- `mise run ci` green.
- Every corpus case in both files passes on the live store and again after closing and
  deleting `.relate/`; the partition and the 3.3 cross-check hold for every case; cycle
  results equal `expect` exactly; every cycle-refused attempt is also reported by
  `find_cycles` when the edge is forced in directly (the `second_parent` refusal is
  covered by the single-parent check instead, which returns the child and all its parents
  so the `two_parents_after_merge` validation case can name them).
- Named tests for the blocked-epic cases; an ordering test for `ready`/`blocked`; scale
  test: `ready` at 2,000 issues with a few thousand edges under 500 ms warm; `perf-issues`
  re-run inside budget with edges and `blocked_by`.
- `rbd ready` after closing a blocker shows the dependent with no manual step.
- Rust timings recorded in `readiness.md` 3.6; any Python/Rust difference in section 4.
