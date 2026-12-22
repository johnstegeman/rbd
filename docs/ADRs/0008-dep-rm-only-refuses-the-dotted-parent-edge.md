# ADR 0008: `dep rm` refuses only the dotted parent edge a dotted id depends on

- Status: accepted
- Date: 2026-12-22
- Decided by: the owner, after the step 4 whole-branch review (bead rbd-ejd). Narrows ADR 0006 item 8.

## Context

A dotted id fixes its parent: `e.1.1` names `e.1` as its parent, and ADR 0006 item 8 kept that honest by refusing to remove the `parent_of` edge of a dotted-id issue at all.

That refusal is too wide. A merge of two clones can leave a dotted-id issue with two `PARENT_OF` parents: the one its id names (`e.1`) and another one (`x`) that one clone added, or that arrived with a merge. Sync validation reports the two parents (`find_two_parents`, `readiness.md` section 5), and the repair is to remove the wrong edge. Under the old rule `dep rm x parent_of e.1.1` was refused as well, so the only way out was editing notes by hand.

## Decision

`dep rm <from> parent_of <to>` is refused with exit 6 (message `issue {to} has a dotted id; its parent edge cannot be removed`) only when `to` has a dotted id and `from` is that id's dotted parent — for `to = e.1.1`, `e.1`, the id up to its last `.`. That is the edge the id depends on, and removing it would leave the id disagreeing with its parent.

Removing any other `parent_of` edge onto a dotted-id issue is allowed, so a merge's wrong second parent can be repaired with `dep rm`. Everything else about `dep rm` is unchanged: the type check is exit 2, endpoints resolve in write mode (a Wisp endpoint is exit 6, an unknown id exit 3), the missing-edge check is exit 3 and runs before the dotted-id rule, a real removal moves `updated_at` on `from` only, and closed issues are allowed.

## Evidence

- `crates/rbd-core/tests/deps.rs` `removing_the_wrong_parent_of_a_dotted_child_succeeds`: `e.1` has parents `e` and `x`; `dep_remove(conn, "x", "parent_of", "e.1", now)` returns `changed: true` and leaves `e` as the only parent, and `dep_remove(conn, "e", "parent_of", "e.1", now)` is then exit 6 with the message above.
- The same file's `a_dotted_id_child_must_come_from_its_immediate_dotted_parent` still pins the refused case for the dotted parent and the exit-3 ordering for a missing edge from a non-parent.

## Consequences

- `docs/design/readiness.md` section 5 (`**On dep rm.**`) and the `dep` row of `docs/design/implementation-spec.md` section 5 state the narrowed rule.
- ADR 0006 item 8's second half is narrowed by this ADR; its first half (`dep add` onto a dotted id must come from the immediate dotted parent) is unchanged, and its decision text is not edited.
- `rbd dep rm` can now repair a two-parent merge on a dotted-id issue without hand-editing notes.
