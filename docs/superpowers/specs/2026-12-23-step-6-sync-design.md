# Step 6: merge driver, `rbd sync`, validation — implementation design

Status: agreed in chat with the owner (bead `rbd-oi4`, molecule `rbd-mol-3if`), 2026-12-23.

The contract is already written and accepted: `docs/design/sync.md` (all sections), ADR 0011,
the ADRs it amends (0002) and the ones it touches (0004, 0005, 0007), and
`docs/design/implementation-spec.md` sections 4, 6, 7 and 10. This document does not restate
those semantics. It records the build order the owner decided, the thin slice's acceptance and
anti-goals, the deterministic test harness, and what is left to the builder.

## Intent and why

Step 6 is the riskiest step of rbd v0.1: cross-machine sync of relate's markdown folder through
a dedicated git branch. It is built as a thin end-to-end slice first (design section 8) that
proves the driver round trip, the validation-before-checkpoint ordering, the phased lock and
the push retry; the rest of step 6 lands stage by stage on top of it.

Owner rule: if the slice shows a design error, fix `docs/design/sync.md` first and write a new
ADR if a decision changes; do not code around it.

## Goals

- The section 8 thin slice green, meeting the acceptance list below.
- The slice repeated 20 times with no flake, then green in macOS, Linux and Windows CI, before
  anything else is built on it.
- Then the remaining stages, in the order the owner gave: stage 2 (full merge driver), stage 4
  (validation module), stage 3 (full state machine and failure table), stage 5 (`Wisp/` never
  leaves the machine). Each stage lands with its scenarios from design section 7.
- Per-file driver cost measured and reported in a bead comment on `rbd-oi4`.
- `rbd sync --dry-run` in scope, per `sync.md` section 9: shared lock, `git fetch`,
  report only, nothing written in `data/` (no commit, no merge, no `conflicts.jsonl`);
  exit 0 when the remote answers, 7 when it does not. No simulated merge.
- Bead acceptance at the end: the 22 scenarios of design section 7, first push of an orphan
  `rbd-data` branch, unrelated histories refused (exit 6), a three-clone convergence test; CI
  green on the three platforms; scenarios deterministic over 20 repeated runs; a store that has
  gone through merges reopens with no rewrite at checkpoint; a sync on a 2,000-issue store after
  one remote change costs about what Spike 1 measured.

## Stage 0, before the slice

One small commit: the first line `# rbd-ontology: <n>` in the init constant, with the
deterministic root commit hash literals updated everywhere they appear (tests, and the ADR
0004 and 0007 mentions). The first value of `n` is the builder's call (start at 1).

## The thin slice (first)

Scope (design section 8): two clones, one local bare remote. A runs `init` and `create`, then
`sync` (publishes the branch). B runs `init` (fetches) and `sync`. Both edit the title of the
same issue five milliseconds apart, then both `sync`.

Acceptance:

1. Both clones end with byte-identical `data/` trees after the second sync — checked by diffing
   the trees, not by reading rbd output — with `git status` clean and the title from the later
   edit.
2. Exactly one `field` record in `conflicts.jsonl` (kept, lost and both clocks) and none for
   `updated_at`; `updated_at` is the max of the two.
3. The merged note is canonical without any later rewrite: reopen the store, run an ordinary
   edit on a different issue, and no note outside that issue changes; a sync of already
   canonical notes changes nothing.
4. The merge ran through the driver, not around it: a same-field edit on both sides cannot
   merge cleanly without the driver, so a clean merge with the later title plus the `field`
   record is the proof. No product hook for invocation counting. The test also asserts
   `git config merge.rbd.driver` holds the registered quoted forward-slash command of design
   section 5.
5. Validation ran before the explicit checkpoint: after the sync there is no note file whose
   only content is `type` and `name`.
6. The lock is held in phases: while a sync waits on a blocked fetch, a read command from
   another process returns immediately, and a write command from another process also gets the
   lock.
7. The push race is real: the remote moves between phase C and phase D, the first push is
   rejected, the retry fetches, merges and pushes, and a second race exits 4.

Anti-goals (would make the owner wince):

- Any `<<<<<<<` in any note, or a merged note differing by a single byte from what relate
  renders for the same graph.
- A driver that parses or renders YAML itself. The point of the slice is the relate round trip;
  if a hand-written writer seems needed, stop and say why.
- A per-file driver cost over about 100 ms: report the measured number; if it is in the
  hundreds, report it and revisit.
- The exclusive lock held across a network call, or a commit created while another command was
  mid-write.
- A passing test that only works because the two edits land in different fields: the title
  edits must be genuinely concurrent, with distinct `updated_at` values a few milliseconds
  apart.
- Stub notes after the sync, or a dirty `git status` on either clone.
- Reading the remote's note and writing it over ours ("theirs") instead of merging.

## Deterministic helpers

- A cargo example helper in `crates/rbd-cli/examples/` (`rbd-lock-helper.rs` is the pattern), not
  product code.
- Blocked fetch (acceptance 6) and the push race (acceptance 7) are made deterministic by
  setting `remote.origin.uploadpack` (fetch) or `remote.origin.receivepack` (push) on the rbd
  child through `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_<i>` / `GIT_CONFIG_VALUE_<i>` to the helper
  with the real git service command. The helper waits on a signal file, then runs the real
  service. `git_remote_command` leaves `GIT_CONFIG*` alone.
- For the race, the second clone's push happens between phase C and phase D of the first sync.
- No sleeps for sync ordering, no shell scripts, no product hooks. Must work on Windows.
- Edit ordering inside scenarios uses real millisecond `updated_at` values with a few
  milliseconds between edits (test setup, not a race wait).

## Stages after the slice

Each stage lands with its scenarios from design section 7, deterministic over 20 repeated runs.

2. **Full merge driver** (design section 2): status and claim groups, claim rule, relationship
   and label set merge, body sections, add/add with `id_collision` keeping both originals,
   conflict recording, exit 6 with `%A` untouched. Scenarios 1, 2, 5, 6, 7, 10, 17, 22.
4. **Validation module** (design section 4), shared by sync and `doctor`: stubs, durable→wisp
   edges, cycles (`find_cycles`), two parents (`find_two_parents`), claim normalisation, ids.
   Scenarios 8, 9, 11, 12, 13. The module lives in `rbd-core` with the API `doctor` will call;
   the `doctor` command itself is step 7.
3. **Full state machine and failure table** (design section 3): resume from `MERGE_HEAD`,
   modify/delete resolution, `ontology.yaml` settling, CRLF normalisation, exit codes 4/6/7,
   unrelated histories refused. Scenarios 3, 4, 14, 15, 16, 18, 19, 20, 21.
5. **`Wisp/` never leaves the machine**: a test that sync never commits it. Can go in at any
   point.

## Non-goals and anti-goals

- No `rbd migrate` and no migration of pre-ADR-0007 stores (design 3.2.1; unrelated histories
  exit 6).
- No `doctor` CLI command in this step: only the validation module `doctor` will call.
- No offline queue, background sync or conflict resolution UI: `conflicts.jsonl` is append-only,
  and `doctor --clear-conflicts` arrives with step 7.
- No hand-written YAML parser or writer anywhere in the driver path.
- Tests use local bare remotes in temp dirs only; no network, no external services.

## Constraints

- Rust workspace as it stands; `relate` 1.7.0 markdown codec only; the no-C-dependency check
  stays green; `mise run lint` (fmt + clippy `-D warnings`) and `mise run ci` are the gates;
  macOS, Linux and Windows are all supported (no Unix-only assumptions, no shell scripts).
- Every operation lives in `rbd-core`; `rbd-cli` only parses arguments and formats output.
- Commits with `jj`. A new ADR only if the slice shows a decision must change, or another
  change meets the AGENTS.md ADR triggers.

## Calls made at the builder check

These were open in the contract; settled here as the builder's calls, so the plan does not have to
guess. The first three are recorded in `docs/design/sync.md` section 3 phase A and C.

- **Dirty tree when phase C begins.** The lock is released across the fetch (acceptance 6), so
  another process may have written notes while sync waited. Phase C begins with phase A's last
  step — `git add -A` and commit any change as `rbd: <actor> <timestamp>` — before deciding
  whether to merge. The concurrent write is committed before the merge and survives, and git
  always merges from a clean worktree.
- **The merge is run with `--no-commit`.** Validation, the explicit checkpoint and their fixes
  then land in the merge commit (`rbd: merge <actor> <timestamp>`), and an interruption leaves
  `MERGE_HEAD` for the next run to resume (scenario 20). A fast-forward has no merge to commit
  and becomes a plain commit only when fixes exist.
- **`MERGE_HEAD` is checked before opening the store.** Phase A's open-and-close would fail on
  a note with conflict markers, so when `MERGE_HEAD` exists phase A re-asserts the config,
  skips the store open and jumps to C. On the rerun, an unmerged path whose note now parses and
  has no conflict markers is staged by sync and the merge continues; a path that still does not
  parse stops with exit 6 again (scenarios 14, 17).
- **No remote (`init --local`).** `rbd sync` fails before phase A with the existing "sync is
  unavailable (no remote configured)" error (exit 2); nothing is committed.

## Owner answers at the builder check

Both were written into the contract by the owner and amend ADR 0011.

- **Case-only id collisions** (`sync.md` 4.1, validation item 6 amended). Settled in git's index
  before the store opens: group tracked paths by lowercase, keep the all-lowercase path,
  `git rm --cached` the others (deleting the file where the file system kept it), and record
  `bad_id` with the dropped note's full text from the git object. A group with no lowercase
  member is reported only. Runs in phase A and after the merge in phase C. Scenario 13 expects
  exit 0 and the lowercase note surviving on all three platforms.
- **`rbd sync --dry-run`** (`sync.md` section 9): fetch-and-report only — shared lock,
  `remote_branch`, `ahead`, `behind`, `uncommitted`, `both_sides_changed`, `would`; nothing
  written in `data/`; exit 0 or 7.

## What's left to the builder

- Module layout in `rbd-core` (merge driver, `sync`, validation, git helpers) and the CLI
  subcommands `sync` and `merge-driver`, following the existing envelope and exit-code error
  types (ADR 0010 details).
- The `conflicts.jsonl` record construction and append, per design section 6.
- The test harness layout in `crates/rbd-cli/tests/` and the example helper's plumbing; whether
  the 20× repeat is a mise task or an environment variable (step 5's `RBD_RACE_RUNS` is the
  precedent).
- How the driver reuses the store's relate configuration (temp vault, `DATA_ONTOLOGY`,
  `BODY_PROPERTIES`), and the text-form summary wording of `rbd sync`.
