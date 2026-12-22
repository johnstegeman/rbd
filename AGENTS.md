# rbd: AGENTS.md

## What this is

rbd (relate beads) is a small, graph-native issue tracker for AI-supervised development. It keeps the part of beads (bd) that the owner actually uses: issues, typed dependency edges, a computed ready frontier, claims, gates, wisps, memories and GitHub exchange. It stores its data in Neo4j's relate (an embedded openCypher database) using relate's markdown folder layout, one note per issue. Cross-machine sync is ordinary git push and pull of that folder through a dedicated branch of the project's GitHub remote.

It is not a drop-in replacement for bd and does not version issues. It is meant to be polished and to show what relate can do.

Status: design phase. There is no product code yet.

## Where things are

- `docs/design/prd.md`: product requirements, decisions and risks. This file is the authoritative PRD; the original Google Doc is no longer maintained.
- `docs/design/implementation-spec.md`: the detailed specification (store resolution, data model, commands, merge rules, sync, concurrency, MCP, tests).
- `docs/ADRs/`: architecture decision records (see below).
- `spikes/`: throwaway proof-of-concept code with a `RESULTS.md` each. Read it, never extend it.

## Technology

Rust, linking relate in-process from crates.io (`relate = { version = "1.7.0", default-features = false }`; only the markdown codec is used, so parquet, arrow and the only C dependency stay out). Decided by Spike 0 (bead rbd-g7u) and recorded in `docs/ADRs/0001-implementation-language-and-binding.md`; measurements and the issues to know about are in `spikes/0-rust-binding/RESULTS.md`. The Go fallback is dropped. Toolchain: rust 1.100.1 pinned in `mise.toml` with `mise.lock` committed.

Tools and tasks come from `mise` (`mise.toml` with `mise.lock` committed); run things through its tasks, never raw commands, and keep this list in step with it. `fnox` is for secrets if any are ever needed; there are none yet. Hugin (`~/Projects/_pmm/hugin`) is the example to follow.

## Commands

Run from `main/`:

- `mise run test` — the test suite. No credentials and no network.
- `mise run lint` — `cargo fmt --check` and `cargo clippy -- -D warnings`.
- `mise run ci` — what CI runs: lint, then test.
- `mise run spike` — runs Spike 0's check (spike code is throwaway; see `spikes/`).
- `mise run spike-bench` — Spike 0's measurements (open time, peak memory, binary size).
- `mise run spike-linux` — the same check on Linux inside the official `rust:1.100.1` Docker image.
- `mise run spike-pull` — Spike 1's local scenarios: non-canonical notes and bad notes.
- `mise run spike-pull-git` — Spike 1's pull scenarios (2,000 and 10,000 issues); uses a temporary bare repository unless `RBD_SPIKE1_REMOTE` names one.
- `mise run spike-pull-linux` — Spike 1's pull scenario on Linux in Docker.

Commit with `jj` (`jj describe`, `jj new`, `jj squash`), not `git`. There is no product code yet: `crates/` and the real tasks arrive with the first milestones.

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
