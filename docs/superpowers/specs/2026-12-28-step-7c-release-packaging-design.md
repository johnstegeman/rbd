# Step 7c: release packaging, docs and CI — implementation design

Status: agreed in chat with the owner (bead `rbd-kt5`, molecule `rbd-mol-gyw6`), 2026-12-28.

The contract is already written and accepted: `docs/design/remaining-commands.md` section 11
(release packaging), its section 14 (the 7c test plan) and ADR 0013 (the v0.1 scope cuts). This
document does not restate the contract. It records why the step exists, the owner's rulings and
constraints, the calls made where the contract left room, the build order, the test list and what
is left to the builder.

The workspace this lands in is the main tip with 7a, 7b and rbd-220w folded in (`6a318838` and
`97bb0eae`), where `rbd mcp` and `rbd doctor` exist, the workspace version is still `0.0.0`, there
is no `LICENSE` file, no build script and no release workflow, and `.github/workflows/ci.yml` is
one `ci` job running `mise run ci` on a three-OS matrix.

## Intent and why

The owner's success picture: someone who has never seen rbd reads the README's getting-started
section, installs rbd and is using it — `init`, `create`, `ready`, `claim`, `close`, `sync`, then
an MCP host if they want one — without being sent anywhere else first. Everything in this step
serves that path or the honesty of it:

- The install one-liner in the README has to work, so there are install scripts and release
  archives with checksums, and the scripts are tested offline.
- The getting-started flow has to be copy-pasteable, so the README is restructured around it and
  the quickstart examples are run in a smoke script on all three platforms.
- The binary has to say what it is: `rbd --version` prints the version and the commit it was
  built from.
- The release has to say what it contains and what it is not: `CHANGELOG.md` lists the 0.1.0
  command set and the ADR 0013 cuts, `THIRDPARTY-NOTICES.md` carries the licences of the crates
  linked into the binary, and the README states the limits (network file systems, unknown write
  outcome, no import, no licence, Windows CI not yet run).
- CI must run on the three platforms it claims to support, with Windows required like the others.

## Goals

- `mise run dist [--target t]`: `cargo build --release --offline --locked --target t` (without
  `--target` for the host), then `dist/rbd-<version>-<target>.tar.gz` (`.zip` on Windows) holding the
  `rbd` binary, `README.md`, `CHANGELOG.md` and `THIRDPARTY-NOTICES.md` (`LICENSE` too when the
  repository root has one), and a sorted `dist/SHA256SUMS` with one line per archive present in `dist/`.
- `mise run dist-linux` (Docker) for the Linux targets; the other targets are built by the
  release workflow.
- `rbd --version` prints `rbd 0.1.0 (<short commit>)`, `unknown` when built without a `.git`
  directory or without git.
- `THIRDPARTY-NOTICES.md` committed at the repository root, generated offline and locked from
  the dependency tree: name, version, licence for every crate; the full licence text for every
  licence family named by a crate (Apache-2.0, MIT, BSD-2-Clause, Unicode-3.0, BSL-1.0, Zlib,
  Unlicense, MIT-0), taken from the crate's licence files or a canonical embedded copy.
- The `rbd-dist` tool behind the tasks packages (its `package` subcommand, testable without
  a release build), fails when a required file is missing, and writes `SHA256SUMS`.
- `install.sh` (POSIX sh) and `install.ps1` at the repository root, shipped as release assets,
  with one `OWNER/REPO` constant at the top of each (placeholder `OWNER/REPO` until the owner
  answers on `rbd-kt5`), `RBD_VERSION` and
  `RBD_RELEASE_BASE` overrides, checksum verification and refusal on mismatch, default
  destination `$HOME/.local/bin` (Windows `%LOCALAPPDATA%\rbd\bin`) or `--dir`, and a PATH hint.
- `.github/workflows/ci.yml`: lint and test on macOS, Linux and Windows (Windows required like
  the others), plus `test-linux` on the Ubuntu runner through Docker.
- `.github/workflows/release.yml`: triggers on a `v*` tag only, builds the five targets on a
  matrix, publishes a GitHub release with the five archives, the sorted `SHA256SUMS`,
  `install.sh` and `install.ps1` (eight files). The file is created; no tag, release or push is
  made in this step.
- `scripts/smoke.sh`: the end-to-end check on macOS, Linux and Windows (Git Bash): `init`,
  `create`, `ready`, `claim`, `sync` against a local bare remote, `rbd mcp` handshake. Takes the
  binary to test from `RBD_BIN` (default: the release binary) so a packaged binary can be checked.
- `CHANGELOG.md` (Keep a Changelog, one 0.1.0 entry with the command set and the ADR 0013 cuts);
  the README restructured around the getting-started path, with the sync model, worktree
  behaviour, MCP setup, limits and measured costs.
- PRD status line and the AGENTS.md status paragraph say v0.1 implemented, with "Windows CI: not
  yet run" until main is pushed and the Windows leg has run.

## Non-goals

- No LICENSE file, no `license` key in `Cargo.toml`, no licence choice for rbd's own code.
- No Homebrew tap, no winget or scoop manifest, no crates.io publish, no signing or notarization
  (ADR 0013).
- No `import` command, no bd migration.
- No change to any rbd command behaviour beyond the `--version` string and the workspace version.
- No `OWNER/REPO` guess: the constant stays the literal placeholder until the owner answers the
  comment on `rbd-kt5`.

## Anti-goals

- A release that claims Windows works before the Windows CI leg has run.
- An installer that installs a binary whose checksum did not match.
- Packaging that reaches the network: `dist` and `notices` run `--offline --locked`.
- A README whose getting-started section is a table of contents into reference sections.
- A release workflow that fires on a branch push or pull request, or that a push in this step
  could trigger.

## Constraints the owner set

- `OWNER/REPO` is one constant per install script (and the same placeholder in the README install
  line), so one edit fixes all of them.
- No licence for rbd's own code: README License section says "rbd has no license yet; it is not
  licensed for reuse until one is added." The archive ships `rbd`, `README.md`,
  `CHANGELOG.md` and `THIRDPARTY-NOTICES.md`; `dist` must not fail for lack of a `LICENSE` file,
  and a test must make `dist` fail when `THIRDPARTY-NOTICES.md` is missing.
- `THIRDPARTY-NOTICES.md` stays because relate (Apache-2.0) is linked statically; generate it
  from the dependency tree (name, version, licence; full licence text for every licence family
  named by a linked crate), offline and locked, and ship it in the archive.
- `dist` and `notices` run offline and locked; nothing reaches the network at build time except
  crates already fetched.
- Status wording: v0.1 implemented, "Windows CI: not yet run", no claim that Windows works.
- The `v*` tag workflow file is created only; nothing is tagged, released or pushed.
- The smoke script runs on macOS, Linux and Windows itself.
- Install scripts are published as release assets (eight files in the release: five archives,
  `SHA256SUMS`, `install.sh`, `install.ps1`); the README one-liners fetch them from
  `releases/latest/download/`, with the same `OWNER/REPO` constant; the version literal stays
  baked into each script and the version test stays.
- The `install.ps1` fixture test runs on `windows-latest` and `ubuntu-latest` in CI and fails
  (does not skip) when `pwsh`/`powershell` is missing there; it may skip locally.
- The README says the two cross-built archives (`aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`)
  are built in CI but not smoke-tested, and does not imply every archive was run.

## Calls made where the contract left room

**The packaging tool is a workspace crate, `crates/rbd-dist`.** A binary `rbd-dist` (`publish =
false`, not shipped in any archive) with the archive and notices logic in library functions so
tests drive them directly. It uses only pure-Rust crates: `sha2` (already in the tree), `tar`
and `flate2` with `default-features = false` (miniz_oxide backend), and `zip` with
`default-features = false, features = ["deflate"]` — no bzip2, zstd, openssl or other C code.
`crates/rbd-core/tests/no_c_dependency.rs` must keep passing. It is added to the workspace
members, and `Cargo.toml` / `mise.toml` / `AGENTS.md` (Where things are, Commands) name it.

**How `--target` reaches the task.** `mise run dist -- --target <t>` (mise appends extra
arguments to the task run line) and `RBD_TARGET=<t>` as the environment alternative; no target
means the host. The mise task is `cargo run --offline --locked --quiet -p rbd-dist -- dist`.
`mise run dist-linux` is a Docker wrapper (the `test-linux` pattern) that runs the same inside
`rust:<pinned version>` with `--platform linux/arm64` or `linux/amd64` chosen from the target;
inside the container `cargo fetch --locked` runs first (as `test-linux` fetches), then `cargo
run --locked -p rbd-dist -- dist`; the `dist` build itself is `--offline --locked` on host and
container alike, and the release workflow runs `cargo fetch --locked` before `mise run dist`.

**Archive layout.** A top-level directory `rbd-<version>-<target>/` holding `rbd` (`rbd.exe` on
Windows), `README.md`, `CHANGELOG.md` and `THIRDPARTY-NOTICES.md`, plus `LICENSE` when the
repository root has one; tar entries and zip entries carry that prefix. The install scripts extract
into a temporary directory and copy the binary into place; they do not execute it (the install
tests run the installed binary on Unix).

**`SHA256SUMS` format.** `sha256sum` text format: lowercase hex, two spaces, bare file name
(no directory), one line per `dist/rbd-*` archive, sorted by file name, written after each
archive is created (so a local `mise run dist` on the host target leaves a one-line file; a
second target adds its line). The release workflow assembles the five-line file in a final job
after downloading the matrix artifacts.

**Version stamping is a build script on `rbd-cli`.** The workspace version becomes `0.1.0`
(`Cargo.toml`, `Cargo.lock`). `crates/rbd-cli/build.rs` resolves the short commit as: the
`RBD_GIT_COMMIT` environment variable when set, else `git rev-parse --short HEAD` in the
repository root, else `unknown` (no git binary, no `.git`, any failure). It emits
`cargo:rustc-env=RBD_GIT_COMMIT=<value>` and the `rerun-if-changed` lines for `.git/HEAD` and
`.git/refs` when they exist. clap's `version` attribute uses
`concat!(env!("CARGO_PKG_VERSION"), " (", env!("RBD_GIT_COMMIT"), ")")`, so `rbd --version`
prints `rbd 0.1.0 (abc1234)`. The resolution helper lives in `crates/rbd-cli/src/commit.rs`,
included by `build.rs` and compiled into the binary only under `#[cfg(test)]` so its fallbacks
are unit-tested without a build.

**`THIRDPARTY-NOTICES.md` is generated by `rbd-dist notices` and committed.** It runs
`cargo metadata --offline --locked --format-version 1 --filter-platform <triple>` for each of the
five release targets, unions packages by (name, version), skips workspace members, and reads
`license` (or `license_file`, or `unknown`) and the licence text files beside each
`manifest_path` in the cargo registry source. Output is deterministic: a heading, a table of
`crate version licence` sorted by name then version, then one section per distinct licence text
used by any linked crate, for every licence family its licence expression names, listing the
crates that use it. A test compares the committed file with a fresh generation and fails when it
stale; a dist test verifies dist fails when the file is missing.

**`dist` fails on any missing input.** Before archiving, `rbd-dist dist` checks the binary,
`README.md`, `CHANGELOG.md` and `THIRDPARTY-NOTICES.md`; a missing one exits non-zero with a
message naming the file. A `LICENSE` file is optional: archived when the root has one, and its
absence never fails.

**Install script fetch mechanism.** Both scripts compute
`<base>/v<version>/<archive>` and `<base>/v<version>/SHA256SUMS` where `<base>` is
`RBD_RELEASE_BASE` when set (a plain directory path or a `file://` URL is read from disk; any
other value is used as the URL) and `https://github.com/OWNER/REPO/releases/download` otherwise.
The default version is the literal `0.1.0` baked in at packaging (`RBD_VERSION` overrides). The
checksum is verified before anything is installed; a mismatch removes the download and exits 1
with `checksum mismatch for <archive>`. A missing `SHA256SUMS` line for the archive is the same
refusal. The archive is extracted into a temporary directory that is removed on exit.

**`install.sh` details.** POSIX sh (`set -eu`), no bashisms. OS from `uname -s`: `Darwin` →
`apple-darwin`, `Linux` → `unknown-linux-gnu`; anything else refused. Machine from `uname -m`:
`arm64`/`aarch64` → `aarch64`, `x86_64`/`amd64` → `x86_64`; anything else refused. Checksum tool:
`sha256sum` when present, else `shasum -a 256`, else refuse. Download tool: `curl -fsSL` when
present, else `wget -qO`, else refuse (not needed for local paths). `--dir <path>` sets the
destination; otherwise `$HOME/.local/bin`. Prints `installed rbd <version> to <path>` and, when
the destination is not on `PATH`, the `export PATH="...:$PATH"` line. A `--help` prints usage.

**`install.ps1` details.** PowerShell 5.1+ compatible (`$ErrorActionPreference = 'Stop'`).
Architecture from `[Runtime.InteropServices.RuntimeInformation]::OSArchitecture`, falling back to
`$env:PROCESSOR_ARCHITECTURE` (`AMD64` → `X64`) where that type is unavailable: `X64` →
`x86_64-pc-windows-msvc`; anything else refused with a message (no arm64 Windows archive in
v0.1). Every refusal is a `Write-Error`, which terminates the script with a non-zero exit code
under `$ErrorActionPreference = 'Stop'`. Destination defaults to `%LOCALAPPDATA%\rbd\bin`, `-Dir`
overrides. Download via `Invoke-WebRequest` (or `Copy-Item` for local paths / `file://`). Checksum
with `Get-FileHash
-Algorithm SHA256`, compared case-insensitively; mismatch exits non-zero with the message and
removes the download. Prints the PATH hint with `setx`/session guidance when the destination is
not on `PATH`. Extract with `Expand-Archive`.

**CI workflow shape.** `.github/workflows/ci.yml` keeps the three-OS matrix and splits into
three jobs: `lint` (macOS, Ubuntu, Windows; `mise run lint`) and `test` (same matrix; `mise run
test`) — Windows entries are ordinary matrix entries, not allowed to fail — and `test-linux`
(Ubuntu only; `mise run test-linux`, which runs the suite in Docker). The smoke script runs as
part of `mise run test` through a Rust integration test that drives it (see below), so no extra
workflow step is needed.

**The smoke script is driven by a test and by hand.** `scripts/smoke.sh` uses only sh, git and
the rbd binary. `mise run smoke` runs it; the `RBD_BIN` variable selects the binary. The `rbd
mcp` handshake inside it sends the `initialize` request, the `initialized` notification and a
`tools/list` request as newline-delimited JSON on stdin and checks that the output names the
always-loaded tools; a `ready` tool call is checked too. On Windows it runs in Git Bash (present
on `windows-latest`), which is the "Windows" leg the acceptance means; no separate PowerShell
smoke script is written.

**Release workflow shape.** `.github/workflows/release.yml`: `on: push: tags: ['v*']` only;
`permissions: contents: write`; a `build` job with a five-entry matrix (`aarch64-apple-darwin`
and `x86_64-apple-darwin` on `macos-latest`, `x86_64-unknown-linux-gnu` on `ubuntu-latest`,
`aarch64-unknown-linux-gnu` on `ubuntu-latest` with `gcc-aarch64-linux-gnu` and the linker
environment variables, `x86_64-pc-windows-msvc` on `windows-latest`), each running
`mise run dist -- --target <target>` and uploading its archive as an artifact; then a `release`
job that downloads the artifacts into `dist/`, runs `rbd-dist sums` to write the sorted
`SHA256SUMS`, and creates the release for the pushed tag with eight files — the five archives,
`SHA256SUMS`, `install.sh` and `install.ps1` — using `gh release create` (the `gh` CLI is
preinstalled on the runners). No release is created in this step; the workflow file is
committed only.

**README structure.** New order: what it is (short) → status (v0.1 implemented; Windows CI not
yet run) → Getting started (install one-liner for Unix and PowerShell, `rbd init`, create,
ready, claim, close, sync, then "drive it from Claude Desktop" pointing at the MCP section) →
Sync model → Worktree and store layout → MCP setup (the existing snippet, unchanged) → the
command reference sections that exist today → Doctor, Export come before Limits and measured
costs → Limits (network file systems unsupported, unknown write outcome, no import, no licence,
macOS quarantine note for the unsigned archive, Windows CI not yet run, and that the
cross-built archives — `aarch64-unknown-linux-gnu` cross-built on x86_64 and
`x86_64-apple-darwin` cross-built on the arm64 runner — are built in CI but not smoke-tested
there; the README must not imply every archive was run) → Documentation,
Contributing, License (the owner's sentence). The existing command examples stay; they move
under "Command reference". The macOS quarantine note says the archive is unsigned and
not notarized, and gives the `xattr -d com.apple.quarantine` line after the first run is blocked.

**Measured costs section.** A table from the numbers already recorded: cold open 82 ms and
ready query 8.5 ms at 2,000 issues (41.3 MiB peak RSS), 317 ms and 39.8 ms at 10,000 (123.7 MiB);
successive step budgets (list and ready under 500 ms, sync under 10 s at 2,000 issues, prime
6,000 characters and under 500 ms, doctor under 2 s); the merge driver's ~231 ms per merged
note; the 2,000-issue sync's ~1.2 s; the binary size of the release binary as packaged
(measured on this machine and recorded in the README alongside the table). Values that are
budgets, not measurements, are labelled as budgets.

**Version in one place.** `0.1.0` lives in `Cargo.toml` (`[workspace.package] version`) and is
read by `rbd-dist` from `cargo metadata`; the install scripts carry the same literal as their
default `RBD_VERSION` and the README one-liner does not pin a version (the installer defaults
to the baked one). A test asserts the two literals match the workspace version.

**Status lines.** `docs/design/prd.md`'s Status line becomes "v0.1 implemented; Windows CI: not
yet run" with the date updated; `AGENTS.md`'s Status paragraph moves from "first milestone in
progress; steps 1-6 are in" to the v0.1 statement, listing step 7a, 7b, 7c, the same "Windows
CI: not yet run" caveat, and the new commands/tasks in Where things are and Commands. The PRD
milestone list mentions the ADR 0013 cuts as already recorded; no new ADR is needed (section 11,
ADR 0013 and the owner rulings cover the decisions; if the builder finds a departure, a new ADR
goes in the same change).

**Notices scope and licence-text fallback (from the builder check).** The notices list covers
the crates reachable from the shipped binary's normal (non-dev) dependency tree — what the
shipped binary links — read from `cargo tree -p rbd-cli --edges normal` for each of the five
release targets and unioned across them. `cargo tree` is the source of the set rather than the
resolve graph of `cargo metadata`, because workspace feature unification turns `rbd-cli`'s
dev-dependency on `rmcp`'s client features into normal edges of the resolve; `cargo metadata`
supplies the licence fields and manifest paths. Dev-only crates (test-only features, the `rmcp`
client) are not listed; `serde_norway` is a normal dependency through relate and is listed. When
a crate names a licence family but ships no licence file carrying that family's body beside its
`manifest_path` (the `relate-*` sub-crates, `rstar`, `saphyr`), a canonical copy of that family's
text embedded in `rbd-dist` is used. Sections are deduplicated by normalized text, so a canonical
text appears once with every crate that uses it, while a crate-specific text (an MIT licence with
its own copyright line) gets its own section.

**`rbd-dist` subcommands.** `dist [--target t]` runs `cargo build --release --offline --locked
[--target t]` and then packages the repository root; `package --root <dir> --binary <path>
--version <v> --target <t> --out-dir <dir>` does the packaging only (the fixture tests and the
missing-file checks drive this); `sums <dir>` writes the sorted `dist/SHA256SUMS` from the archives
present;
`notices` renders `THIRDPARTY-NOTICES.md`. Every cargo invocation the tool makes, the `cargo build`
that `dist` runs itself included, is `--offline --locked`.

**Release workflow preconditions.** Each matrix job runs `cargo fetch --locked` and, for a
target that is not the runner's host, `rustup target add <target>` before `mise run dist --
--target <target>`; the final release job (ubuntu-latest) also runs `cargo fetch --locked`
before `mise run sums`. That is what lets the tasks stay `--offline --locked` on a cold runner.

**Smoke test and the release binary.** The integration test drives `scripts/smoke.sh` with
`RBD_BIN` set to the debug binary cargo builds for the test (`CARGO_BIN_EXE_rbd`), so `mise
run test` stays debug-only on all three CI OSes. `mise run smoke` and the acceptance check on a
packaged binary run the script against `target/release/rbd` (the default `RBD_BIN`) and fail
with a clear message when that file is absent. The integration test does not build the release
profile.

**Install scripts live at the repository root and ship as release assets.** `install.sh` and
`install.ps1` sit at the root of the repository and are uploaded by the release job as release
assets, so the README one-liners read from the release, not from `main`:
`curl -fsSL https://github.com/OWNER/REPO/releases/latest/download/install.sh | sh` and the
PowerShell counterpart `irm https://github.com/OWNER/REPO/releases/latest/download/install.ps1 |
iex` — both written from the same `OWNER/REPO` constant as the scripts' internal constant (the
literal placeholder for now). The version literal stays baked into each script as its default
`RBD_VERSION` with the version test; the one-liners do not pin a version (latest release, whose
baked version is what gets installed). `scripts/smoke.sh` stays under `scripts/`.

## Build order (the slices)
### Slice 1 — version and the workspace

Bump the workspace version to `0.1.0` (and `Cargo.lock`), add `crates/rbd-cli/build.rs` and
`crates/rbd-cli/src/commit.rs`, wire the clap `version` string, and the version test.

### Slice 2 — `rbd-dist`: notices

Add the `crates/rbd-dist` crate with the metadata walk and the notices renderer; generate
`THIRDPARTY-NOTICES.md`; add the `mise run notices` task; add the staleness test and the
`no_c_dependency` check over the new deps.

### Slice 3 — `rbd-dist`: archive and sums

`dist` and `sums` subcommands, the missing-file check, the tar.gz and zip writers, and the
tests. Add `mise run dist` and `mise run dist-linux`; build the host archive for real once and
record its binary size and checksum verification.

### Slice 4 — install scripts

`install.sh`, `install.ps1`, the `OWNER/REPO` placeholder constant and the bead comment
(already posted), the fixtures and the tests against a local directory through
`RBD_RELEASE_BASE`.

### Slice 5 — smoke script

`scripts/smoke.sh` and its integration test; `mise run smoke`.

### Slice 6 — workflows, docs and wrap-up

`.github/workflows/ci.yml` restructure and `.github/workflows/release.yml`; `CHANGELOG.md`;
README restructure; PRD status line; AGENTS.md status, Where things are, Commands; `mise run
lint` and `mise run test`; commit with jj.

## Tests

- `--version` prints `rbd 0.1.0 (<7+ hex>)` or `rbd 0.1.0 (unknown)`; the commit helper returns
  `unknown` for a directory without `.git` and honours `RBD_GIT_COMMIT`.
- `rbd-dist notices` reproduces the committed `THIRDPARTY-NOTICES.md`; it carries the full licence
  text for every licence family named by a linked crate (relate and every Apache-2.0 crate
  included); no network (all commands run `--offline --locked`).
- `rbd-dist dist` on a fixture staging directory writes `dist/rbd-0.1.0-<target>.tar.gz` with
  the four files under the `rbd-0.1.0-<target>/` prefix, and a `SHA256SUMS` line that verifies;
  two archives give two sorted lines; a missing `THIRDPARTY-NOTICES.md` (or README, CHANGELOG,
  binary) fails with a message naming the file; no `LICENSE` is required; the Windows target
  produces a `.zip` with the same four files.
- The version literals in `install.sh` and `install.ps1` match the workspace version.
- `install.sh` against a local fixture directory through `RBD_RELEASE_BASE`: installs into
  `--dir`, the binary runs and prints the expected version, the PATH hint appears when the
  directory is not on PATH and is absent when it is; a tampered archive fails with `checksum
  mismatch` and leaves nothing installed; an unsupported OS or architecture is refused; a
  missing archive is refused.
- `install.ps1` against a local fixture directory: same cases. The test runs on `windows-latest`
  and `ubuntu-latest` in CI (pwsh/powershell is present there) and **fails** if the shell is
  missing in CI (`CI=true`); on a local machine without `pwsh`/`powershell` it may skip with a
  message.
- `scripts/smoke.sh` passes against the debug and release binaries: init, create, ready, claim,
  sync to a local bare remote (a second clone sees the issue after `rbd sync`), and the `rbd
  mcp` handshake lists the always-loaded tools.
- `no_c_dependency` still passes with `rbd-dist` in the workspace.

## Reminders

- Everything is committed with `jj`, not `git`; the repository root is a bare git repository
  and `main/` is the worktree and jj workspace.
- Nothing is pushed, tagged or released in this step; the workflow file is created only.
- `mise run lint` (fmt and clippy `-D warnings` on all targets) must pass before the slice is
  called done; new crate code is clippy-clean in release mode like the rest.
- Run tasks through mise, never raw cargo, except inside tests and helper scripts.
- Do not add a `LICENSE` file or a `license` key to any `Cargo.toml`.
- The bead comment on `rbd-kt5` asks the owner for `OWNER/REPO`; if the owner answers before
  this step finishes, fill it in everywhere and say so; otherwise leave the placeholder.
- AGENTS.md's Commands list and Where things are list mirror `mise.toml`; keep them in step.
- The `dist` and `notices` run lines use `--offline --locked`.

## What is left to the builder

- Exact crate versions for `tar`, `flate2` and `zip` (choose versions compatible with the pinned
  toolchain and the no-C-dependency test, fetch once, commit `Cargo.lock`).
- The `zip` feature set that keeps C code out; the test proves the tree.
- The release workflow's per-target Linux cross-linker env variables and the exact `gh release
  create` invocation.
- The README prose and the measured-costs table (fill in the binary size measured here).
- The exact order of `SHA256SUMS` writing when `dist` is run for several targets locally.

## Settled by the builder check

The builder check returned six questions; none needed the owner, and each was settled and
written into the calls above: the licence-text fallback for crates that ship no licence file
carrying the family's body (canonical text per family, deduplicated by text); the notices scope (normal
edges of the workspace members across the five targets, no dev-only crates); the smoke test's
binary (debug in `mise run test`, release via `mise run smoke`); the split between `rbd-dist
dist` (builds then packages) and `package` (packaging only, for fixtures); the release
workflow's fetch and `rustup target add` preconditions before the offline `dist` and `sums`
tasks; and the install scripts' location at the repository root.

## Owner rulings on review (2026-12-28)

Design approved with three changes, all written into this document and into
`docs/design/remaining-commands.md` section 11:

1. The install scripts ship as release assets, not fetched from `main`. The release job uploads
   eight files: the five archives, `SHA256SUMS`, `install.sh` and `install.ps1`. The README
   one-liners read from `https://github.com/OWNER/REPO/releases/latest/download/` (same
   `OWNER/REPO` constant); the version literal stays baked into each script and the version
   test stays.
2. The `install.ps1` fixture test runs on `windows-latest` and `ubuntu-latest` in CI and fails,
   not skips, when `pwsh`/`powershell` is missing there; it may skip on a local machine without
   it.
3. The README limits say the cross-built archives (`aarch64-unknown-linux-gnu` cross-built on
   x86_64 and `x86_64-apple-darwin` cross-built on the arm64 runner) are built in CI but not
   smoke-tested there, and do not imply every archive was run.
