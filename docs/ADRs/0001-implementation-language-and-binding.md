# ADR 0001: implementation language and how rbd links relate

- Status: accepted
- Date: 2026-12-22
- Decided by: Spike 0 (bead rbd-g7u); measurements in `spikes/0-rust-binding/RESULTS.md`.

## Context

rbd stores its graph in Neo4j's relate, an embedded openCypher database written in Rust. The implementation specification left the language provisional: if a Rust program outside the relate repository could link the engine in-process through a published dependency, rbd would be Rust and ship one binary with no FFI and no C layer; if not, rbd would be Go over relate's cgo client, with a native library to distribute per platform.

Relate is published on crates.io as `relate` 1.7.0 (and its workspace crates), and the relate repository itself is a workspace of `relate-*` crates. The engine is synchronous, has no async runtime, and opens a markdown-codec store through `OpenOptions::snapshot_codec`.

## Decision

**rbd is Rust, linking `relate` in-process from crates.io.**

1. Depend on `relate` as a crates.io version (`relate = { version = "1.7.0", default-features = false }`), never a path dependency and not a git dependency on relate main. `Cargo.lock` pins the version; upgrading is a deliberate change that must pass the relate regression suite (spec section 1).
2. `default-features = false`: rbd uses only the markdown codec, so parquet, arrow and `zstd-sys` (the tree's only C dependency) stay out. A build without parquet refuses to open a parquet store, which rbd never creates.
3. Every writable open sets the body properties explicitly: `snapshot_codec: Some(SnapshotCodecKind::Markdown)` and `markdown_body_properties: Some(MarkdownBodyProperties::parse("description,design,acceptance,notes"))`, with `..OpenOptions::default()`. The list is recorded in the vault's sidecar, and an explicit list replaces the recorded one.
4. Toolchain: `mise` pins rust 1.100.1 in `mise.toml` with `mise.lock` committed. `mise run test`, `lint` and `ci` need no credentials and no network; Linux verification runs in the official `rust:1.100.1` Docker image (`mise run spike-linux`).

The Go fallback is dropped from the design. It remains only as a note in the specification's history.

## Evidence

- A Rust program outside the relate repository (this spike, `spikes/0-rust-binding`) depends on `relate = "1.7.0"` from crates.io and, through the public API alone, opens a fresh markdown vault, creates two `:Issue` nodes and one `:BLOCKS` edge with properties, closes, reopens, and runs the spec's ready query, reading the answer as typed `Value`s.
- The note written on disk matches the documented shape the Python package produced (sorted properties, sorted relationship keys, sorted entries by target, description as the body after a blank line).
- Updating one issue rewrites only that issue's note (the generated views `index.md`, `log.md`, `Issue/index.md` are regenerated wholesale by design).
- A second writable open from another process fails with `Error::Locked`, naming `.relate.writer` in the vault root; the lock is released when the holder exits. The rbd lock design depends on this failing rather than blocking.
- Release builds work on macOS (native, rustc 1.100.1) and on Linux arm64 in the official `rust:1.100.1` image with no extra system libraries. Windows was not built; the `x86_64-pc-windows-msvc` dependency tree resolves with no `cmake`, `bindgen` or system-library crate, and with `default-features = false` it contains no C code at all.
- Measurements (macOS arm64, release build): 2,000 issues open in 82 ms with 41 MiB peak RSS, 10,000 in 317 ms with 124 MiB peak, ready query 8.5 ms and 40 ms; one-issue update writes in 1.6–2.8 ms and checkpoints in 155–426 ms. Binary size 35.4 MB with `default-features = false` (45.6 MB with parquet). The Python reference for 10,000 issues is 0.34 s open, 127 MB peak, 8 ms write and 0.33 s close checkpoint.
- Bulk creation costs about 9.5 ms per note, because the checkpoint does one durable write per changed note: 10,000 issues took 97 s (96 s of it the close checkpoint).

## Consequences

- One static binary per platform, no cgo, no native library, no FFI. Cross-compilation stays ordinary cargo work.
- The store layout facts the spike confirmed are now relied on by the spec: `.relate/` holds `manifest.json` (learned schema, body properties, file guards, id maps), `schema/` and `wal/`; `.relate.writer` and `.relate.lock` are lock files; generated views include a per-label index (`Issue/index.md`), so the data-branch `.gitignore` needs `**/index.md` as well as root `index.md` and `log.md`.
- Bulk operations — a first sync of a large store, a bulk import, applying a large merge — pay roughly 10 ms per rewritten note and must be designed and reported with that in mind. No fsync option is exposed by relate.
- Upgrading relate is a deliberate, tested step: crates.io lags the relate repository (1.7.0 published, repository at 1.7.1), and the markdown codec's learned schema and file guards are tied to the engine's sidecar format.
- Windows support rests on the dependency-tree analysis, not a build: a Windows CI job is the next thing that will actually exercise it.
- The implementation specification's section 1 no longer calls the language provisional, and its section 3 `.gitignore` list has been corrected; the PRD needed no change.
