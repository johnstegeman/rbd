# ADR 0005: issue ids, status transitions and the step 3 JSON shapes

- Status: accepted
- Date: 2026-12-22
- Decided by: the step 3 question round (bead rbd-yk7). Details are in `docs/design/implementation-spec.md` sections 4, 5 and 8.

## Context

Step 3 adds the first real data layer: issue ids, the `Issue` note schema, and the `create`, `show`, `list`, `update`, `close` and `reopen` commands. The spec fixed the model, but left the id hash length, the status transition table, the per-command JSON shapes and several field rules open. A fixed 4-character base-36 hash (about 1.7 million values) is likely to collide across clones once a store holds a few thousand issues, and relate's `CREATE CONSTRAINT ... IS UNIQUE` does not survive a markdown rebuild from the notes (`SHOW CONSTRAINTS` is empty after deleting `.relate/`, and a duplicate then inserts), so a constraint cannot be the uniqueness mechanism.

## Decision

1. **Id hash length adapts to the issue count.** The hash is the low-order `L` characters of the lowercase base-36 SHA-256 digest (`sha2`, pure Rust, no C dependency) of title, creation time and a 16-byte random nonce: the last `L` characters of the 50-character left-padded encoding. The low-order end is uniform over all 36 values, while the leading characters of a 256-bit number are not (the first digit is only 0-6, which shrank the effective space about fivefold when the hash was taken from the front). `L` is the smallest value `>= 4` with `36^L >= 1000 * (issues + 1)`, where `issues` is the number of `Issue` nodes in the store before the create: 4 characters up to 1,678 issues, 5 up to 60,465, and so on. A local collision with an existing id still grows `L` by one, extending the hash to the left (the earlier hash is the suffix of the longer one). Uniqueness is checked and the create is written in one transaction; uniqueness is enforced in code, not by a relate constraint. Cross-clone same-id add/add is left to sync (step 6).
2. **Child ids.** `<parent>.<n>` where `n` is the largest existing child number plus one (1 when there are none), written with a `PARENT_OF` edge from parent to child. The parent must exist (exit 3); a child id over 64 characters is exit 6. Ids are validated against `^[a-z0-9][a-z0-9.-]*$` and ≤ 64 characters before any write.
3. **Status transitions.** `update --status` accepts `open`, `in_progress` or `deferred`; `closed` is exit 2 pointing at `rbd close`, and updating a closed issue is exit 4 until it is reopened. `close` sets `closed_at`, `updated_at` and `close_reason` and leaves the claim fields; closing an already closed issue is an idempotent no-op (success, `updated_at` untouched). `reopen` requires a closed issue (exit 4 otherwise) and clears `closed_at`, `close_reason`, `claimed_by` and `claimed_at`.
4. **Forward-compatible shapes.** The digest always carries `parent` (from `PARENT_OF`) and `blocked_by` (`[]` until the edges step). `create --json` returns the digest (the text form prints the id). `show` returns every property, the digest fields, an `edges` object with all seven edge types, each `{out, in}` with entries `{id, created_at, created_by, metadata}` sorted by the other end's id (empty arrays when none), and `comment_count` 0.
5. **Fields and flags.** `create` and `update` take `--design`, `--acceptance`, `--description` and `--external-ref`; `update` also takes `--type`, `--add-label`/`--remove-label`, and `--assignee ""` clears the assignee. The actor is `--actor`, then `RBD_ACTOR`, then the git user name read with the repository-routing scrub, else `unknown`; the git lookup runs only when neither `--actor` nor `RBD_ACTOR` is set. Timestamps are RFC 3339 UTC with millisecond precision and fixed width (`2026-12-22T17:52:01.123Z`).
6. **`list`.** Deterministic order: priority, then `created_at`, then id. Closed issues are excluded unless `--status` names a status or `--all` is set; filters are status, type, assignee, label, priority and limit.
7. **Newlines in a title are allowed.** Relate writes a property value containing a newline as a YAML double-quoted escape (`title: "a\nb"`) and reads it back unchanged (verified on relate 1.7.0), so the planned rejection of newlines in titles is not needed. A property named `labels` is written by relate as `labels_property`, mirroring `type_property`, and read back as `labels`.
8. **Mutations funnel through `with_store_write`.** In step 3 it is the shape only — open, one transaction, set `updated_at`, close so the checkpoint writes notes — with a TODO where the step 5 lock goes.

## Evidence

- Verified with the relate CLI on 1.7.0: a title containing a newline is written as `title: "a\nb"` and read back as `a\nb`; deleting `.relate/` empties `SHOW CONSTRAINTS` and a duplicate `Issue.name` then inserts; a `labels` property is rendered as `labels_property` and read back as `labels`.
- Round-trip property tests over hostile text (colons, hashes, quotes, `---`, leading dashes, unicode, very long text) in titles and bodies pass against a real markdown store, along with the canonical-note test (a created note is byte-identical after a later checkpoint writes).
- A distribution test over 10,000 generated ids confirms the 4-character hashes are uniform over the whole space: all 36 first characters appear (each about 278 times) and about 9,970 of the 10,000 are distinct, close to the expected 9,970 of 36^4 = 1,679,616; taking the leading characters instead gave only about 146,000 distinct 4-character prefixes over 200,000 samples.
- `rbd list` cold at 2,000 issues takes 93 ms (release build; `mise run perf-issues`), inside the 500 ms budget.

## Consequences

- The JSON contract grows: digests carry `parent` and `blocked_by`; `show` carries `edges` and `comment_count`; `create --json` returns the digest; `close` is idempotent; the exit codes for the new refusals are 2 (usage: bad enum, `--status closed`, nothing to update), 4 (conflict: closed update, non-closed reopen) and 6 (bad id, empty title, over-long child id).
- The core gains `ids` (SHA-256 generation, adaptive length, validation, child numbering), `time` (fixed-width RFC 3339 formatting), `issues` (model and operations), `git_user_name` and `with_store_write`/`with_store_read` in `store`.
- A new dependency, `sha2` (pure Rust), enters the workspace; the no-C-dependency check stays green.
- Sync (step 6) must treat a same-id add/add across clones as a data conflict; the adaptive length only makes it unlikely.
- The step 5 lock replaces the TODO in `with_store_write` without changing its callers.
