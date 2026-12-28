# Lock and claim protocol

Status: design for step 5 (bead rbd-g0h), decided with the owner. Implementation bead: rbd-nv4.
Supersedes spec section 8 where they differ (ADR 0009).

## 1. What was measured (relate 1.7.0, markdown vault)

| Experiment | Result |
|---|---|
| Second writable open while a writer is open | Fails at once: `storage locked: <store>/.relate.writer`, kind StorageError, retryable false. |
| Read-only open while a writer is open | Works, and sees the writer's committed changes. |
| Writer killed with SIGKILL after a committed write | The OS lock is released at once. The next open succeeds in about 6 ms and sees the write (relate replays its WAL). `.relate.writer` and `.relate.lock` files stay behind and are harmless. |
| Writer loop (open, write, close, 8 s) with a concurrent read-only open loop | The writer's checkpoint failed 12 times in one run (`rename source not found` under `.relate/checkpoint-journal/.staged`, also `No such file or directory`). No data was lost: db, notes and a rebuild from notes all agreed afterwards. The same writer loop with no reader produced zero failures. The reader never saw an error or a wrong count. |
| Read-only open with no `.relate/` | Fails ("read-only open requires a root database"); a writable open rebuilds the sidecar, after which read-only works (step 4 finding). |

Conclusion: a reader that runs while a writer checkpoints disturbs the writer. Relate's own writer lease does not protect against that, so rbd serializes readers against writers itself.

## 2. Lock

- One file, `.rbd/lock`, in the shared `.rbd/` directory that store resolution already finds for every worktree and workspace of a repository (ADR 0003). It is created empty on first use, never written, never deleted.
- Primitive: the standard library's `File::lock`, `try_lock`, `lock_shared`, `try_lock_shared` (Rust 1.89+). It is `flock` on Unix and `LockFileEx` on Windows, and `init.rs` already uses `try_lock`. No new crate. Beads does the same thing with its own `flock`/`LockFileEx` wrappers (`internal/lockfile`).
- Modes: **shared** for read commands, **exclusive** for every mutation. Many readers run together; a writer excludes everyone.
- One wait deadline per command, set when the command starts and shared by every acquisition inside it (including the read path's rebuild of a missing `.relate/` and the write path's conflict retries): not 10 s per acquisition.
- Acquire by polling `try_*` with 10 to 50 ms sleeps (growing, with a little jitter) until the deadline, 10 s by default. On timeout: `Error::Busy`, exit 5, retryable. The wait bound can be overridden with `RBD_LOCK_WAIT_MS` (needed by the race test on slow CI machines; documented as a test and troubleshooting knob). A malformed value (non-numeric, zero, negative) is a usage error, exit 2, with a message naming the variable, not the default; a blank value is unset.
- The guard is an RAII value owning the open file. Order inside a command: acquire lock, open store, work, close store (checkpoint), drop the guard. The store is always closed before the lock is released, including on error paths.
- Death of the holder (kill, crash, power loss) releases the lock in the kernel on every platform. There is no stale lock and no lock-file cleanup. No PID or timestamp is written.
- No writer-fairness guarantee: `flock` and `LockFileEx` have no queue, so readers in a tight loop can keep a writer out until its wait bound and the writer exits 5 (retryable). Measured on Linux in the reader-versus-writer test: four readers with no pause between commands starved the writer for the whole 10 s; a 25 ms pause between the readers' commands lets it through. Real read load is bursty, so the product adds no fairness machinery in v0.1.
- Relate's `.relate.writer` stays as a backstop. If rbd holds the exclusive lock and relate still reports `Locked`, something outside rbd has the store open; map to `Busy` and retry inside the same wait bound.
- Relate write-write conflicts: retry the whole command up to 3 times with short random delays (spec 8). Under the exclusive lock this is a safety net only.
- Not supported: stores on network file systems (NFS, SMB, cloud-sync folders). `flock` semantics there are unreliable and relate's own writer lease has the same limit. The doc says so; no detection in v0.1.
- Windows: the lock file is empty, so `LockFileEx`'s mandatory byte-range semantics never block a read of data. std opens files with sharing for read, write and delete, so an indexer or antivirus scanner opening the lock file cannot cause a sharing violation. These two points cannot be proven from here and are covered by the CI matrix (macOS, Linux, Windows) running the tests in section 6.

## 3. Reads

`with_store_read` takes the shared lock, opens read-only, runs, closes, releases.

Missing `.relate/` (fresh clone of the data branch, or after `doctor --fix`): the read command first checks for the sidecar. If missing it releases the shared lock, takes the exclusive lock, opens writable once and closes (this rebuilds the sidecar from the notes), downgrades by releasing and re-taking the shared lock, and then checks again; it loops at most twice before returning an error. Another process doing the same rebuild is harmless because the second one finds the sidecar present.

## 4. `claim` and `release`

One transaction inside `with_store_write` (exclusive lock held). Failures carry an optional JSON `details` object (ADR 0010); text mode prints the message only, so the message itself names the owner and `claimed_at`. `--json` data is the updated issue's digest plus `changed`; text prints `claimed <id>` / `already claimed <id>` and `released <id>` / `not claimed <id>`:

`claim <id>` (actor from the normal actor resolution; `unknown` is refused, exit 6, because idempotence and ownership need a real identity):

| Observed state | Result |
|---|---|
| no such issue | exit 3 |
| Wisp | exit 6 (as for every issue command) |
| `in_progress`, `claimed_by` = this actor | success, `changed:false`, nothing written (idempotent) |
| `in_progress`, `claimed_by` = another actor | exit 4; error names the owner and `claimed_at` in the message and in JSON error `details` (`claimed_by`, `claimed_at`) |
| status `closed`, `deferred`, `blocked`, or `in_progress` with no owner | exit 6, "not claimable", error names the status in the message and in JSON `details` (`status`). This comes before the holder row: a closed issue that still carries another actor's claim is exit 6, not exit 4 |
| `open` but not ready (any reason from ADR 0006) | exit 6, the message lists the reasons (kind and id) and JSON `details` carries `reasons`, the reason ids, same shape as `blocked_by` entries |
| `open` and ready | set `claimed_by`, `claimed_at` (now, UTC, milliseconds), `status = in_progress`, `updated_at`; success, `changed:true` |

"Ready" is evaluated inside the transaction with the same reasons query as `ready` (ADR 0006), so a claim never races a concurrent `dep add`. The record returned is the digest of the updated issue.

`release <id> [--force]`:

| Observed state | Result |
|---|---|
| no such issue / Wisp | exit 3 / exit 6 |
| `claimed_by` empty | success, `changed:false` |
| `claimed_by` = this actor, or `--force` | clear `claimed_by` and `claimed_at`, set `updated_at`, and set `status = open` only when the status is `in_progress`: a claim that survives an `update --status deferred` (or `blocked`) keeps its status |
| `claimed_by` = another actor, no `--force` | exit 4, names the owner and `claimed_at` in the message, and in JSON `details` (`claimed_by`, `claimed_at`) |
| `closed` | exit 6 (checked before the claim fields: closing leaves the claim fields; `reopen` clears them), JSON `details` (`status`) |

No timeout or heartbeat in v0.1. `doctor` reports `in_progress` issues whose `claimed_at` is older than a threshold (default 24 h, configurable later) as information, never changes them. `--force` is how an operator frees a claim held by a dead agent.

## 5. Interaction with sync (step 6)

A claim writes exactly `claimed_by`, `claimed_at`, `status` and `updated_at`; a release writes `claimed_by`, `claimed_at` and `updated_at`, plus `status` only when the claim was `in_progress` (a claim on a deferred or blocked issue keeps its status). The merge rule (earlier `claimed_at` wins, loser recorded as a conflict) therefore needs only those fields. Open questions handed to rbd-lab: one side released while the other side re-claimed with a later `claimed_at`, and `updated_at` never being recorded as a conflict on its own.

## 6. Test plan (portable, no test-only product hooks except `RBD_LOCK_WAIT_MS`)

1. **Race, 20 processes.** The test takes the exclusive lock through the rbd-core API, spawns 20 `rbd claim <id> --actor agent-N --json` children (std `Command`), then releases the lock so all are queued behind it. Pass: exactly one exit 0 and nineteen exit 4; every exit 4 names the winner as owner; none exit 5; afterwards `claimed_by` is the winner, status `in_progress`, the note file parses, and the store reopens read-only and writable. Repeat 5 times in CI, and 50 consecutive times for the step 5 acceptance check (`RBD_RACE_RUNS=50`; `mise run race50` on macOS, `mise run race50-linux` in Docker).
2. **Same actor twice.** Two sequential claims by one actor: second is `changed:false`, `claimed_at` unchanged.
3. **Not-ready claim.** Blocked, deferred and closed issues: exit 6 with the reasons or status; nothing written.
4. **Release.** Own release, other actor without `--force` (exit 4), with `--force`, unclaimed (no-op), closed (exit 6).
5. **Killed holder.** A small test helper (a cargo example in rbd-core) takes the exclusive lock and sleeps; the parent kills it with `Child::kill` (SIGKILL / TerminateProcess) and must acquire the lock within 1 s. A second helper opens the store writable, commits a write and is killed before `close`; afterwards a normal command opens the store and sees the write.
6. **Reader versus writer.** One writer loop and four reader loops through the `rbd` binary for 10 s. Pass: no non-zero exit other than 5, no `checkpoint failed` on any stderr, every read sees a consistent count, and a final rebuild from the notes matches the database. This is the regression test for the section 1 finding.
7. **Shared reads run in parallel.** Two read commands hold the shared lock at once (a helper holds one shared lock; a third process's read succeeds immediately; a writer blocks until released, then exits 5 after the wait bound).
8. **Missing sidecar.** Delete `.relate/`, run `rbd list`: it rebuilds and answers; two concurrent such reads both succeed.

Windows-specific risks to watch in the first CI run: sharing violations on the lock file, `Child::kill` timing, and rename failures while an indexer holds a note.
