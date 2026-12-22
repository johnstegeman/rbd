# Spike 0 results: can rbd link relate in-process from Rust?

Date: 2026-12-22. Bead: rbd-g7u. Decision recorded in `docs/ADRs/0001-implementation-language-and-binding.md`.

## Answer

Yes. A Rust program outside the relate repository depends on `relate` **1.7.0 from crates.io** (no path dependency, no git dependency, no FFI), opens a markdown-codec store through the public API, writes and reads the graph, and gets the cross-process storage lock. Rust is the language for rbd. The Go fallback was not needed and was not exercised.

Every acceptance criterion passed. Eight things below are worth knowing before the product code is written.

## Environment

- Apple M4 Max, 48 GiB, macOS 27.3.1, APFS.
- rustc / cargo 1.100.1 (20ddd0171 2026-11-25), pinned in `mise.toml` and `mise.lock`.
- `relate = "1.7.0"` from crates.io (latest published; the relate checkout at `~/Projects/_ai/relate` and GitHub main are 1.7.1, 122 commits past the `v1.7.0` tag).
- Linux check: `docker run rust:1.100.1` (digest `sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f`), Linux arm64.

## What the program does

`src/main.rs`, one binary, subcommands:

- `check` — the spike itself: create a fresh markdown vault, create two `:Issue` nodes and one `:BLOCKS` edge with properties, close (checkpoint), read the notes off disk, reopen, run the ready query and read the answer as typed values, update one issue and see which notes were rewritten, then hold a writable open in a child process and confirm a second writable open fails.
- `bench-build <dir> <n>` / `bench-open <dir>` / `bench-update <dir>` — the measurements.
- `lock-hold` / `lock-try` — the two sides of the cross-process lock check.

Opened with:

```rust
OpenOptions {
    snapshot_codec: Some(SnapshotCodecKind::Markdown),
    markdown_body_properties: Some(MarkdownBodyProperties::parse("description,design,acceptance,notes")?),
    ..OpenOptions::default()
}
```

## Acceptance criteria

| # | Criterion | Result |
|---|---|---|
| 1 | Rust outside relate depends on it through crates.io or git (not path) and opens a markdown store via `OpenOptions::snapshot_codec` | Pass — `relate = "1.7.0"` from crates.io |
| 2 | Two issues, one BLOCKS edge with properties, close, reopen, ready query, typed results, note shape | Pass — see the note below |
| 3 | Updating one issue rewrites only that issue's file | Pass — only `Issue/rbd-a1b2.md` changed (the generated views are rewritten by design, see issue 2) |
| 4 | A second writable open from another process fails with a storage-locked error | Pass — `Error::Locked("…/.relate.writer")` |
| 5 | Release build on macOS and Linux with no extra system libraries; Windows blockers listed | Pass — macOS native and Linux in the official `rust:1.100.1` image, no `apt` installs; Windows analysed, see issue 6 |
| 6 | Open time, peak memory and binary size at 2,000 and 10,000 issues | Pass — table below |
| 7 | ADR 0001 records the decision with evidence | Pass |
| 8 | `mise.toml`, `mise.lock`, `AGENTS.md`; `mise run test` and `mise run lint` pass with no credentials and no network; committed with jj | Pass |

### Criterion 2: the note on disk

`Issue/rbd-a1b2.md` after creating `rbd-a1b2` (open, title `First: with/slash & colon`) with a `BLOCKS` edge (`reason: x`, `since: 2020`) to `rbd-c3d4`:

```markdown
---
type: Issue
name: rbd-a1b2
status: open
title: "First: with/slash & colon"
BLOCKS:
  - reason: x
    since: 2020
    target: "[[Issue/rbd-c3d4]]"
---

The first issue.
Second line.
```

Identical to the shape the Python package produced (`--snapshot-format markdown --markdown-body-properties description,design,acceptance,notes`): properties sorted, relationship keys sorted, entries by target, the description as the note body after a blank line. The ready query returned `[Value::String("rbd-a1b2")]` — `rbd-a1b2` is ready, `rbd-c3d4` is blocked by it — as a typed `Value`, not text.

### Criterion 5: Linux and Windows

`mise run spike-linux` builds and runs the same `check` inside `rust:1.100.1` on Linux arm64: 43 s, all checks pass, including the cross-process lock (`Error::Locked("/tmp/rbd-spike-check-1/.relate.writer")`). No system packages were installed.

Windows was not built. `cargo tree --target x86_64-pc-windows-msvc` resolves the same 247 crates. Nothing in the tree needs a system library, `cmake` or `bindgen`; `windows-sys`/`windows-link` are pure-Rust bindings. The one C dependency is `zstd-sys`, and it arrives **only** through parquet (default feature) — with `default-features = false` the tree is pure Rust, which is the recommended pin (issue 6).

### Criterion 6: measurements (release build, macOS arm64)

| Issues | Cold open | Ready query | Peak RSS | One update (write) | Close checkpoint after one update |
|---|---|---|---|---|---|
| 2,000 | 82 ms | 8.5 ms | 41.3 MiB | 1.6 ms | 155 ms |
| 10,000 | 317 ms | 39.8 ms | 123.7 MiB | 2.8 ms | 426 ms |

Python reference from the spec (10,000 issues): 0.34 s open, 127 MB peak, 8 ms write, 0.33 s close checkpoint. Rust is at least as good on every figure.

Binary size (release, unstripped, with the spike's subcommands):

- `relate = "1.7.0"` (default features, includes parquet/arrow): 45,604,016 bytes (43.5 MiB), 247 crates, ~47 s clean build.
- `relate = { version = "1.7.0", default-features = false }`: 35,440,000 bytes (33.8 MiB), 189 crates, ~40 s clean build, and the `check` still passes — the markdown codec needs no parquet.

## Issues to be aware of

1. **Bulk writes cost about 10 ms per note.** Building 2,000 issues took 19.0 s and 10,000 took 96.9 s, and almost all of that is the close checkpoint: 18.9 s and 96.0 s (≈9.5 ms per note). The checkpoint does one durable (fsync'd) write per changed note; the in-memory transaction itself is fast (0.25 s for 2,000). One-note updates are fine (155–426 ms). A command that rewrites thousands of notes — bulk import, applying a big merge, the first sync of a large store — will take minutes on APFS. Worth a measurement on Linux later; no fsync knob is exposed to turn it off.
2. **Generated views are rewritten wholesale on every checkpoint.** `index.md`, `log.md` and a per-label index `Issue/index.md` are regenerated (log.md also records change entries), so they change on every command that writes. The spec's `.gitignore` list in section 3 names `index.md` and `log.md` but not the per-label index; it needs `**/index.md`. Updated in the spec with this spike.
3. **A writable open learns the schema into the sidecar.** A fresh vault gets `markdown_key_Issue_name`, a KEY constraint on `:Issue(name)`, recorded in `.relate/manifest.json` (`learned.keys`, `rel_types`) and mirrored as text in `.relate/schema/schema.cypher`. The `name` property of a label is what become the note's identity in links. Note-to-node id and edge maps (`node_ids`, `rel_ids`) and per-file length/crc/mtime guards live in the manifest too. Deleting `.relate/` and reopening rebuilds the store from the notes, as the spec assumes; a hand-edit to `.relate/schema/` is drift and fails the open closed.
4. **The lock is a file named `.relate.writer`,** in the vault root, next to `.relate.lock`. The error is `Error::Locked` whose `Display` starts `storage locked: `. The lock is held by the `Database` handle and released when the last handle (including connections) drops. The rbd lock design can rely on this: a second process fails rather than blocking.
5. **`relate` 1.7.0 is the newest published version**; the relate repository is 122 commits ahead at 1.7.1. Pin the crates.io version in `Cargo.lock` and upgrade deliberately (spec section 1 already says this). A git dependency on relate main would drag the project into that churn.
6. **Default features pull parquet, arrow and zstd (C).** rbd only uses the markdown codec. With `default-features = false` the dependency tree drops 58 crates, the binary drops ~10 MiB, and the build needs no C compiler — `zstd-sys` is the only C dependency and it comes from parquet. Use `default-features = false`; the markdown store opens and checks identically (verified with the `check` subcommand). A build without parquet refuses to open a parquet store, which rbd never creates.
7. **Body properties are recorded, then replaced wholesale.** `markdown_body_properties` is written into `.relate/manifest.json` (`bodies`) at checkpoint, so a later open with `None` uses the recorded list; but an explicit list at any open *replaces* the recorded one. rbd should pass `description,design,acceptance,notes` on every writable open so the list can never drift from the code.
8. **API shape notes for the product code.** `OpenOptions` has a `Default` impl, so `..OpenOptions::default()` keeps compiling when relate adds fields. Results are typed `Value` (`Value::String(Arc<str>)`, `Value::Int(i64)`, …); parameters are a `BTreeMap<String, Value>` passed by value, and a `String` must be converted (`"x".into()`) for `Value::String`. `Database::checkpoint_if_pending()` before dropping is the deterministic close; the store is not written before a checkpoint. Dropping the `Database` after dropping the connection is enough for the lock to be released.

## What was not done

- No Go fallback run (Rust passed).
- No Windows build (analysis only, per the bead).
- No Linux measurements beyond the `check` run.
- No rbd product code, no fnox.

## How to re-run

```
mise run spike        # the check (steps 3-5), macOS
mise run test         # same, no credentials and no network
mise run lint         # cargo fmt --check and cargo clippy -D warnings
mise run ci           # lint then test
mise run spike-bench  # the measurements above
mise run spike-linux  # the check inside docker rust:1.100.1
```

## Note added in review (2026-12-22)

The spike's `Cargo.toml` is left on relate's default features. The 35.4 MB figure above was measured with `default-features = false`; the product's `Cargo.toml` must set it, as ADR 0001 requires. The spike was not changed so that its `Cargo.lock` and the recorded measurements stay reproducible.
