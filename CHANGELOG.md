# Changelog

All notable changes to rbd are recorded in this file. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- `mise run test` runs the suite under `cargo-nextest` (pinned in `mise.toml` and `mise.lock`),
  so test binaries run in parallel; the full suite takes about 2m20s locally instead of 4m.
- The dev/test Cargo profile carries line-table debug info only, cutting compile, link and
  cached `target/` size.
- CI: pull requests and pushes to `main` run `lint` on Ubuntu and Windows and `test` on Ubuntu
  only; the macOS and Windows test legs run only on `workflow_dispatch` or the `full-ci`
  pull-request label, with the Cargo registry and `target/` cached per job and
  `CARGO_INCREMENTAL=0`. The macOS jobs use `macos-15-intel`, because GitHub's arm64 macOS pool
  is often at capacity. The release workflow also caches Cargo per OS.

## [0.2.0] - 2026-12-29

### Added

- `rbd convert-from-bd [--from <file|->] [--bd-dir <path>] [--dry-run] [--skip-invalid] [--report <path>]`:
  converts an existing bd store into rbd records (issues, gates, dependencies, comments, memories,
  wisps and templates) by reading `bd export --all --include-memories`; `--from` reads a saved
  export instead, `--dry-run` writes nothing, `--skip-invalid` drops the records that cannot
  convert, and `--report` writes the JSON report to a new file. There is still no general `import`.
  See `docs/design/convert-from-bd.md` and ADR 0014.

### Changed

- CI runs once per change: pushes to `main` and pull requests only, with superseded runs cancelled.
  `lint` drops the macOS leg (fmt and clippy are platform-independent; the macOS test job still
  compiles and tests the crate), and the duplicate `test-linux` job is gone because `test` on
  Ubuntu covers the same suite. The release workflow builds its five targets in one job per OS
  instead of one job per target, so it queues for three runners (macOS, Ubuntu, Windows) instead
  of five; the macOS jobs use `macos-15-intel`, because GitHub's arm64 macOS pool is often at
  capacity and the Intel runner can build both darwin targets.

## [0.1.0] - 2026-12-28

### Added

- The command set: `where`, `init`, `create`, `show`, `list`, `update`, `close`, `reopen`,
  `dep add|rm|list`, `ready`, `blocked`, `claim`, `release`, `comment add|list`,
  `gate add|list|resolve`, `wisp create|list|show|close|promote|delete|gc`, `remember`, `recall`,
  `memories`, `forget`, `prime`, `stats`, `doctor`, `export`, `sync`, `merge-driver`, `mcp`, and
  `--version` printing `rbd 0.1.0 (<short commit>)`.
- Release archives `rbd-0.1.0-<target>.tar.gz` (`.zip` on Windows), each with a top-level
  `rbd-0.1.0-<target>/` directory holding the `rbd` binary, `README.md`, `CHANGELOG.md` and
  `THIRDPARTY-NOTICES.md`, plus a sorted `SHA256SUMS` and the `install.sh` / `install.ps1` install
  scripts as release assets.

### Not in v0.1

The scope cuts recorded in ADR 0013:

- Gates are human gates only: `gh:pr`, `gh:run`, timer and bead gates and `gate check` are not
  built.
- Formulas, molecules, `mol`, `stale` and `lint` are not built.
- No `import` command; `rbd export` (JSONL) is the exit path.
- No Homebrew tap, no crates.io publish, no signing or notarization.
- Wisp cleanup is the explicit `wisp gc` only; there is no automatic wisp cleanup.
- rbd has no license yet; it is not licensed for reuse until one is added.
