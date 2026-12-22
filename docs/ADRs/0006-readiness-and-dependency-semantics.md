# ADR 0006: readiness, edge semantics and cycle rules

- Status: accepted
- Date: 2026-12-22
- Decided by: the owner, one decision at a time in chat (bead rbd-jh3). The full definition, queries and corpus are in `docs/design/readiness.md` and `tests/readiness/`.

## Context

Step 4 adds `dep add/rm/list`, `ready` and `blocked`. The spec's single readiness query had four defects: `WAITS_FOR` was matched in the `BLOCKS` direction although it is stored waiter to awaited, a `failed` gate released its issue, a closed ancestor with an open blocker still blocked its children, and a deferred ancestor had no rule. bd's behaviour (read from its source) was the reference, and rbd departs from it where noted.

## Decision

1. **Ready set.** A candidate is an Issue with status `open`. `in_progress`, `blocked`, `deferred` and `closed` issues are in neither `ready` nor `blocked` (bd also treats `in_progress` as ready work).
2. **Partition.** An open issue is blocked when it has at least one reason, otherwise ready, so the open issues are exactly `ready` plus `blocked`. `ready` is computed as the open issues minus the blocked ones, from one reasons query.
3. **Direct reasons.** A `BLOCKS` edge from an Issue that is not `closed`; a `WAITS_FOR` edge to an Issue that is not `closed`; a `GATES` edge from a Gate whose state is not `passed` (so `failed` still blocks). Only `closed` releases a blocker: `in_progress`, `deferred` and `blocked` blockers still block (as in bd).
4. **Inherited reasons.** Through `PARENT_OF`, at any depth: an ancestor that is not `closed` and has a direct reason blocks every descendant, whatever the statuses of the issues in between (bd stops at a closed middle issue); a closed ancestor blocks nothing. An ancestor with status `deferred` keeps its whole open subtree out of ready (bd: direct children only).
5. **Wisps** are never candidates, never blockers or awaited issues, and edges touching them are not read, so every clone computes the same ready set.
6. **Cycle rules.** `BLOCKS`, `WAITS_FOR` and `PARENT_OF` together must be acyclic, oriented as precedence edges (blocker before blocked, awaited before waiter, parent before child). bd leaves `WAITS_FOR` out; in rbd it has the same effect as `BLOCKS`, so a mutual wait is a deadlock. `dep add` refuses an edge that closes a loop with exit 6 and a message naming the shortest cycle (`dependency cycle: a -> b -> a`, breadth-first, neighbours in ascending id order); sync validation reports loops that arrive through a merge, one per strongly connected component. The check is one pure function over an edge list, so it does not depend on Cypher path semantics.
7. **One parent.** An issue has at most one parent; a second `parent_of` onto it is exit 6, and a merge that produces two parents is reported by sync validation.
8. **Dotted ids stay honest.** `parent_of` onto an issue with a dotted id must come from its immediate dotted parent, and removing the parent edge of a dotted-id issue is exit 6.
9. **No depth bound** in the query: unbounded variable-length paths work in relate 1.7.0 and terminate on a looped hierarchy, with `DISTINCT` removing duplicate paths.

## Evidence

- 37 readiness cases (`tests/readiness/cases.yaml`) and 31 cycle cases (`cycles.yaml`) pass against relate 1.7.0 in memory and on a markdown store closed, then reopened with `.relate/` deleted so it is rebuilt from the notes. The old spec query fails four of them.
- The queries printed in `readiness.md` were extracted from the document and re-run over the corpus with the same result.
- A synthetic graph at 10,000 issues: reasons query about 110 ms, one-query ready about 300 to 340 ms. The partition holds there too.
- The verification used the Python package; the Rust tests must run the same corpus, and any difference is recorded in `readiness.md` section 4.

## Consequences

- Digests carry `blocked_by` (direct reasons only); `rbd blocked` adds `reasons` with kinds `blocker`, `awaiting`, `gate`, `ancestor`, `deferred_ancestor`.
- `dep add` runs its checks inside the write transaction so the cycle check and the write see the same graph.
- Step 6 sync validation reuses the cycle function and the single-parent check, after the post-merge checkpoint.
- Implementation-spec sections 4, 5, 10 and 11 are updated to match.

## Amendment (2026-12-22, ADR 0008)

Decision 8's second half — removing the parent edge of a dotted-id issue is exit 6 — is narrowed by ADR 0008: `dep rm <from> parent_of <to>` is refused only when `from` is the dotted parent the id depends on, so a merge's wrong second parent on a dotted-id issue can be removed. The decision text above is unchanged.
