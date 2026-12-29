# rbd: AGENTS.md

## What this is

rbd (relate beads) is a small, graph-native issue tracker for AI-supervised development. It keeps the part of beads (bd) that the owner actually uses: issues, typed dependency edges, a computed ready frontier, claims, gates, wisps, memories and GitHub exchange. It stores its data in Neo4j's relate (an embedded openCypher database) using relate's markdown folder layout, one note per issue. Cross-machine sync is ordinary git push and pull of that folder through a dedicated branch of the project's GitHub remote.

It is not a drop-in replacement for bd and does not version issues. It is meant to be polished and to show what relate can do.

Status: v0.1 is implemented. Step 1 built the workspace, the store open, the error and JSON envelope types and the canonical-form golden test; `rbd where` resolves the store for a directory and `rbd init` creates one (in a staging directory, renamed into place last, with a committed vault `ontology.yaml`). Step 3 covers the issue commands: `create`, `show`, `list`, `update`, `close` and `reopen` (`ids`: adaptive-length SHA-256 ids, `issues`: the Issue model and operations, `time`: millisecond RFC 3339 timestamps, `store::with_store_write` / `with_store_read`). Step 4 adds the dependency and readiness commands: `dep add`, `dep rm`, `dep list`, `ready` and `blocked`, with the precedence graph and cycle detection (`deps`: `dep_add`, `dep_remove`, `dep_list`, `find_cycle`, `find_cycles`) and the computed ready frontier (`readiness`: `ready_issues`, `blocked_issues`). Step 5 adds the `.rbd/lock` advisory lock behind `with_store_write` (exclusive) and `with_store_read` (shared), one wait deadline per command with `RBD_LOCK_WAIT_MS`, and the atomic `claim` / `release` commands (`lock`, `claims`, `docs/design/lock-and-claim.md`, ADR 0009); errors may carry a JSON `details` object (ADR 0010). Step 6 adds sync (`docs/design/sync.md`, ADR 0011): the per-field merge driver (`rbd merge-driver`, run by git through `merge.rbd.driver`), the `rbd sync [--dry-run]` state machine, validation with the case-only id settle, and append-only conflict records in `conflicts.jsonl`; the two-clone scenarios and the thin slice are covered by `crates/rbd-cli/tests/sync_*.rs` and the whole-store tests `sync_core`, `merge`, `driver_roundtrip` and `validate` in `crates/rbd-core/tests/` (measured: the driver costs about 231 ms per merged note, accepted by the owner, and a 2,000-issue sync about 1.2 s). Step 7a adds comments, human gates, wisps, memories, `prime`, `stats`, `doctor` and `export` (`docs/design/remaining-commands.md`; ADR 0013 records the v0.1 cuts: the remaining gate types and `gate check`, formulas, molecules, `mol`, `stale`, `lint` and `import`). Step 7b adds the MCP server (`crates/rbd-mcp`, ADR 0012). Step 7c adds release packaging: workspace version `0.1.0` and `rbd --version` with the short commit, `crates/rbd-dist`, `THIRDPARTY-NOTICES.md`, `install.sh` / `install.ps1`, `scripts/smoke.sh`, the `v*`-tag release workflow, `CHANGELOG.md` and the README restructure. CI runs `lint` and `test` on macOS, Ubuntu and Windows (all required) plus `test-linux` in Docker on Ubuntu, and passed on all three platforms at the v0.1 merge.

## Where things are

- `docs/design/prd.md`: product requirements, decisions and risks. This file is the authoritative PRD; the original Google Doc is no longer maintained.
- `docs/design/implementation-spec.md`: the detailed specification (store resolution, data model, commands, merge rules, sync, concurrency, MCP, tests).
- `docs/ADRs/`: architecture decision records (see below).
- `crates/rbd-core`: model, store access (`open_store`, `with_store_write`, `with_store_read`), errors, JSON envelope, `config.yaml` parsing and prefix rules (`config`), the store resolver behind `rbd where` (`resolve`), store creation behind `rbd init` (`init`), URL redaction (`url`), issue ids (`ids`), the Issue model and the issue operations behind `create`/`show`/`list`/`update`/`close`/`reopen` (`issues`), dependency edges, the precedence graph and cycle detection behind `dep add`/`dep rm` (`deps`), readiness and the reasons behind `ready`/`blocked` (`readiness`), the `.rbd/lock` file lock behind `with_store_write`/`with_store_read` (`lock`), the atomic `claim` and `release` operations (`claims`), RFC 3339 timestamps (`time`), the sync state machine behind `rbd sync` and `rbd sync --dry-run` (`sync`), the per-field merge rules and the note renderer behind `rbd merge-driver` (`merge`, `driver`), validation and the case-only settle (`validate`), the `conflicts.jsonl` records (`conflicts`), comments (`comments`), human gates (`gates`), wisps (`wisps`), memories (`memories`), the bd conversion behind `rbd convert-from-bd` (`convert`), and `prime`, `stats`, `doctor` and `export` (`prime`, `stats`, `doctor`, `export`). Every operation lives here.
- `crates/rbd-cli`: argument parsing and output formatting only; produces the `rbd` binary. `crates/rbd-cli/build.rs` and `src/commit.rs` stamp `rbd --version` with the short git commit (`unknown` without `.git` or git; `RBD_GIT_COMMIT` overrides it), checked by `crates/rbd-cli/tests/version.rs`. `crates/rbd-cli/examples/rbd-lock-helper.rs` is a test helper, not product code: it holds a lock or writes and hangs before closing the store, so the concurrency tests can kill it.
- `crates/rbd-mcp`: the MCP server over stdio, a second thin front end over `rbd-core` (rmcp 3.12.0, ADR 0012). Its in-process tests drive the server through a real rmcp client over an in-memory transport; `crates/rbd-cli/tests/mcp_protocol.rs` drives the binary over stdio.
- `crates/rbd-dist`: the packaging tool behind `mise run dist`, `mise run sums` and `mise run notices` (tar.gz and zip archives, sorted `SHA256SUMS`, the `THIRDPARTY-NOTICES.md` renderer). Tests live in `crates/rbd-dist/tests/`: `notices.rs`, `package.rs`, `install_sh.rs`, `install_ps1.rs`, `install_versions.rs` and `smoke.rs`.
- `install.sh` and `install.ps1` (repository root): the installers shipped as release assets, each with one repository constant (`johnstegeman/rbd`); `scripts/smoke.sh` is the end-to-end check; `THIRDPARTY-NOTICES.md` lists the licences of the crates linked into the binary and carries the full text of every licence family in that tree; `CHANGELOG.md` is the release history; `.github/workflows/ci.yml` runs the `lint` and `test` jobs on macOS, Ubuntu and Windows (Windows required) plus `test-linux` in Docker on Ubuntu, and `.github/workflows/release.yml` builds and publishes the five archives, `SHA256SUMS`, `install.sh` and `install.ps1` on a `v*` tag.
- `tests/golden/issue-note.md`: the canonical-form golden file. Integration tests that drive the built binary live in `crates/rbd-cli/tests/` (step 7a/7b: `comments.rs`, `gates.rs`, `wisps.rs`, `memories.rs`, `prime.rs`, `stats.rs`, `doctor.rs`, `doctor_fix.rs`, `export.rs`, `convert.rs`, `mcp_protocol.rs`, `version.rs`; the sync tests are `sync_slice.rs`, `sync_scenarios.rs`, `sync_cli.rs`, `sync_driver.rs`, `sync_dry_run.rs`, `sync_race.rs`, `sync_perf.rs`, `sync_gates.rs` and `sync_new_notes.rs`); whole-store tests against `rbd-core` live in `crates/rbd-core/tests/` (sync: `sync_core.rs`, `merge.rs`, `driver_roundtrip.rs`, `validate.rs`; convert: `convert.rs`). The conversion fixtures live in `tests/fixtures/convert-from-bd/`. The packaging, install-script, notices and smoke tests live in `crates/rbd-dist/tests/`.
- `tests/readiness/`: the readiness corpus (`cases.yaml`, 37 graphs with expected ready and blocked answers), the cycle corpus (`cycles.yaml`, `dep add` attempts and validation cases), and `oracle/` (the Python reference scripts that verified `docs/design/readiness.md`; reference only, not product code and not in CI). The Rust tests that drive both corpora against a real store are `crates/rbd-core/tests/readiness_corpus.rs` and `crates/rbd-core/tests/deps_corpus.rs`.
- `spikes/`: throwaway proof-of-concept code with a `RESULTS.md` each. Read it, never extend it.

## Technology

Rust workspace (`Cargo.toml`, `Cargo.lock` committed; edition 2021, rust-version 1.99) with four crates: `rbd-core` (all logic), `rbd-cli` (the `rbd` binary, a clap front end), `rbd-mcp` (the MCP server over stdio, rmcp 3.12.0) and `rbd-dist` (the packaging tool: archives, `SHA256SUMS`, `THIRDPARTY-NOTICES.md`; `publish = false`, not shipped in any archive). It links relate in-process from crates.io (`relate = { version = "1.7.0", default-features = false }`; only the markdown codec is used, so parquet, arrow and the only C dependency stay out). `crates/rbd-core/tests/no_c_dependency.rs` runs `cargo tree --workspace --target all --offline --locked` and fails if `parquet` or `zstd-sys` appears in the tree, so the pin cannot silently regain a C dependency; `rbd-dist` uses only pure-Rust crates (`sha2`, `tar`, `flate2` and `zip` with default features off). Decided by Spike 0 (bead rbd-g7u) and recorded in `docs/ADRs/0001-implementation-language-and-binding.md`; measurements and the issues to know about are in `spikes/0-rust-binding/RESULTS.md`. The Go fallback is dropped. Toolchain: rust 1.100.1 pinned in `mise.toml` with `mise.lock` committed.

Relate's note rendering is treated as a contract through a golden test: `crates/rbd-core/tests/canonical_form.rs` writes one fixed issue into a fresh store and compares the exact bytes of `Issue/<name>.md` against `tests/golden/issue-note.md`. It also reopens the store read-only and asserts that the note's `type_property` comes back as the issue's `type` property (`task`). Regenerate the golden file after a deliberate relate upgrade (review and commit the diff):

```sh
RBD_BLESS_GOLDEN=1 cargo test -p rbd-core --test canonical_form
```

Tools and tasks come from `mise` (`mise.toml` with `mise.lock` committed); run things through its tasks, never raw commands, and keep this list in step with it. `fnox` is for secrets if any are ever needed; there are none yet. Hugin (`~/Projects/_pmm/hugin`) is the example to follow.

## Commands

Run from `main/`:

- `mise run build` — `cargo build --workspace --release`.
- `mise run dist` — packages the release archive for the host target (or `-- --target <t>`, or `RBD_TARGET`): `dist/rbd-<version>-<target>.tar.gz`, `.zip` on Windows, with the binary, `README.md`, `CHANGELOG.md` and `THIRDPARTY-NOTICES.md` under a `rbd-<version>-<target>/` directory, then rewrites the sorted `dist/SHA256SUMS`. Cargo runs `--offline --locked`. Not part of `test` or `ci`.
- `mise run dist-linux` — the same packaging for a Linux target in Docker (default `aarch64-unknown-linux-gnu`; pass another Linux target after `--`); needs Docker and the network for crates. Not part of `test` or `ci`.
- `mise run sums` — rewrites the sorted `dist/SHA256SUMS` from the archives present in `dist/`.
- `mise run notices` — regenerates `THIRDPARTY-NOTICES.md` from the dependency tree: the linked set is `cargo tree -p rbd-cli --edges normal --offline --locked` over the five release targets, and `cargo metadata --offline --locked` supplies the licence fields; the file carries the full text of every licence family in that tree; `crates/rbd-dist/tests/notices.rs` fails when the committed file is stale.
- `mise run smoke` — runs `scripts/smoke.sh` (init, create, ready, claim, close, sync to a local bare remote and the `rbd mcp` handshake) against `target/release/rbd` (`RBD_BIN` overrides). `mise run test` runs the same script through `crates/rbd-dist/tests/smoke.rs` with the debug binary.
- `mise run test` — `cargo fetch --locked` (all targets, so the no-C-dependency check can inspect Windows crates from any host) then `cargo test --workspace --no-fail-fast` (every failing test binary is reported in one run). Fetching the crates may need the network once unless cached; `cargo test --workspace` itself needs no credentials and no network.
- `mise run test-linux` — the same test suite on Linux in Docker, with the Rust version `mise.toml` pins (read from the `rust` tool entry); the CI Linux leg, locally. Needs Docker and the network for crates; not part of `ci`.
- `mise run race50` / `mise run race50-linux` — step 5's acceptance check: the 20-process claim race 50 consecutive times (`RBD_RACE_RUNS=50`), natively and in the `test-linux` Docker image.
- `mise run sync20` / `mise run sync20-linux` — step 6's thin-slice check: the two-clone field conflict merged by the driver 20 consecutive times (`RBD_SYNC_RUNS=20` repeats the thin slice only, not the whole scenario suite), natively and in the `test-linux` Docker image. Not part of `test` or `ci`.
- `mise run lint` — `cargo fmt --check --all` and `cargo clippy --workspace --all-targets --release -- -D warnings`. This is what CI runs on macOS, Linux and Windows.
- `mise run lint-spikes` — fmt and clippy on the two spike manifests. Local only: the spikes do not compile on Windows (`libc::getrusage`), so `ci` does not run it.
- `mise run ci` — lint, then test, in one command. The GitHub workflows (`.github/workflows/`) run three jobs instead: `ci.yml` runs `lint` and `test` on macOS, Ubuntu and Windows (Windows required like the others) plus `test-linux` in Docker on Ubuntu; `release.yml` fires only on a `v*` tag and publishes the five archives, `SHA256SUMS`, `install.sh` and `install.ps1` (eight files, ADR 0013; nothing is tagged or released from here).
- `mise run spike` — runs Spike 0's check (spike code is throwaway; see `spikes/`).
- `mise run spike-bench` — Spike 0's measurements (open time, peak memory, binary size).
- `mise run spike-linux` — the same check on Linux inside the official `rust:1.100.1` Docker image.
- `mise run spike-pull` — Spike 1's local scenarios: non-canonical notes and bad notes.
- `mise run spike-pull-git` — Spike 1's pull scenarios (2,000 and 10,000 issues); uses a temporary bare repository unless `RBD_SPIKE1_REMOTE` names one.
- `mise run spike-pull-linux` — Spike 1's pull scenario on Linux in Docker.
- `mise run perf-issues` — step 3's budget: seeds 2,000 issues and 2,500 edges in one transaction and times a cold `rbd list` (release build, must stay under 500 ms). Not part of `test` or `ci`.
- `mise run perf-ready` — step 4's budget: seeds the same 2,000-issue, 2,500-edge graph and times a warm `rbd ready` (release build, must stay under 500 ms). Not part of `test` or `ci`.
- `mise run perf-sync` — step 6's budget: seeds the 2,000-issue, 2,500-edge graph, publishes it to a local bare remote, changes one issue in a second clone and times `rbd sync` on the first clone after that one remote change (release build, must stay under 10 s; prints `sync_ms=<value>`). Not part of `test` or `ci`.
- `mise run perf-convert` — the conversion's scale probe: builds a 2,000-issue, 3,000-edge bd export in memory and converts it into a fresh prefix-`bd` store (release build); prints `plan_ms=<value>` for the dry run over the same export (the read, the mapping and the preflight, must stay under 10 s) and `convert_ms=<value>` for the whole conversion (must stay under 60 s, since relate's checkpoint writes one durable note per note: about 20 s for 2,000 notes on APFS, ADR 0001). Not part of `test` or `ci`.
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
