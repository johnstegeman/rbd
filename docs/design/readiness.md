# Readiness, edge semantics and cycle rules

Status: accepted (ADR 0006). The semantics in section 2 were approved by the owner decision by decision; sections 3 to 5 follow from them. Everything below was run against relate 1.7.0 (relate-db Python package; markdown store, closed, `.relate/` deleted and rebuilt from the notes) with the corpus in `tests/readiness/`. bd's behaviour (read from `~/Projects/_ai/beads`, `internal/storage/sqlbuild/ready.go`, `issueops/blockedstate.go`, `issueops/cycles.go`) is the reference; differences are named.

## 1. What this replaces

The spec section 4 query had four defects, each shown failing by a corpus case:

| Defect | Case | Effect |
|---|---|---|
| `WAITS_FOR` was matched in the same direction as `BLOCKS`, but it is stored waiter to awaited | `waits_for_open` | the awaited issue was reported blocked and the waiter ready |
| only `pending` gates blocked | `gate_failed` | an issue behind a failed gate (PR closed unmerged, run failed) became ready |
| closed ancestors with an open blocker still blocked their children | `closed_ancestor_does_not_inherit` | children of a closed epic hidden |
| no rule for deferred parents | `deferred_epic_defers_subtree` | children of a deferred epic offered as ready |

The parent clause itself (blocked epic with children) was correct and is now tested (`blocked_epic_with_children`, `parent_of_parent`, `deep_hierarchy` at eleven levels).

## 2. Semantics (decisions for the owner)

**Vocabulary.** A *candidate* is an Issue with status `open`. An issue has *direct reasons* and *inherited reasons*. A candidate with no reason is **ready**; with at least one it is **blocked**. So the open issues are exactly `ready` plus `blocked`, and no issue is in both (checked for every corpus case and at 10,000 issues). `ready` is defined as the open issues minus the blocked ones.

Direct reasons (kind in brackets):

1. `[blocker]` `(b)-[:BLOCKS]->(i)` where `b` is an Issue whose status is not `closed`.
2. `[awaiting]` `(i)-[:WAITS_FOR]->(a)` where `a` is an Issue whose status is not `closed`.
3. `[gate]` `(g:Gate)-[:GATES]->(i)` where `g.state` is not `passed`.

Inherited reasons, from every ancestor `p` reached by one or more `PARENT_OF` edges:

4. `[ancestor]` `p` is not `closed` and has a direct reason of kind 1, 2 or 3.
5. `[deferred_ancestor]` `p` has status `deferred`.

| # | Decision | rbd | bd | Why |
|---|---|---|---|---|
| D1 | which statuses are candidates | `open` only. `in_progress`, `blocked`, `deferred`, `closed` are in neither set | `open` and `in_progress` | an `in_progress` issue is already claimed; ready is "what can be picked up" |
| D2 | what releases a blocker | only `closed`. `in_progress`, `deferred`, `blocked` blockers still block | same | matches bd |
| D3 | `WAITS_FOR` | a plain wait on the target, same effect as `BLOCKS`, opposite stored direction | fan-out gate over the spawner's children | the spec keeps it as a display distinction |
| D4 | gates | block until `passed`, so `pending` and `failed` both block | gate is a waits-for | a failed gate is not a pass |
| D5 | blocked ancestors | transitive, no depth cap. The ancestor must be non-closed; the statuses of issues between it and the descendant do not matter | inherited down parent-child through blocked rows; a closed row is never blocked, so a closed middle row cuts the chain | the blocked grandparent still gates the grandchild's work |
| D6 | deferred ancestors | a deferred ancestor, at any depth, keeps its open descendants out of ready, reported as `deferred_ancestor` | direct children only, and also for a future `defer_until` (rbd has no such field) | "put this epic aside" should put its subtree aside |
| D7 | wisps | never a candidate, never a blocker or awaited target. Edges touching a Wisp are not read | wisps are a second plane that does participate | wisps are local; if they blocked, two clones would disagree about ready |
| D8 | what the cycle rules cover | `BLOCKS`, `WAITS_FOR` and `PARENT_OF` together (section 5) | blocks, conditional-blocks and parent-child; waits-for excluded | in rbd `WAITS_FOR` has the same effect as `BLOCKS`, so a mutual wait is a real deadlock |
| D9 | hierarchy shape | an issue has at most one parent; an issue's dotted id must agree with its parent edge (section 5) | one parent, dotted id checked | keeps `<parent>.<n>` ids honest |
| D10 | parent blocked by its child | allowed to ask, refused as a cycle (`dep add c blocks p` where `p` is c's parent) | refused as a livelock | the child inherits the parent's blockage, so neither could ever start |
| D11 | epics | an epic is a normal issue and appears in `ready` when it has no reason | same | |

`RELATED` and `DISCOVERED_FROM` never affect readiness (`related_and_discovered_do_not_block`). An issue with status `blocked` (kept only for notes that carry it) is not a candidate.

## 3. The queries

All variables are parameter-free; ids never appear in query text. Statuses and kinds are string literals from the sets above.

**3.1 Reasons** (the single definition; `blocked` is this result grouped by issue, `ready` is the open issues absent from it):

```cypher
MATCH (b:Issue)-[:BLOCKS]->(i:Issue {status: 'open'}) WHERE b.status <> 'closed'
RETURN i.name AS issue, 'blocker' AS kind, b.name AS ref
UNION ALL
MATCH (i:Issue {status: 'open'})-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed'
RETURN i.name AS issue, 'awaiting' AS kind, a.name AS ref
UNION ALL
MATCH (g:Gate)-[:GATES]->(i:Issue {status: 'open'}) WHERE g.state <> 'passed'
RETURN i.name AS issue, 'gate' AS kind, g.name AS ref
UNION ALL
MATCH (p:Issue)-[:PARENT_OF*1..]->(i:Issue {status: 'open'})
WHERE p.status <> 'closed' AND (
        EXISTS { MATCH (b:Issue)-[:BLOCKS]->(p) WHERE b.status <> 'closed' }
     OR EXISTS { MATCH (p)-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed' }
     OR EXISTS { MATCH (g:Gate)-[:GATES]->(p) WHERE g.state <> 'passed' } )
RETURN DISTINCT i.name AS issue, 'ancestor' AS kind, p.name AS ref
UNION ALL
MATCH (p:Issue {status: 'deferred'})-[:PARENT_OF*1..]->(i:Issue {status: 'open'})
RETURN DISTINCT i.name AS issue, 'deferred_ancestor' AS kind, p.name AS ref
```

**3.2 Open issues** (the candidates): `MATCH (i:Issue {status: 'open'}) RETURN i.name`.

**3.3 Ready as one query** (the same answer, kept as the cross-check the tests assert equal to 3.1 and 3.2; the implementation may use it for `ready` if it measures faster, but must pass the partition check):

```cypher
MATCH (i:Issue {status: 'open'})
WHERE NOT EXISTS { MATCH (b:Issue)-[:BLOCKS]->(i) WHERE b.status <> 'closed' }
  AND NOT EXISTS { MATCH (i)-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed' }
  AND NOT EXISTS { MATCH (g:Gate)-[:GATES]->(i) WHERE g.state <> 'passed' }
  AND NOT EXISTS { MATCH (p:Issue)-[:PARENT_OF*1..]->(i)
                   WHERE p.status <> 'closed' AND (
                         EXISTS { MATCH (b:Issue)-[:BLOCKS]->(p) WHERE b.status <> 'closed' }
                      OR EXISTS { MATCH (p)-[:WAITS_FOR]->(a:Issue) WHERE a.status <> 'closed' }
                      OR EXISTS { MATCH (g:Gate)-[:GATES]->(p) WHERE g.state <> 'passed' } ) }
  AND NOT EXISTS { MATCH (:Issue {status: 'deferred'})-[:PARENT_OF*1..]->(i) }
RETURN i.name
```

**3.4 `blocked_by` for the digest** (direct reasons 1 to 3 only, ids only, for every non-closed issue, sorted by id and without duplicates; `[]` for a closed issue and for an issue with none). Inherited reasons appear only in `rbd blocked`:

```cypher
MATCH (b:Issue)-[:BLOCKS]->(i:Issue) WHERE i.status <> 'closed' AND b.status <> 'closed'
RETURN i.name AS issue, b.name AS ref
UNION ALL
MATCH (i:Issue)-[:WAITS_FOR]->(a:Issue) WHERE i.status <> 'closed' AND a.status <> 'closed'
RETURN i.name AS issue, a.name AS ref
UNION ALL
MATCH (g:Gate)-[:GATES]->(i:Issue) WHERE i.status <> 'closed' AND g.state <> 'passed'
RETURN i.name AS issue, g.name AS ref
```

**3.5 Output.** `rbd ready` returns digests in the `list` order (priority, `created_at`, id), `--limit` applied after ordering. `rbd blocked` returns the same digests, each with `"reasons": [{"kind": "blocker", "id": "rbd-abc1"}, ...]` sorted by (kind, id), deduplicated. The queries return unordered rows; ordering, grouping and the limit happen in `rbd-core`.

**3.6 Cost.** Synthetic graph (60% open, hierarchy of epics with eight children each, 0.4 blocks edges per issue, one gate per twenty issues), relate in memory: 2,000 issues, reasons 20 ms, one-query ready 52 ms; 10,000 issues, reasons 110 ms, one-query ready 294 to 341 ms. The reasons query is the cheaper way to get ready, so it is the recommended single code path; both fit the 1 second budget in spec section 10 at 10,000 issues. Through the `relate` crate, a release build of `rbd` at 2,000 issues and 2,500 edges in a markdown store: warm `ready` 121 ms and cold `list` with `blocked_by` 153 ms.

## 4. relate findings (1.7.0)

- Unbounded variable-length paths (`[:PARENT_OF*1..]`) work, so no depth bound is needed in the query. A `PARENT_OF` loop that arrives through a merge does not hang the query (paths do not reuse a relationship), but it returns one row per path, hence `DISTINCT` on the inherited branches; a node can then be its own ancestor in the output, which the validation sweep (section 5) reports as a cycle.
- `EXISTS { ... }` nests inside the `WHERE` of another `EXISTS { ... }` and inside an `OR`; `UNION ALL` works with `DISTINCT` per branch.
- A relationship type alternation cannot reverse direction, so `BLOCKS` (blocker to blocked) and `WAITS_FOR` (waiter to awaited) cannot share one pattern; each has its own clause. This is the fix for the first defect in section 1.
- `status` is present on every Issue (step 3 always writes it); a missing property would make `p.status <> 'closed'` null and silently drop the row, so validation must treat an Issue note without `status` as invalid.
- Markdown store: all 37 cases give the same answer in a markdown-mode store after `close()`, and after deleting `.relate/` so the store is rebuilt from the notes alone (what happens after a git merge). The rebuild works because the vault carries the committed `ontology.yaml` that `rbd init` writes (ADR 0007), and the corpus helper writes that same product file. Edges are wikilinks in the source note (`BLOCKS:`, `PARENT_OF:`, `GATES:` lists; a relationship with properties is written as `- created_by: ...` / `target: "[[Issue/e]]"`).
- Map-form links need a vault declaration: a note whose relationship list holds only property-carrying (map-form) entries fails to load unless some file in the vault declares that relationship type with a bare wikilink or the vault's committed `ontology.yaml` declares it (`relate-codec-markdown-1.7.0/src/load.rs`, `reject_undeclared_map_links`: `'BLOCKS' holds map-form link entries but no file declares the relationship type with a bare wikilink; declare it or use a bare link`). Every rbd edge write carries `created_at`/`created_by`, so `create --parent` and every `dep add` produce that shape; the learned vocabulary lives in the gitignored `.relate/` sidecar, so a fresh clone or a deleted sidecar had none and the store failed to open. ADR 0007 has `rbd init` commit `ontology.yaml` at the vault root declaring the labels and every relationship type, which is why the rebuild works.
- Read-only open needs an existing sidecar: relate's read-only open of a markdown store requires `.relate/` to be present (`storage error: read-only open requires a root database …`). A fresh clone of the `rbd-data` branch has none, since the sidecar is gitignored, so until something opens the store writable once — a write command, or the rebuild from notes the corpus tests do — the read-only commands (`list`, `show`, `ready`, `blocked`, `dep list`) fail. ADR 0007's committed `ontology.yaml` fixes the vocabulary, not this: the corpus rebuild check deletes `.relate/` and opens the store writable once before it reads. Parked as a limitation for the step 5/6 lock, sync and doctor work.
- Through the `relate` crate the Rust tests repeat the corpus with the same results as the Python runs above; no query behaved differently. Both files run on the live store and again after deleting `.relate/` and rebuilding the sidecar from the notes: all 37 cases in `cases.yaml` match their expected `ready` and `blocked` (with reasons), the ready/blocked partition and the 3.3 cross-check, and all 23 `dep add` attempts and 8 validation cases in `cycles.yaml` match their expectations, with every cycle-refused attempt also reported by the validation sweep when the edge is forced in. The readiness corpus runs through the nine tests in `crates/rbd-core/tests/readiness_corpus.rs` and the cycle corpus through the two in `crates/rbd-core/tests/deps_corpus.rs`.

## 5. Cycle rules

**Which graph.** Orient every scheduling edge as "first must be finished or unblocked before second":

| Stored edge | Precedence edge |
|---|---|
| `(a)-[:BLOCKS]->(b)` | a before b |
| `(w)-[:WAITS_FOR]->(x)` | x before w |
| `(p)-[:PARENT_OF]->(c)` | p before c |

The union of these edges over durable Issues must be acyclic. `RELATED`, `DISCOVERED_FROM`, `GATES` and `ON` are never in it, and edges touching a Wisp are not read. Including `PARENT_OF` is what catches the inheritance deadlock: a child that blocks its parent inherits the parent's blockage, so neither can start (D10).

**On `dep add <from> <type> <to>`** (`type` one of `blocks`, `waits_for`, `parent_of`, `related`, `discovered_from`; the edge is stored from `from` to `to`). Inside the write transaction (`with_store_write`, so the check and the write see the same graph):

1. A missing endpoint is exit 3. A Wisp endpoint is exit 6 (durable data never references a wisp; wisp edges belong to the wisp commands). `related` or `discovered_from` from an issue to itself is exit 6.
2. Re-adding an existing edge of the same type between the same pair is a no-op success (nothing written, `updated_at` untouched).
3. `parent_of` checks the dotted-id rule first: if `to` has a dotted id, `from` must be its immediate dotted parent, otherwise exit 6 (a dotted child's parent is fixed by its id; this message wins when both rules apply). Then the single-parent rule: if `to` already has a different parent, exit 6 with message `<to> already has parent <p>`.
4. For `blocks`, `waits_for`, `parent_of`: take the precedence edge `(u, v)`. It closes a cycle exactly when `v` reaches `u` in the existing graph. Search breadth-first from `v`, visiting neighbours in ascending id order, first discovery wins, so the reported cycle is the shortest and ties are deterministic. A self edge is the cycle `[u]`.
5. A cycle is exit 6 (`validation`), message `dependency cycle: u -> v -> ... -> u` (ASCII arrows, ids in precedence order starting at `u`, `u` repeated at the end). Nothing is written.

**On `dep rm`.** The existence check runs first: a missing edge is exit 3, even on a dotted-id child. Removing an existing `parent_of` edge onto a dotted-id issue is exit 6 only when `from` is the dotted parent the id depends on (for `e.1.1` that is `e.1`, the id up to its last `.`): the id would no longer match its parent. Removing any other `parent_of` edge onto a dotted-id issue is allowed, so a merge's wrong second parent can be repaired. Everything else is removed.

**Where the check lives.** One pure function in `rbd-core` over an edge list: `find_cycle(edges, new_edge) -> Option<Vec<Id>>` for `dep add`, and `find_cycles(edges) -> Vec<Vec<Id>>` for validation. The edge list comes from three plain queries (`MATCH (a:Issue)-[:BLOCKS]->(b:Issue) RETURN a.name, b.name`, and the same for `WAITS_FOR` and `PARENT_OF`), so the algorithm does not depend on Cypher path semantics. `tests/readiness/oracle/run_cycles.py` is the reference implementation of both, and `cycles.yaml` is the corpus.

**Sync validation** (step 6) calls `find_cycles` after the post-merge checkpoint, which is also where merges that bypass `dep add` (two clones each adding an edge that closes a cycle only together, or a `PARENT_OF` loop) are caught. It reports one cycle per strongly connected component of more than one node (or with a self loop): the shortest cycle through the component's lowest id, with the same tie-break. It also reports an issue with more than one parent (case `two_parents_after_merge`). Neither is repaired automatically: a cycle is exit 6 from `sync` naming the ids, and `ready`/`blocked` keep working on such a graph (section 4).

## 6. Corpus

- `tests/readiness/cases.yaml`: 37 graphs, each with the expected `ready` set and the expected `blocked` map with reasons. Covers diamond, chain, closed/in-progress/deferred/blocked-status blockers, `WAITS_FOR` (open, closed, direction), gates (pending, failed, passed, mixed), blocked and unblocked epics, parent of parent, two blocked ancestors, closed ancestors (top and middle), deferred epics, wisps, eleven-level hierarchy, related/discovered edges.
- `tests/readiness/cycles.yaml`: 23 `dep add` attempts and 8 whole-graph validation cases.
- Rust tests (step 4) parse both files, build each graph in a temporary markdown store, run the production `ready`, `blocked`, `dep add` and validation code, and assert: the expected sets; ready plus blocked equal the open issues with no overlap; the one-query form 3.3 equals the reasons form; the same answer after closing the store and again after deleting `.relate/`. Cycle results must equal `expect` exactly, and every refused attempt must also be reported by the validation sweep when the edge is forced in.
- `tests/readiness/oracle/`: the Python scripts used to verify this document (not product code, not CI).

## 7. Edits made in implementation-spec.md

- Section 4: replace the readiness block with a pointer to this document and the queries in 3.1 to 3.3; add `blocked_by` as 3.4.
- Section 4 relationship table: `GATES` row says "not ready while the gate is not passed"; `PARENT_OF` row adds "a deferred or blocked ancestor holds its descendants back".
- Section 5: `ready`/`blocked` rows point at 3.5 (reasons shape); the `dep` row lists the types, the exit codes in section 5 above, idempotent re-add, single parent, and the cycle message.
- Section 5 digest: `blocked_by` is defined by 3.4 (direct reasons only).
- Section 10: the readiness bullet points at the corpus.
- ADR 0006 records D1 to D11. All of the above is applied.
