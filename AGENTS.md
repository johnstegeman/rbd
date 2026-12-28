# rbd: AGENTS.md

## What this is

rbd (relate beads) is a small, graph-native issue tracker for AI-supervised development. It keeps the part of beads (bd) that the owner actually uses: issues, typed dependency edges, a computed ready frontier, claims, gates, wisps, memories and GitHub exchange. It stores its data in Neo4j's relate (an embedded openCypher database) using relate's markdown folder layout, one note per issue. Cross-machine sync is ordinary git push and pull of that folder through a dedicated branch of the project's GitHub remote.

It is not a drop-in replacement for bd and does not version issues. It is meant to be polished and to show what relate can do.

Status: first milestone in progress; steps 1-6 are in. The workspace, the store open, the error and JSON envelope types and the canonical-form golden test exist; `rbd where` resolves the store for a directory, `rbd init` creates one (in a staging directory, renamed into place last, with a committed vault `ontology.yaml`), and the issue commands work: `create`, `show`, `list`, `update`, `close` and `reopen` (`ids`: adaptive-length SHA-256 ids, `issues`: the Issue model and operations, `time`: millisecond RFC 3339 timestamps, `store::with_store_write` / `with_store_read`). Step 4 adds the dependency and readiness commands: `dep add`, `dep rm`, `dep list`, `ready` and `blocked`, with the precedence graph and cycle detection (`deps`: `dep_add`, `dep_remove`, `dep_list`, `find_cycle`, `find_cycles`) and the computed ready frontier (`readiness`: `ready_issues`, `blocked_issues`). Step 5 adds the `.rbd/lock` advisory lock behind `with_store_write` (exclusive) and `with_store_read` (shared), one wait deadline per command with `RBD_LOCK_WAIT_MS`, and the atomic `claim` / `release` commands (`lock`, `claims`, `docs/design/lock-and-claim.md`, ADR 0009); errors may carry a JSON `details` object (ADR 0010). Step 6 adds sync (`docs/design/sync.md`, ADR 0011): the per-field merge driver (`rbd merge-driver`, run by git through `merge.rbd.driver`), the `rbd sync [--dry-run]` state machine, validation with the case-only id settle, and append-only conflict records in `conflicts.jsonl`; the two-clone scenarios and the thin slice are covered by `crates/rbd-cli/tests/sync_*.rs` and the whole-store tests `sync_core`, `merge`, `driver_roundtrip` and `validate` in `crates/rbd-core/tests/`. Measured: the driver costs about 231 ms per merged note (owner accepted) and a 2,000-issue sync about 1.2 s. The remaining commands arrive with the next steps.

## Where things are

- `docs/design/prd.md`: product requirements, decisions and risks. This file is the authoritative PRD; the original Google Doc is no longer maintained.
- `docs/design/implementation-spec.md`: the detailed specification (store resolution, data model, commands, merge rules, sync, concurrency, MCP, tests).
- `docs/ADRs/`: architecture decision records (see below).
- `crates/rbd-core`: model, store access (`open_store`, `with_store_write`, `with_store_read`), errors, JSON envelope, `config.yaml` parsing and prefix rules (`config`), the store resolver behind `rbd where` (`resolve`), store creation behind `rbd init` (`init`), URL redaction (`url`), issue ids (`ids`), the Issue model and the issue operations behind `create`/`show`/`list`/`update`/`close`/`reopen` (`issues`), dependency edges, the precedence graph and cycle detection behind `dep add`/`dep rm` (`deps`), readiness and the reasons behind `ready`/`blocked` (`readiness`), the `.rbd/lock` file lock behind `with_store_write`/`with_store_read` (`lock`), the atomic `claim` and `release` operations (`claims`), RFC 3339 timestamps (`time`), the sync state machine behind `rbd sync` and `rbd sync --dry-run` (`sync`), the per-field merge rules and the note renderer behind `rbd merge-driver` (`merge`, `driver`), validation and the case-only settle (`validate`) and the `conflicts.jsonl` records (`conflicts`). Every operation lives here.
- `crates/rbd-cli`: argument parsing and output formatting only; produces the `rbd` binary. `crates/rbd-cli/examples/rbd-lock-helper.rs` is a test helper, not product code: it holds a lock or writes and hangs before closing the store, so the concurrency tests can kill it.
- `crates/rbd-mcp`: the MCP server over stdio, a second thin front end over `rbd-core` (a stub until the MCP milestone).
- `tests/golden/issue-note.md`: the canonical-form golden file. Integration tests that drive the built binary live in `crates/rbd-cli/tests/` (the sync tests are `sync_slice.rs`, `sync_scenarios.rs`, `sync_cli.rs`, `sync_driver.rs`, `sync_dry_run.rs`, `sync_race.rs` and `sync_perf.rs`); whole-store tests against `rbd-core` live in `crates/rbd-core/tests/` (sync: `sync_core.rs`, `merge.rs`, `driver_roundtrip.rs`, `validate.rs`).
- `tests/readiness/`: the readiness corpus (`cases.yaml`, 37 graphs with expected ready and blocked answers), the cycle corpus (`cycles.yaml`, `dep add` attempts and validation cases), and `oracle/` (the Python reference scripts that verified `docs/design/readiness.md`; reference only, not product code and not in CI). The Rust tests that drive both corpora against a real store are `crates/rbd-core/tests/readiness_corpus.rs` and `crates/rbd-core/tests/deps_corpus.rs`.
- `spikes/`: throwaway proof-of-concept code with a `RESULTS.md` each. Read it, never extend it.

## Technology

Rust workspace (`Cargo.toml`, `Cargo.lock` committed; edition 2021, rust-version 1.99) with three crates: `rbd-core` (all logic), `rbd-cli` (the `rbd` binary, a clap front end) and `rbd-mcp` (a stub library). It links relate in-process from crates.io (`relate = { version = "1.7.0", default-features = false }`; only the markdown codec is used, so parquet, arrow and the only C dependency stay out). `crates/rbd-core/tests/no_c_dependency.rs` runs `cargo tree --workspace --target all --offline --locked` and fails if `parquet` or `zstd-sys` appears in the tree, so the pin cannot silently regain a C dependency. Decided by Spike 0 (bead rbd-g7u) and recorded in `docs/ADRs/0001-implementation-language-and-binding.md`; measurements and the issues to know about are in `spikes/0-rust-binding/RESULTS.md`. The Go fallback is dropped. Toolchain: rust 1.100.1 pinned in `mise.toml` with `mise.lock` committed.

Relate's note rendering is treated as a contract through a golden test: `crates/rbd-core/tests/canonical_form.rs` writes one fixed issue into a fresh store and compares the exact bytes of `Issue/<name>.md` against `tests/golden/issue-note.md`. It also reopens the store read-only and asserts that the note's `type_property` comes back as the issue's `type` property (`task`). Regenerate the golden file after a deliberate relate upgrade (review and commit the diff):

```sh
RBD_BLESS_GOLDEN=1 cargo test -p rbd-core --test canonical_form
```

Tools and tasks come from `mise` (`mise.toml` with `mise.lock` committed); run things through its tasks, never raw commands, and keep this list in step with it. `fnox` is for secrets if any are ever needed; there are none yet. Hugin (`~/Projects/_pmm/hugin`) is the example to follow.

## Commands

Run from `main/`:

- `mise run build` — `cargo build --workspace --release`.
- `mise run test` — `cargo fetch --locked` (all targets, so the no-C-dependency check can inspect Windows crates from any host) then `cargo test --workspace`. Fetching the crates may need the network once unless cached; `cargo test --workspace` itself needs no credentials and no network.
- `mise run test-linux` — the same test suite on Linux in Docker, with the Rust version `mise.toml` pins (read from the `rust` tool entry); the CI Linux leg, locally. Needs Docker and the network for crates; not part of `ci`.
- `mise run race50` / `mise run race50-linux` — step 5's acceptance check: the 20-process claim race 50 consecutive times (`RBD_RACE_RUNS=50`), natively and in the `test-linux` Docker image.
- `mise run sync20` / `mise run sync20-linux` — step 6's thin-slice check: the two-clone field conflict merged by the driver 20 consecutive times (`RBD_SYNC_RUNS=20` repeats the thin slice only, not the whole scenario suite), natively and in the `test-linux` Docker image. Not part of `test` or `ci`.
- `mise run lint` — `cargo fmt --check --all` and `cargo clippy --workspace --all-targets --release -- -D warnings`. This is what CI runs on macOS, Linux and Windows.
- `mise run lint-spikes` — fmt and clippy on the two spike manifests. Local only: the spikes do not compile on Windows (`libc::getrusage`), so `ci` does not run it.
- `mise run ci` — what CI runs: lint, then test.
- `mise run spike` — runs Spike 0's check (spike code is throwaway; see `spikes/`).
- `mise run spike-bench` — Spike 0's measurements (open time, peak memory, binary size).
- `mise run spike-linux` — the same check on Linux inside the official `rust:1.100.1` Docker image.
- `mise run spike-pull` — Spike 1's local scenarios: non-canonical notes and bad notes.
- `mise run spike-pull-git` — Spike 1's pull scenarios (2,000 and 10,000 issues); uses a temporary bare repository unless `RBD_SPIKE1_REMOTE` names one.
- `mise run spike-pull-linux` — Spike 1's pull scenario on Linux in Docker.
- `mise run perf-issues` — step 3's budget: seeds 2,000 issues and 2,500 edges in one transaction and times a cold `rbd list` (release build, must stay under 500 ms). Not part of `test` or `ci`.
- `mise run perf-ready` — step 4's budget: seeds the same 2,000-issue, 2,500-edge graph and times a warm `rbd ready` (release build, must stay under 500 ms). Not part of `test` or `ci`.
- `mise run perf-sync` — step 6's budget: seeds the 2,000-issue, 2,500-edge graph, publishes it to a local bare remote, changes one issue in a second clone and times `rbd sync` on the first clone after that one remote change (release build, must stay under 10 s; prints `sync_ms=<value>`). Not part of `test` or `ci`.
- `mise run perf-prime` — step 7a's budget: seeds the 2,000-issue, 2,500-edge graph and checks `rbd prime` stays within its 6,000-character budget and under 500 ms (release build). Not part of `test` or `ci`.
- `mise run perf-doctor` — step 7a follow-up (rbd-220w): seeds the 2,000-issue, 2,500-edge graph, runs `rbd doctor` (release build) and prints each check's time and the total; the whole command must stay under 2 s. Not part of `test` or `ci`.

Commit with `jj` (`jj describe`, `jj new`, `jj squash`), not `git`. The spike tasks and `lint-spikes` are not part of `test` or `ci`; run them locally when changing anything under `spikes/`.

## Architecture Decision Records

ADRs live in `docs/ADRs/`, named `NNNN-short-title.md` with the next free four-digit number. Write one, in the same change as the work, whenever a change:

- chooses or replaces a language, framework, library, relate version policy or external service;
- changes the store layout, data model, id format, or the on-disk note format;
- changes sync, merge, locking or concurrency behavior;
- changes the CLI or JSON output contract, exit codes, or the MCP tool set;
- departs from the PRD or the implementation spec.

An ADR has: Status (proposed, accepted, or superseded by NNNN), Context, Decision, Evidence, Consequences. If an accepted ADR changes the PRD or the spec, update those documents in the same change. Never edit an accepted ADR to change its decision; write a new one that supersedes it.

Small bug fixes, refactors that keep behavior and documentation changes do not need an ADR.

## Working conventions

- The repository root is a git repository with `bare = true`; the working copy is `main/`, which is both a git linked worktree and a jj workspace. Work in `main/` and commit with jj.
- Work is tracked with beads (`bd`, a regular beads database in the repository's top-level `.beads`). Do not use rbd to track rbd's own work yet.
- Keep documentation in plain, direct prose; keep the PRD and the spec consistent with each other.
