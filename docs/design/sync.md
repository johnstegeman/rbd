# Sync, merge driver and validation

Status: design for step 6 (bead rbd-lab), decided with the owner. Implementation bead: rbd-oi4. Supersedes spec sections 6 and 7 where they differ (ADR 0011); amends ADR 0002 (decisions 2 and 3).

## 1. What was measured

All on relate 1.7.0 (Python binding, markdown vault) and git 2.43.

| Experiment | Result |
|---|---|
| Plain close after a note was hand-edited to non-canonical form | Nothing rewritten (ADR 0002 scenario C). |
| Explicit checkpoint (`Database::checkpoint`, the Python `flush`) on the same vault | Rewrites the note to canonical form. Only the explicit one always writes. |
| Explicit checkpoint on a vault whose note links to a missing note | Writes a note for the missing target: `Issue/missing.md` containing only `type` and `name`. The stub then looks like a real note, so a validation that looks for "nodes with no note file" no longer finds it. **Order matters: delete stubs first, checkpoint second.** The spec and ADR 0002 had it the other way round. |
| Round trip of one note (write non-canonical file into a temp vault with the ontology, open, explicit checkpoint, read it back) | Exactly relate's canonical form, links to missing targets kept, about 7 ms. |
| CRLF note | Frontmatter parses; the body keeps `\r\n` inside an otherwise LF note. Mixed output. |
| git, both sides changed a note | Driver runs with `%O` `%A` `%B` `%P`; working directory is the worktree root. |
| git, both sides added the same path | Driver runs with an **empty** `%O`. |
| git, one side changed a note | Driver is not called. |
| git, modify on one side and delete on the other | Driver is not called. git stops with `CONFLICT (modify/delete)` and leaves the modified file in the tree. |
| git, driver exits non-zero | The path is left unmerged (`UU`) with `%A` exactly as the driver left it, no markers if the driver did not touch it. |
| git, same file edited on both sides when it has no driver (`ontology.yaml`) | Text conflict markers. |
| git, one side deletes `foo.md` and adds a similar `bar.md`, the other edits `foo.md` | Default `git merge` calls it a rename and merges `foo`'s edit into `bar.md` (mixed identities, conflict markers). `merge.renames=false` and `-X no-renames` did **not** prevent it here; `-X rename-threshold=100%` did (modify/delete on `foo.md`, clean add of `bar.md`). |

## 2. Merge rules (replaces spec section 6)

The base (`%O`) is required. Without it a field changed on one side only cannot be told from a field changed on both, and per-field last-write-wins would resurrect stale values (A edits the title, B edits the status; B's note is newer, so "newest wins per field" would drop A's title). Add/add arrives with an empty base and is handled in 2.4.

Notation: for a property `p`, `o`, `a`, `b` are the base, ours (`%A`) and theirs (`%B`) values, absent = null. The side's clock is the note-level `updated_at` of that side's note (missing = empty string, the oldest).

### 2.1 Scalars and groups

1. `a == b`: that value. `a == o`: `b`. `b == o`: `a`.
2. Both changed: the value from the side with the later `updated_at`; equal clocks: the larger value by byte order of its canonical text (null is smallest). A conflict record is appended.
3. **Groups** are decided as one unit, so a merge never produces a combination no command can produce:
   - status group: `status`, `closed_at`, `close_reason` (Issue); `state`, `checked_at` (Gate). The group is taken from the side chosen by rule 2 applied to `status` / `state`.
   - claim group: `claimed_by`, `claimed_at` (2.2).
   A group is compared whole: rule 1 applies to the group first (equal on both sides, or changed on one side only); otherwise rule 2 picks the side for the whole group — the later note clock, and on equal clocks the larger group order with the deciding key first.
   A Gate's `type`, `timeout` and `await_id` are plain scalars under rules 5 and 7, the status group stays `state`/`checked_at`; after an id collision, or a merge where both sides changed the fields, a merged gate can hold a combination `gate add` would have refused (for example `type: human` with a `timeout`); it still holds and resolves, and the `id_collision` record names both originals.
4. `updated_at` is the clock of the merge and is never a conflict: result is `max(a, b)`.
5. Everything else on every label is a plain scalar: Issue `title`, `priority`, `type`, `assignee`, `created_at`... except the immutable ones below. Body sections (`description`, `design`, `acceptance`, `notes`) and Memory text follow rule 2 per section.
6. Immutable properties (`name`, `created_at`, `created_by`, the label): equal on both sides except in an add/add (2.4).
7. Unknown properties (written by a newer rbd) follow rule 2.

`meta.<key>` properties are plain scalars under rule 5 and rule 7: the comparison is per property, so two clones editing different keys on the same issue both keep their edit and no conflict record is raised; removal on one side against a changed value on the other is rule 2 (the later note clock wins, and on equal clocks the present value beats absent because null is smallest), with a conflict record. A merge never enforces the 256-key limit: the union of two clones may exceed it and is kept; `doctor` reports it as a warning.

### 2.2 Claim group (owner decision: claim beats release)

A side has a *new claim* when its `claimed_at` is non-null and differs from the base's.

| Situation | Result |
|---|---|
| Neither side changed the claim | base |
| One side changed it (new claim, or release) | that side |
| Both new claims | the earlier `claimed_at`; equal: the smaller `claimed_by`. The loser is recorded (`claim`). |
| One side new claim, the other released | the new claim (record `claim_over_release`) |

After the group and the status group are chosen, normalise: a claim with status `open` becomes `in_progress`; `in_progress` with no claim becomes `open`. Every other combination is left (`closed` and `deferred` keep a claim, as commands already allow). Close versus claim is plain last-write on `status`.

### 2.3 Relationship lists, labels

Entries are keyed by `(relationship type, target)`. An entry is in the result unless it is in the base and missing on either side: removal by either side wins over a concurrent property change of the same entry. Entries new on either side are kept. For an entry on both sides with different properties the scalar rule applies per property using each side's note clock; `created_at` and `created_by` of an edge are immutable. The Issue `labels` list uses the same set rule. Unknown relationship types follow the same rule. The driver does **not** check that a target note exists: a driver sees one file, and a plain one-sided merge never calls it, so dangling links are removed by validation (section 4), which also covers the driver's output. (This amends ADR 0002 decision 3.)

### 2.4 Same path added on both sides (owner decision: merge, keep both originals)

An empty base with both sides non-empty. If both have the same `created_at` and `created_by` it is the same note created twice (a repeated sync of the same change): merge by the normal rules. Otherwise it is an id collision: merge by the normal rules with an empty base, identity properties (`name`, `created_at`, `created_by`, label) from the side with the earlier `created_at` (tie: larger `created_by`), and append an `id_collision` record containing **both original notes in full**. `doctor` lists these so a person can re-create the loser under a new id. **Memory notes** (key chosen by the user; they carry only `name`, `updated_at` and the text, no `created_at` or `created_by`) never take this path: the same key on both sides is the same memory by intent, so an add/add of a Memory is the ordinary scalar rule (2.1) on the text and `updated_at`, with the losing text kept in the `field` record's `lost`. The same holds for any note without `created_at`.

### 2.5 Delete versus modify, both deleted

Not the driver's: git never calls it. Sync resolves them after the merge (section 3): modified-on-one-side wins, the file is kept, a `delete_modify` record is written. Both deleted: deleted (git does this itself).

### 2.6 Output, and how the driver stays canonical

The driver **reuses relate for parse and render** rather than carrying a YAML parser and a writer of its own:

1. Each of `%O` (when non-empty), `%A`, `%B` is copied into a throwaway temp vault (the embedded `DATA_ONTOLOGY`, the same body-property configuration as the store, the note at its `%P` path), opened with relate, and read back through Cypher: the node's properties and its outgoing relationships with their properties. Relate already tolerates what rbd notes contain, and exactly the codec the store uses does the parsing.
2. The merge of 2.1 to 2.4 runs on those in-memory maps.
3. The result is created in a fresh temp vault by Cypher (targets of edges as property-less nodes), explicitly checkpointed, and the bytes of the one note it wrote are copied over `%A`. Relate's explicit checkpoint is what writes the canonical form, so a relate upgrade that changes the rendering changes the driver with it, and the step 1 canonical-form test (extended to a driver-produced vault) is the alarm. Measured: about 7 ms for one round trip, so expect tens of milliseconds per merged note, and only notes changed on both sides pay it.
4. The driver never touches `%A` on failure and exits 6 on any parse or merge failure (unparseable note, conflict markers, unknown label directory). git then leaves the path unmerged and sync stops, naming the file.

Fallback if the round trip proves too slow or fragile in the thin slice: a hand-written renderer pinned by the golden note and a differential test against relate. Do not start there.

## 3. Sync state machine (replaces spec section 7 steps)

Commands run in `data/` (a git work tree of the project remote, branch `rbd-data`). Commits use `-c user.name=<actor> -c user.email=rbd@localhost -c commit.gpgsign=false -c core.hooksPath=<data>/.git/rbd-no-hooks -c core.autocrlf=false -c core.safecrlf=false`; the hook path sits inside `.git/`, which no checkout can create, so no hook runs; the repository-local config keeps `core.autocrlf=false` (written by init, re-asserted by `sync` and `doctor`). Merge: `git merge --no-commit -X rename-threshold=100% <remote>/rbd-data`.

The exclusive `.rbd/lock` is held in phases so a slow network never makes readers time out:

| Phase | Lock | Steps |
|---|---|---|
| A | exclusive | Re-assert driver registration and config (below). If a merge is in progress (`MERGE_HEAD` exists) jump to C, before opening the store: an unmerged note with conflict markers cannot be parsed. Open and close the store (all notes checkpointed). `git add -A` and commit any change as `rbd: <actor> <timestamp>`. |
| B | none | `git fetch <remote> rbd-data`. Missing remote branch: push the local branch, done. Unreachable: exit 7 (`remote_unavailable`, retryable); local commit from A stays. |
| C | exclusive | If the tree is dirty (a command ran while the lock was free), `git add -A` and commit it as `rbd: <actor> <timestamp>`. If remote tip is already an ancestor of HEAD, skip to D. Otherwise merge with `--no-commit`. Resolve what git leaves unmerged: modify/delete keeps the modified side (`git add`, record `delete_modify`); `ontology.yaml` per 3.2; any other unmerged path (driver exit 6, markers in a note from a non-rbd client): a note that now parses and has no conflict markers is staged (`git add`) and the merge continues; one that still does not parse stops here with exit 6, naming the file, leaving git's state alone (the next sync resumes here). Normalise changed notes to LF (3.3). Open the store writable, run validation (section 4), then **explicit checkpoint**, then `git add -A` and complete the merge commit (`rbd: merge <actor> <timestamp>`), or a plain commit when only fixes exist. Close. |
| D | none | `git push`. Rejected because the remote moved: repeat B to D once. Rejected again: exit 4 with `remote moved twice; run sync again`. Unreachable: exit 7. If HEAD is already pushed, nothing. |

Summary printed last: notes added, changed, removed, merged with conflicts, validation fixes, pushed or not. `--json` carries the same counts.

### 3.1 Failure modes

| Failure | What happens |
|---|---|
| Push rejected | Section above: one retry of B to D, then exit 4. |
| Fetch or push cannot reach the remote | exit 7, retryable, local work committed and intact. |
| Merge leaves unmerged paths | exit 6 naming them; git state untouched; rerun resumes at C. |
| The data index holds a symbolic link (mode 120000) | exit 6 naming the link; rbd never reads or writes through a link and leaves git's state alone. |
| Validation finds something it cannot fix (bad id) | reported, sync completes, exit 0 with warnings. |
| Dirty `data/` at start | Phase A commits it (all non-ignored changes are rbd's own writes). |
| Crash between phases | Everything is in git state: a commit not yet pushed is pushed next time (D always pushes when ahead); `MERGE_HEAD` resumes C; nothing else is held across processes. |
| Second clone syncing at the same moment | Phase D rejection and one retry. |
| Remote branch has a different root commit (stores created before ADR 0007) | merge refuses unrelated histories: exit 6 with the explanation; no migration in v0.1. |

### 3.2 `ontology.yaml` (owner decision: rbd owns it, versioned header)

The file's first line is `# rbd-ontology: <n>` (n = the vocabulary version this binary writes; one-time change to the init constant and root hash). Sync settles it itself, never through git's text merge: after the merge, whatever git left for the file is discarded and the version in the remote tip and in HEAD are compared with the binary's n. Remote or local n greater than the binary's: exit 6, "upgrade rbd". Lower: the binary's file is written and committed. Equal: nothing. `doctor` writes the file into a store that lacks it (the pre-ADR-0007 stores) and commits it.

### 3.2.1 Future format changes (no `rbd migrate` in v0.1)

The `# rbd-ontology: <n>` header is the data-format version of the branch. A change that has to rewrite existing notes (a renamed property, a changed relationship layout) bumps `<n>` and ships its migration inside `sync` and `doctor --fix`: the new binary rewrites the affected notes in the same commit that updates the header, and an older binary meeting the higher `<n>` refuses with exit 6 and "upgrade rbd" (3.2). The local `config.yaml` `schema_version` covers only the local layout (newer than the binary is exit 6, as in spec section 3), and `.relate/` is a rebuildable cache that never needs migrating. A separate `rbd migrate` command is added only when the first migration exists; this is the shape bd's `bd migrate schema` has, without a shared database to protect.

### 3.3 Notes from other clients

A CRLF note from a Windows client is rewritten to LF before relate opens it (measured: relate leaves `\r\n` inside the body). A conflict-marker note makes relate refuse the open; sync exit 6 names the file and line. `.gitattributes` (`*.md merge=rbd -text eol=lf`) stops git itself from converting notes in rbd's clones.

## 4. Validation (replaces the spec list; `doctor` runs the same code, read-only unless `--fix`)

Run in one write transaction **before** the explicit checkpoint. Every fix appends to `conflicts.jsonl` and the summary.

1. **Stubs:** delete every node with no note file in its label directory, with its edges (ADR 0002 decision 4).
2. **Durable to Wisp edges:** delete (a link to `Wisp/..` is a stub by 1 as well).
3. **Cycles** over BLOCKS, WAITS_FOR and PARENT_OF in precedence orientation (`find_cycles`): in each cycle drop the edge with the latest `created_at` (tie: larger edge key `from|TYPE|to`, taken in the **stored** edge direction with the relationship label as written, not the precedence orientation), never a PARENT_OF edge onto a dotted-id child from its dotted parent; repeat until acyclic. Record `cycle_fixed`.
4. **Two parents** (`find_two_parents`): keep the dotted-id parent if the child's id says so, otherwise the edge with the earliest `created_at` (tie: smaller parent id); drop the rest. Record `two_parents_fixed`.
5. **Claim consistency:** the normalisation of 2.2 (`claimed_by` with status `open`, `in_progress` with no claim).
6. **Ids:** a note whose name breaks the id rule is reported (`bad_id`) and left alone, **except** the case-only collision handled in 4.1.

### 4.1 Case-only collisions (decided in the step 6 build check)

Measured on relate 1.7.0 (Linux, both `Issue/aa.md` and `Issue/AA.md` on disk): relate does not refuse; it loads them as one node and an explicit checkpoint writes `AA.md` and deletes `aa.md`, silently losing one of the two notes. On macOS and Windows the checkout has already collapsed the pair into one file. So the collision must be settled before the store is opened, in git's index, which behaves the same on all three platforms: after the merge (and in phase A) list the tracked paths of the commit, group by lowercase, and for every group with more than one path keep the all-lowercase path (the valid id), `git rm --cached` the others (and delete the file where the file system kept it), and append a `bad_id` record whose `detail` holds the dropped note's full text read from the git object. A group with no lowercase member is reported and left alone. Every clone applies the same rule to the same tree, so they converge on the lowercase note.

Owner decision: 3 and 4 fix deterministically. Both clones compute the same result from the same merged graph, so concurrent fixes converge: both drop the same edge, and removal by either side wins (2.3).

## 5. Git traps and setup

- **Single-side changes bypass the driver.** Validation after every merge is the safety net; it must run whether or not the driver was called.
- **Renames:** merge with `-X rename-threshold=100%`; the config options did not work. A plain `git pull` in `data/` outside rbd can still mis-pair a deleted and a new issue; `doctor` warns that merging belongs to `rbd sync`.
- **Driver registration** is per-clone git config, not on the branch: `init` writes it, `sync` and `doctor` re-assert it every run (it is two `git config` calls), so a moved or upgraded binary heals itself. `.gitattributes` and `ontology.yaml` come with the branch.
- **Command line:** `merge.rbd.driver = "<exe> merge-driver %O %A %B %P"` where `<exe>` is `std::env::current_exe()` with `\` turned into `/`, wrapped in double quotes with `"`, `$`, `` ` `` and `\` escaped. git runs it through its bundled `sh` on Windows; forward slashes survive that and spaces are covered by the quotes. The same string is used on macOS and Linux.
- **`%P` and the working directory:** the driver is run from the worktree root (measured), so the store directory is the parent of the current directory, exactly as `lock_path`; `conflicts.jsonl` is `<store>/conflicts.jsonl`. The driver does not take `.rbd/lock` (sync already holds it; a plain `git pull` is not covered by it, and a one-line append is atomic enough).
- **Line endings:** vault `.gitattributes` is `*.md merge=rbd -text eol=lf`; `core.autocrlf=false` in the data repository. To verify on Windows CI: a note written by rbd round-trips byte for byte through commit, clone and checkout.
- **Case-insensitive file systems:** ids are lowercase (spec 4), so rbd never creates two paths differing only by case. A pair arriving from a non-rbd client is settled in the index before the store opens (4.1): lowercase wins, the other note is kept in `conflicts.jsonl`.

## 6. `conflicts.jsonl`

`<store>/conflicts.jsonl`, local to the clone, one JSON object per line, append only:

`{"at":"<ts>","sync":"<merge commit or head sha>","actor":"...","kind":"field|claim|claim_over_release|delete_modify|id_collision|cycle_fixed|two_parents_fixed|stub_removed|wisp_edge_removed|claim_normalised|bad_id","id":"<issue id or path>","field":"<name or null>","kept":<value>,"lost":<value>,"detail":{...}}`. A `field` record's `id` is the note's name (the issue id for an Issue, the key for a Memory), while a validation record names the path. A `field` record's `detail` carries both sides' note clocks under `clocks` (`{"ours": <updated_at of %A>, "theirs": <updated_at of %B>}`), the basis of rule 2's choice, and for an edge property also the edge (`{"edge": "<TYPE>-><Label>/<name>"}`); an edge property's `field` record carries the bare property name in `field` and its `detail` names the edge as `{"edge": "<TYPE>-><Label>/<name>"}` (alongside `clocks` for a merge); a `claim` or `claim_over_release` record's `field` is `claimed_at` — its `kept` and `lost` are the two claims' timestamps (`null` for a side with none) — and its `detail` carries `clocks` and both sides' `claimed_by` under `claimed_by` (`{"ours": <claimed_by of %A>, "theirs": <claimed_by of %B>}`, null for a side with none), so the losing actor is named; a `field` record for a status group is about the group's deciding key (`status` on an Issue, `state` on a Gate); `id_collision` carries both original notes as strings under `detail`. A validation record (section 4) names the issue in `id` — the note path `<Label>/<file name>` for `bad_id` — and an edge it dropped is `<TYPE>-><Label>/<name>` in `lost` (the kept and dropped parent in `kept`/`lost` for `two_parents_fixed`; the new and old `status` in `kept`/`lost`, `field` `status`, for `claim_normalised`); a `stub_removed` record leaves `kept` and `lost` null and names the missing note in `detail`; its `detail` holds the specifics the `validate` module documents. A store with no `conflicts.jsonl` reads as no records. `doctor` prints the counts by kind and the last 20 records; `doctor --clear-conflicts` truncates the file.

A `delete_modify` record is sync's own, not the driver's: its `id` is the note id, `kept` is the surviving note's text, `lost` is null (a deletion has nothing to keep), and its `detail` is `{"path": "<Label>/<name>.md", "kept_side": "ours"|"theirs", "deleted_side": "theirs"|"ours"}` so the side that lost its deletion is named.

## 7. Two-clone test plan

Harness: Rust integration tests in `crates/rbd-cli/tests/`, a local bare repository and N clones in temp directories, every step run as the `rbd` binary or the `git` binary through `std::process::Command` (no shell scripts), `RBD_ACTOR` per clone. Clock ordering comes from real `updated_at` milliseconds (the tests sleep 5 ms between steps); tie cases write notes by hand and commit them. Runs on macOS, Linux and Windows. After every scenario: both clones, after a second sync, have byte-identical `data/` trees, `git status` clean, no conflict markers, store reopens and `rbd list` agrees.

| # | Scenario | Expected |
|---|---|---|
| 1 | Both edit the same field (title) | later `updated_at` wins in both clones; one `field` record |
| 2 | Edit different fields | both edits kept, no record |
| 3 | Both create (different ids) | both issues present |
| 4 | Delete on one side, modify on the other | file kept with the modification, `delete_modify` record |
| 5 | Both claim | earlier `claimed_at` wins, loser recorded |
| 6 | One claims, other releases | claim stays, status `in_progress`, `claim_over_release` |
| 7 | One closes, other claims | status by last write; claim normalised |
| 8 | Concurrent `dep add` closing a cycle | one edge dropped (latest `created_at`), `cycle_fixed`, converges |
| 9 | Concurrent `parent_of` giving one issue two parents | earliest edge kept (dotted parent first), `two_parents_fixed` |
| 10 | Same id created twice with different content | merged note, `id_collision` with both originals |
| 11 | Durable issue linking to a wisp | edge removed, wisp never reaches the remote |
| 12 | Link to an issue that the other side deleted (arrives through a one-sided merge) | stub removed, edge gone, note rewritten |
| 13 | Case-only key collision (`Issue/AA.md` next to `Issue/aa.md`) pushed by a plain git client | the lowercase note stays on all three platforms, the other is dropped with its full text in a `bad_id` record, sync finishes exit 0 |
| 14 | Note with conflict markers from a non-rbd client | sync exit 6 naming file and line, git state untouched, rerun after fix resumes |
| 15 | CRLF note from a Windows client | normalised to LF, canonical after sync |
| 16 | Both edit `ontology.yaml`; one has a higher header | exit 6 ("upgrade rbd") on the older binary, older file replaced by the newer binary |
| 17 | Driver exit 6 on a bad note | path unmerged, `%A` unchanged, sync exit 6 |
| 18 | Push rejected (remote moves during sync) | one retry, then pushed; a second race gives exit 4 |
| 19 | Remote unreachable | exit 7, local commit intact |
| 20 | Sync interrupted after the merge before the commit | rerun resumes and finishes (kill the child) |
| 21 | One-sided pull of canonical notes | no note rewritten, `git status` clean |
| 22 | Moved binary path with spaces | `sync` re-asserts the driver command and the merge works |

## 8. Thin slice (first thing inside rbd-oi4)

Smallest end-to-end proof: two clones, one local bare remote. A runs `init` and `create`, `sync` (publishes the branch). B `init` (fetches) and `sync`. Both edit the title of the same issue five milliseconds apart and `sync`. Expected: the later title in both clones after the second sync, one `field` record, byte-identical trees, driver registered, `git status` clean, notes canonical. This exercises the driver round trip, explicit-checkpoint ordering, the phased lock and the push retry; everything else is added on it.

## 9. `sync --dry-run`

A report, not a simulation. It writes nothing in `data/` (no phase A commit, no merge, no `conflicts.jsonl`): it runs `git fetch` with **no lock** (as phase B: a slow network must not make writers time out; the fetch updates only the remote-tracking ref), then takes the shared lock only for the local comparison (commit counts, changed files, `MERGE_HEAD`) and releases it before printing. Output (`--json` data): `remote_branch` (present or not), `ahead` and `behind` (commits), `uncommitted` (changed note files in `data/`), `both_sides_changed` (paths changed locally and on the remote since the merge base, the ones that would reach the driver), and `would`: `nothing`, `push`, `fast_forward` or `merge`. Exit 0 when the remote answers, 7 when it does not. A full simulated merge is not offered: `git merge-tree` would run the driver and write conflict records.

## 10. Unfinished merges and non-note entries in the vault

A refused or interrupted merge can leave `MERGE_HEAD`, unmerged paths, or a tracked entry that is not a regular file (a symlink, git mode 120000) in `data/`. Rule: `sync` (phases A and C) and `doctor` scan the tree with `git ls-files -s` and refuse, exit 6 naming the path, on any note path that is not a regular file; a refused merge leaves such an entry for a person to remove. Ordinary commands get one cheap guard, not a scan: `with_store_write` refuses with exit 6 ("a sync merge is unfinished; run `rbd sync` or `rbd doctor`") when `<data>/.git/MERGE_HEAD` exists, because a checkpoint would write notes into a half-merged tree (and through a symlink, outside the vault). Reads are not guarded: relate refuses markers by itself, and a read cannot write anywhere. No per-command walk of the vault.
