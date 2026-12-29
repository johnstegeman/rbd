# Changelog

All notable changes to rbd are recorded in this file. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- Feature work costs less CI: pull requests run `lint` (Ubuntu and Windows) and the Ubuntu test
  suite, and the macOS and Windows test jobs run on pushes to `main`, on `workflow_dispatch` or
  when the pull request carries the `full-ci` label. Each job caches the Cargo registry and
  `target/`, keyed by `Cargo.lock` and `mise.toml`, so repeat runs rebuild only what changed.
  The macOS jobs run on the Intel `macos-15-intel` runner, since GitHub's arm64 macOS pool is
  often at capacity.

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
