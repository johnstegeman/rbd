# Issue write path: close guard, issue types, metadata

Bead `rbd-wcly`, epic `rbd-3df0` (pi-rex adoption). The decisions are the owner's,
settled in the design chat of 2026-12-29 and recorded in `docs/ADRs/0016-issue-write-path.md`
and the DESIGN RULINGS comment on the bead. Details the owner did not rule on are marked
**(builder call)**. The owner's answers at the spec review of 2026-12-29 are under "Owner's
answers"; nothing in this document is open to the builder to decide against them.

## Intent and why

pi-rex (packages/pi-beads, packages/pi-superpowers-plus) is moving its work off bd onto rbd.
Three gaps in `~/rbd-gaps.md` all touch what an issue write may do or hold, and none of them
can be absorbed on the pi-rex side.

- **R7 Close guard.** `rbd close` on a blocked issue or one held by a pending gate succeeds
  today (exit 0). bd refuses and names its blockers, offering `--force`
  (`cannot close blocked issue: X is blocked by [Y Z] (use --force to override)`), and
  pi-beads' close handling is built around that refusal. pi-rex can preflight with
  `blocked --json`, but the invariant belongs to the store: a human at the shell, a subagent
  and the MCP surface all bypass a preflight.
- **R11 Issue types.** rbd accepts `task`, `bug`, `feature`, `epic` and `chore` only. The
  beads skill documents `task|bug|feature|chore|epic|decision|spike|story` and pi-rex passes
  the caller's type straight through, so `decision`, `spike` and `story` are rejected.
- **R12 Metadata.** pi-beads' cost tracking writes `cost.*` keys with `bd update
  --set-metadata k=v`, and pi-superpowers-plus records `review.verdict` on a **gate** id.
  rbd has no writer, and `show --json` and `export` carry no metadata even though the PRD
  data model lists `metadata` on the node.

## Baseline

The listing surface built for `rbd-3vyx` in this worktree is the baseline and does not
change: digest rows (`list`, `ready`, `blocked`) keep their exact shape and carry no
metadata. Metadata appears in `show`, on gate rows and in `export` only.

## Goals

1. `close` refuses an issue with an open `BLOCKS` blocker or a pending gate, naming them,
   with `--force` to override; `close` and `reopen` take several ids; the MCP `close` tool
   matches. Each readiness refusal reason has a test.
2. The accepted issue types widen to `task`, `bug`, `feature`, `epic`, `chore`, `decision`,
   `spike`, `story`, end to end: `create`, `update`, `list --type`, wisps, `export`,
   validation, `stats by_type`, sync, and the MCP enum.
3. `create` and `update` accept `--set-metadata k=v` (repeatable); `update` accepts
   `--remove-metadata k` (repeatable); `show` and `export` carry a flat `metadata` object;
   gates carry metadata too. Concurrent metadata edits from two clones merge per key with a
   conflict record only on a true clash.
4. ADR 0016 records the measured MCP `tools/list` size; the spec, README, CHANGELOG and MCP
   tool descriptions are updated; `mise run ci` passes.

## Non-goals

- Molecules and formulas (bead `rbd-h5g0`, ADR 0018) — including the `molecule` type, which
  joins the enum as a one-line change in `issues::TYPES`.
- `convert-from-bd` changes (bead `rbd-7w8v`, ADR 0021). The observation that `bd-type:`
  labels can now become real types is a comment on the bead, not a code change.
- Metadata in digest rows (`list`, `ready`, `blocked`).
- Metadata on wisps; metadata on edges, comments or memories.
- The other gate types (`timer`, `gh:run`, `gh:pr`, ADR 0020) and `gate check`.
- Any change to `stats by_type`'s shape beyond the wider enum.

## Anti-goals

- A close that silently closes a held issue for one caller (CLI text, CLI JSON, MCP) while
  another refuses it.
- An order-dependent batch: `close B A` and `close A B` must reach the same result.
- A metadata key spliced into Cypher text. Keys are caller input.
- A merge that refuses to merge because two clones' metadata union exceeds the key limit.
- A write that loses a caller's other metadata keys, or a `update` that silently ignores a
  flag it does not support on a gate id.

## Constraints

- `show`, `create` and `export` JSON are documented contracts (`docs/design/implementation-spec.md`
  section 5, MCP results). The spec rows move with the code.
- MCP schemas count against ADR 0012's 12,000-character initial `tools/list` budget; the size
  is asserted in `crates/rbd-cli/tests/mcp_protocol.rs` and must be re-measured and recorded.
- Every write is one transaction under the exclusive store lock (`with_store_write`,
  ADR 0009). The guard check and the write are in the same lock, and for a multi-id close in
  the same transaction.
- Rust workspace, edition 2021; all logic in `rbd-core`, argument parsing and text output in
  `rbd-cli`, a thin mirror in `rbd-mcp`. Tests via `mise run ci`.
- `docs/design/sync.md` states the metadata merge rules; the ADR carries the consequences.

## Decided (owner's rulings, ADR 0016)

### Close guard

`close` refuses an issue that has an open `BLOCKS` blocker or a pending gate. Refusal is
exit 4 with `error.code` `blocked`; the message names the blockers and gates
(`cannot close blocked issue X: blocked by [Y Z], held by gate [G] (use --force to override)`).
An issue with open children closes and carries a warnings mention of the open children, as
bd does. Ancestors and `WAITS_FOR` neither refuse nor warn. `--force` only skips the check:
nothing is recorded, gates are left untouched, and the close reason is the caller's own.

`close` and `reopen` accept several ids, best effort, inside one writer lock and one
checkpoint. The result lists `closed[]` and `refused[]`, and the exit is 4 when any id was
refused, 0 when none was. `reopen` has no guard.

The MCP `close` tool takes `ids[]` and `force`; `force: true` falls under the destructive
rule of ADR 0012 (`confirm: true`, as `wisp gc --force` already requires).

### Types

The enum widens to `task`, `bug`, `feature`, `epic`, `chore`, `decision`, `spike`, `story`.
The list is defined once (`issues::TYPES`) and `rbd-h5g0` adds `molecule` there. `stats`
`by_type`, `validate_store`, the MCP enums, `list --type`, wisps and `export` all follow.
Unknown types are exit 2 (`Error::Usage`), as today and as the spec's `create` row already
says; ADR 0016's "stays exit 6" sentence is corrected to say exit 2 (owner's answer,
2026-12-29).

Wisps accept the widened types; wisps do **not** accept metadata. `wisp create` and
`wisp update` refuse the metadata flags with exit 2 and a clear message, and the MCP wisp
paths do the same.

### Metadata

A flat string map on an `Issue` or a `Gate` node. Keys match
`^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*$` — dotted and mixed case, because pi-rex writes
`cost.agents.<id>.tokens.cacheRead` and `review.verdict`. Values are UTF-8 strings. Limits:
at most 256 keys per node, key at most 128 bytes, value at most 1,024 bytes; exceeding any
of them is exit 6. Stored as one property per key, named `meta.<key>`.

`--set-metadata k=v` is repeatable and splits on the **first** `=`; an empty value is
allowed; set and remove of the same key in one call is exit 2. `--set-metadata` is on
`create` and `update`; `--remove-metadata k` (repeatable) is on `update` only. Removing an
absent key is a no-op success. Limits count bytes, not characters.

`show` and `export` emit a **flat** object with the dotted keys exactly as written
(`{"cost.total": "0.12"}`), always present, `{}` when empty, values always strings.

`update --set-metadata` / `--remove-metadata` accepts a gate id and touches metadata only;
any other field on a gate id is a usage error, exit 2. Gate rows carry metadata too (see
Builder call 6).

**Merge (ADR 0011).** Metadata merges per key under the existing scalar rule (2.1): the
decision of whether a side changed is per property, so two clones editing different keys on
one issue both keep their edit with no conflict record; a conflict record is appended only
when both sides changed the same key. Removal against a concurrent set of the same key is
rule 2: the side with the later note `updated_at` wins; on equal clocks the present value
beats absent (null is smallest by byte order), and a conflict record is appended in either
case. `docs/design/sync.md` gains that sentence and the per-property confirmation.

A merge does not enforce the 256-key limit: the union of two clones may exceed it and is
kept. `validate_store` / `doctor` report an over-limit node as a **warning**, never a failure
and never a refusal to merge.

### Wisps

Wisps accept the eight types. Wisps have no metadata: a metadata flag on a wisp path is
exit 2.

### Gates and metadata

A gate carries metadata in the same storage, with the same key rules, limits and merge.

## Builder calls

Each of these is a choice the rulings did not settle. Any of them can be overridden.

1. **One unguarded core close, one guarded public one.** Today's `close_issue` body in
   `crates/rbd-core/src/issues.rs` becomes `close_issue_unchecked(conn, id, reason, now)`
   (the write only, no check, `pub` so `rbd-core`'s own integration tests can call it). The
   guarded entry points are `close_issue(conn, id, reason, force, now)` and
   `close_issues(conn, ids, reason, force, now)`; both run the check and the write inside the
   caller's write transaction, so the guard and the write share the lock and the checkpoint.
   The guard is not a second lock and not a separate read transaction.

   Internal callers must use the unchecked path and no others. Re-checked against this
   tree: **nothing internal closes an issue through `close_issue` today** —
   `convert-from-bd` writes notes directly (`convert/plan.rs`), `resolve_gate` only flips the
   gate's own state (`gates.rs`), the sync merge writes notes through the driver
   (`driver.rs`), and wisp close is `close_wisp` (`wisps.rs`), a separate function that stays
   unguarded. So the split is what keeps those four paths unguarded by construction, and
   a core test pins that `close_issue_unchecked` closes an issue with an open blocker and a
   pending gate. The CLI (`main.rs`) and the MCP (`tools/write.rs`) call the guarded one.

2. **The guard's query is its own, not the readiness one.** The readiness reasons query
   (`readiness.rs`) applies to `status = 'open'` issues only; the close guard must refuse an
   `in_progress` or `deferred` issue too. The guard reads, for the id in question:
   direct open `BLOCKS` blockers (`(b:Issue)-[:BLOCKS]->(i) WHERE b.status <> 'closed'`,
   sorted by id) and pending gates (`(g:Gate)-[:GATES]->(i) WHERE g.state <> 'passed'`,
   sorted by id, each `{id, type, reason}` where `type` is the gate's `type` property and
   `reason` its `reason`, null when unset). `WAITS_FOR`, ancestors and children are not
   consulted; open children produce a warnings entry in the result.

3. **A batch is evaluated against its end state, in `BLOCKS` order.** A blocker that is
   itself being closed in the same call counts as closed, so `close B A` and `close A B`
   where A blocks B reach the same answer. The batch is processed in topological order over
   the `BLOCKS` edges among the ids in the batch (the graph is acyclic: `dep add` refuses a
   cycle), which computes exactly the fixed point: an id closes unless it has an open blocker
   outside the batch, a blocker in the batch that was itself refused, or a pending gate.
   Rebasing on the end state rather than the starting state is the rule; the topological pass
   is how it is computed.

4. **The exit-4 envelope, one shape for one id and for many.**
   `error.code` `blocked`, exit 4, carried by a new `Error::Blocked` variant in
   `error.rs` (with `details`, the way `Detailed` already carries them) so the code string
   stays distinct from `conflict`, and:
   `details = {"closed": [ids closed by this call, sorted], "refused": [{"id": ..., "blockers": [ids], "gates": [{"id", "type", "reason"}]}]}`
   with `refused` in argument order. `closed` lists what did close even when something was
   refused, so a caller never has to re-read to learn what happened. A single-id refusal is
   the same shape with one entry in `refused`. The text form prints one line per refused id,
   the message naming the blockers and gates. The MCP `close` result returns the same object
   on success and the same `details` in the error envelope on refusal.
   The success result is `{"closed": [Digest, ...], "refused": [], "warnings": [{"id": "...", "children": [ids]}]}`
   (one shape for one id and for many; `closed` in the order the ids were closed, `warnings`
   one entry per closed issue with open children). This changes `close --json`'s data from
   the bare digest it is today, which is the cost of the multi-id result; `reopen` gets the
   same two lists (`closed` becomes `reopened`) for symmetry. Note the two `closed` lists are
   different kinds of thing: `details.closed` in the exit-4 envelope is a list of **ids** (what
   closed, so a refused caller need not re-read), while the success result's `closed` is a
   list of **digests**. The `close --json` shape change is a changed-behaviour entry in
   `CHANGELOG.md`.

5. **Metadata is written and read through Cypher parameters, never spliced.**
   Write: build a `BTreeMap<String, Value>` in Rust keyed `meta.<key>` (keys validated
   against the regex first, so a dot is the only punctuation and no backtick can occur) and
   run `MATCH (i:Issue {name: $id}) SET i += $props, i.updated_at = $updated_at` with the map
   as a `Value::Map` parameter — the pattern `driver.rs` already uses (`SET n += $props`).
   Remove: the same map with the key mapped to `Value::Null`; relate 1.7.0 routes `SET n +=
   $map` per key through `set_property_node` → `set_prop_core`, where a null value removes
   the key from the property map (checked in the vendored source). Read: `RETURN
   properties(i)` (as `wisps.rs` and `driver.rs` do) and pick the `meta.` prefix into a
   `BTreeMap<String, String>`, dropping the prefix; the resulting map serializes flat. No
   Cypher text ever contains a caller's key.

6. **Where a gate's metadata is shown.** There is no `gate show` command in the CLI (only
   `gate add`, `gate list`, `gate resolve`), and `show <gate-id>` does not resolve a gate id
   today. The builder call is: the `Gate` struct (`gates.rs`) gains `metadata`, so `gate add`,
   `gate list` and `gate resolve` (CLI text and JSON, and the MCP gate tools) carry it, and
   `show` keeps refusing a gate id as it does now. If the owner wants a real `gate show`
   instead, that is a new command and belongs in its own bead.

7. **`show` grows `metadata` after `labels`** in `FullIssue`, always present (`{}` when
   empty), and `export`'s issue and gate lines gain a flat `metadata` object in the same
   position relative to `labels`. Digest rows are untouched.

8. **`stats by_type` lists only types that occur.** The current query groups the `Issue`
   nodes by type and reports what it finds; that stays. Zero rows for the eight known types
   would change every `stats` output and snapshot while telling a reader nothing that
   "absent" does not, and `stats` reports the store's contents, not its schema. The wider
   enum needs no change to the query at all.

9. **Over-limit metadata is a `doctor` warning.** A new check (`metadata`, not fixable)
   warns when a node carries more than 256 `meta.` keys, and `validate_store` leaves such a
   node exactly as it is. This is the only place the limit is reported after a merge.

10. **The type enum stays in `issues::TYPES`** and every other surface derives from it: the
    `check_type` message joins it, `list --type` parses against it, the MCP argument schemas
    are built from it rather than from a second literal list, and `validate_store` accepts
    what `TYPES` accepts. `convert/mapping.rs::map_type` reads `TYPES` today, so widening it
    would silently change convert-from-bd (a bd `decision` would become a real `decision`
    instead of `task` plus a `bd-type:decision` label) and break its tests. This bead does
    not change convert behaviour (owner's ruling), so `mapping.rs` freezes its own list of
    the original five (`BD_KEPT_TYPES`) and `map_type` reads that list: convert output and
    its tests stay byte-for-byte. That `bd-type:` labels could now become real types is a
    comment on the bead for `rbd-7w8v`.

11. **CLI flags are clap-level `Vec<String>`** (`--set-metadata k=v` repeatable,
    `--remove-metadata k` repeatable), parsed in `rbd-cli` into `Vec<(String, String)>` /
    `Vec<String>` handed to `rbd-core`, which validates keys, values and limits. `create`
    takes `--set-metadata` (owner's ruling, 2026-12-29) and no `--remove-metadata`.

12. **`update` on a gate id returns the gate row.** For a gate id, `update --set-metadata` /
    `--remove-metadata` returns the gate row the way `gate list` serializes it (now with
    `metadata`), and the text form prints `updated <gate-id>`. MCP `update` accepts a gate id
    the same way and returns the same row. An issue id still returns the digest.

13. **A batch fails whole on an id it cannot resolve; only the guard refuses per id.** In one
    transaction all ids are resolved first (a read): a malformed id (exit 6) or a missing one
    (exit 3) fails the whole call with nothing written, as it does today. Then the close guard
    is evaluated per id over the resolved set; a refused id lands in `refused[]` and the rest
    close. A `refused[]` entry is `{"id", "blockers", "gates"}` for a close-guard refusal and
    `{"id", "error": {"code", "message"}}` for any other per-id refusal (`reopen` of an issue
    that is not closed is `{"id", "error": {"code": "conflict", "message": "issue X is not
    closed"}}`). Exit 4 when any id is in `refused`, 0 otherwise. MCP `reopen` takes `ids[]`
    and returns the same shape. An id in the batch that is already closed counts as closed for
    the blocker evaluation and appears in `closed` (as its unchanged digest) with no write and
    no `warnings` entry.

14. **MCP metadata arguments are a map and a list.** `create` and `update` take
    `set_metadata: object` (string → string); `update` also takes `remove_metadata: array of
    strings`. That is the smallest schema of the options (`["k=v"]` would need parsing on the
    host side and a second `=` grammar in two front ends) and keeps `deny_unknown_fields`. The
    CLI keeps the `k=v` flag spelling with its split-at-the-first-`=` rule.

15. **Which metadata failures are exit 2 and which exit 6.** A `--set-metadata` value with no
    `=` is exit 2 (the flag's grammar), and so is setting and removing the same key in one
    call (owner's ruling). A key that fails the regex, an oversized key or value, and the
    256-key limit are exit 6, the same family the limits are ruled into.

16. **What "wisps refuse metadata" is, given there is no `wisp update`.** `wisp create` and
    the MCP `wisp_create` take no metadata argument at all, so an unknown flag or field is
    already a usage error (exit 2). `rbd update <wisp-id> --set-metadata …` (and the MCP
    `update` with a wisp id) refuses with exit 2 and the message `wisps have no metadata`
    instead of today's not-found path. No new wisp command is added.

17. **An over-limit node stays repairable.** The 256-key limit is refused (exit 6) only when
    the call would leave the node above 256 keys **and** increases the node's key count. A call
    that removes one key and adds one on a 256-key node is allowed (the count does not grow);
    removing a key and overwriting an existing key are always allowed. A node a merge pushed
    to 300 keys can therefore be brought back under the limit with `--remove-metadata`.

18. **A metadata call that changes nothing writes nothing.** If after applying the call's set
    and remove lists the node's metadata map is unchanged (removing a key that is absent,
    setting a key to the value it already holds), no write happens: `updated_at` does not
    move, the note is not rewritten, and the note bytes are identical. This follows the
    store's existing no-op rule (closing a closed issue leaves `updated_at` untouched) and
    keeps a no-op from causing a merge.

## Owner's answers (spec review, 2026-12-29)

1. **Unknown issue type stays exit 2** (`Error::Usage`, as today); the ADR 0016 sentence is
   corrected to say exit 2.
2. **Gate metadata is on Gate rows** (`gate add`, `gate list`, `gate resolve`, the MCP gate
   tools). No `gate show` command; `show` keeps refusing gate ids (Builder call 6 stands).

## Tests

- **Close guard matrix** (new `crates/rbd-core/tests/close_guard.rs` and
  `crates/rbd-cli/tests/close_guard.rs`): open blocker refuses (exit 4, `code` `blocked`,
  message names the blocker, details carry `blockers`); pending gate refuses (details carry
  `gates` with id, type, reason); open children warn only and close succeeds; `WAITS_FOR` and
  open ancestors do not refuse; `--force` closes and leaves the gate pending and records
  nothing; an already closed issue is still an idempotent no-op; a multi-id close where one
  id is refused lists the ones that closed in `closed` and the refusal in `refused`, exit 4;
  a multi-id close where all close is exit 0; order independence (`close B A` and
  `close A B`); a refused blocker leaves its dependent refused; `close_issue_unchecked`
  closes a blocked, gated issue; `reopen` takes several ids and is unguarded; a missing or
  malformed id in a batch fails the whole call with nothing written (exit 3 / 6), and `reopen`
  of an issue that is not closed is a per-id `refused` entry with `error.code` `conflict`;
  an id in the batch that is already closed counts as closed for its dependents' evaluation
  and appears in `closed` with no write and no warning.
- **MCP**: `close` takes `ids[]`; `force: true` without `confirm: true` is refused;
  the result and the failure details match the CLI's shape.
- **Types**: each of the eight accepted by `create`, `update`, `list --type`, wisp create,
  `validate_store`, `stats by_type` and `export`; an unknown type rejected with the code
  exit 2 (`Error::Usage`); MCP schemas list the eight.
- **Metadata**: set/remove/round trip; a key **is truly absent** after the markdown round
  trip (`properties(i)` has no `meta.` key, `show --json`'s `metadata` has no key, the note
  text contains no trace of it), and stays absent after a merge; `--set-metadata` splits at
  the first `=` (a value containing `=`); an empty value is allowed; set and remove of the
  same key in one call is exit 2; removing an absent key is a no-op; limits counted in bytes
  (a multi-byte value over 1,024 bytes is refused, under it accepted); 256 keys accepted,
  257 refused (exit 6); a gate id with `--set-metadata` works and every other field on a gate
  id is exit 2; `gate add`/`gate list`/`gate resolve` carry metadata; `show` and `export`
  carry a flat object with dotted keys and `{}` when empty; `create --set-metadata` works
  and `create --remove-metadata` is a usage error; `rbd update <wisp-id> --set-metadata k=v` is
  exit 2 with `wisps have no metadata`, and the MCP `update` with a wisp id is the same; a key
  that fails the regex and a value with no `=` are exit 6 and exit 2 respectively; a set of a
  new key on a node already holding 256 keys is exit 6 while `--remove-metadata` on that node
  is allowed (an over-limit node merged by sync is repairable); on a 256-key node
  `--remove-metadata a --set-metadata b=1` is allowed (count does not increase); a call that
  changes nothing (removing an absent key, setting a key to its current value) writes nothing
  — `updated_at` unchanged and the note bytes byte-identical.
- **Two-clone sync**: a dotted, mixed-case key on a **gate** id set in one clone and synced
  survives the markdown round trip unchanged on the other; two clones editing different keys
  on one issue both survive with no conflict record; removal against a concurrent set of the
  same key with later clocks (later clock wins) and with equal clocks (present value wins),
  each with a `field` conflict record; a union over 256 keys merges and `doctor` warns.
- **Doctor**: the `metadata` check warns over 256 keys and is not fixable.
- **MCP size**: `tools/list` re-measured after `ids[]`, `force`, the wider enum and the
  metadata parameters, and the number recorded in ADR 0016 and the README.

## Existing tests that change

- `crates/rbd-cli/tests/mcp_protocol.rs` — the `tools/list` size assertion and any schema
  snapshot listing the type enum or the `close` arguments.
- Every test asserting a whole `show --json` object or `export` line (`crates/rbd-cli/tests/`
  and `crates/rbd-core/tests/`) gains `"metadata": {}` (or a populated object).
- `crates/rbd-core/tests/readiness_corpus.rs:380`, `deps.rs:112,149`,
  `crates/rbd-cli/tests/prime.rs:147`, `stats.rs:139` and any other test that closes an
  issue which is blocked or gated must call `close_issue_unchecked`; the rest keep calling
  the guarded one.
- `crates/rbd-core/tests/canonical_form.rs` and `tests/golden/issue-note.md` only if a
  metadata-free note's bytes change (they should not).
- `crates/rbd-core/src/convert/mapping.rs` tests and `crates/rbd-core/tests/convert.rs`:
  unchanged output, because `map_type` reads the frozen `BD_KEPT_TYPES`; one new unit test
  pins that a bd `decision` still maps to `task` plus `bd-type:decision` after `TYPES` widened.

## Docs to update

- `docs/ADRs/0016-issue-write-path.md`: the measured MCP `tools/list` size, the
  exit-code sentence (unknown type is exit 2), the merge-never-refuses consequence and the
  per-property merge sentence.
- `docs/design/implementation-spec.md`: the `create`, `update`, `close`/`reopen`, `show`,
  `gate` and `export` rows; the error-code table if `blocked` is a new code.
- `docs/design/sync.md`: metadata is a per-key scalar; the removal-vs-concurrent-set outcome
  with later and equal clocks; the union may exceed 256 keys and only `doctor` warns.
- `README.md`: the close guard and `--force`, the wider types, `--set-metadata`, the new
  MCP `tools/list` number.
- `CHANGELOG.md`: one entry, with the changed `close --json` data shape (a bare digest becomes
  `{"closed": [...], "refused": [...], "warnings": [...]}`) listed as changed behaviour.
- MCP tool summaries and parameter descriptions for `close`, `create`, `update`.
