# Step 7b: the MCP server (`rbd mcp`, stdio) — implementation design

Status: agreed in chat with the owner (bead `rbd-1gc`, molecule `rbd-mol-aaz`), 2026-12-27.

The contract is already written and accepted: `docs/design/remaining-commands.md` section 10
(the MCP server contract), ADR 0012 (`rmcp`, stdio only, `spawn_blocking`, tool set, `confirm`,
paging, error mapping) and `docs/design/implementation-spec.md` section 9. Everything that
touches the store follows ADRs 0009 (the lock), 0010 (the failure envelope), 0005 (id shapes) and
0013 (v0.1 scope cuts). This document does not restate those semantics. It records why the step
exists, the owner's constraints, the calls made where the contract left room, the build order, the
test list and what is left to the builder.

The workspace this lands in is based on the main tip after step 7a (`8aefdd3` and later, where
`rbd doctor` and `rbd prime` exist); not on spike 0.

## Intent and why

`rbd mcp` is for agents that have no command line access: a host (Claude Desktop first) starts
`rbd mcp` as a child process and the agent works the store through tools alone — no shell, no
`cd`, no `rbd` binary it can run. The graph and every rule stay in `rbd-core`; the server is the
second front door over the same core functions and the same JSON shapes as the CLI, so nothing an
agent does through MCP can behave differently from the CLI.

Two things follow from "no shell" and shape the work:

- The 14 always-loaded tools must carry the ordinary loop on their own (`ready` → `show` →
  `claim` → `comment`/`update` → `close`), because nothing tells a shell-less agent to go looking
  further. The hidden tools are the long tail, reached through `discover_tools` / `get_tool_info`.
- A host starts the server with its own working directory. Claude Desktop cannot set a cwd but can
  set `env` and `args`, so the store and the actor must be reachable without a shell doing `cd` or
  `export`: `rbd mcp` keeps the CLI's global `--dir` and `--actor` flags and still reads `RBD_DIR`
  and `RBD_ACTOR`, and the README snippet uses the environment variables.

## Goals

- `crates/rbd-mcp` is a real server: `rbd mcp` starts it on stdio, one current-thread tokio runtime,
  every handler calls `rbd-core` inside `tokio::task::spawn_blocking`.
- The 14 always-loaded tools of contract section 10, the hidden tool set behind `discover_tools` /
  `get_tool_info` with `include_hidden` on `tools/list`, `confirm: true` for the destructive tools,
  the `rbd://prime` resource, the `prime` prompt and the two-sentence server instructions.
- Results and errors map exactly as contract section 10 says: `structuredContent` = the CLI's
  `data`, one compact-JSON text item; failures `isError: true` with the envelope's `error` object.
- Workspace and actor resolution identical to the CLI, resolved once at startup; a missing store
  exits 3 with the message on stderr before the handshake. Nothing but protocol frames on stdout.
- Every test of contract section 10's test paragraph, plus the owner's additions below, green
  under `mise run ci` on macOS and Linux; `no_c_dependency.rs` still passes.
- The README carries the Claude Desktop registration snippet and a short manual checklist.
- ADR 0012's Evidence filled in: verified `rmcp` version, binary size delta, Windows build result
  (or `Windows: not yet run`), and the measured initial `tools/list` size.
- Any deviation from contract section 10 lands in `docs/design/remaining-commands.md` in the same
  change (the 7a rule); a changed ADR decision needs a new ADR.

## Non-goals

- HTTP, SSE, auth, TLS, or any transport other than stdio (ADR 0012).
- A raw Cypher tool, or starting relate's own server (PRD, contract section 10).
- Changing `rbd-core`: no tool may need a new core function shape; if one does, the tool adapts.
- The CLI's `--limit` growing a `--cursor` (the CLI keeps `--limit` only).
- Release packaging, install scripts, the real-client run as an acceptance gate (the owner's).
- Claude Desktop beyond the README snippet and the design checklist.

## Anti-goals

- Two mappings of the same operation: a tool that builds its JSON shape instead of serializing the
  core result the CLI serializes.
- A server that holds a lock or an open database between calls.
- `tools/list` advertising a tool whose schema disagrees with its handler (`get_tool_info` must be
  derived from the same Rust types as the handler).
- A test that talks to the real `rbd` binary's stdout with anything but protocol frames, or a
  "concurrent writer" test that passes because the server was idle.
- Weakening the tool-count or token budget silently to make a test pass.

## Constraints the owner set

1. **Base on the main tip.** The workspace is based on the current main tip (step 7a and later),
   not spike 0; `rbd doctor` and `rbd prime` exist before planning starts.
2. **Claude Desktop is a snippet and a checklist.** The README carries the registration snippet
   with `RBD_DIR` and `RBD_ACTOR` in `env`; the design doc carries a short manual checklist
   (register, list tools, `context`, `ready`, `claim`). The real-client run is the owner's, not an
   acceptance gate.
3. **Token budget.** The initial `tools/list` is 14 tools and under **12,000 serialized
   characters**. Measure first. If the measurement makes that unrealistic, record the number as a
   comment on `rbd-1gc` and do not loosen it silently.
4. **Extra tests:**
   - a handler panic returns `isError` with code `unexpected` and the message
     `outcome unknown: read the issue before retrying`;
   - the annotations per tool: read tools `readOnlyHint: true`, `sync` the only `openWorldHint:
     true`, the confirm-required tools `destructiveHint: true`;
   - the server holds no lock between calls: a CLI writer succeeds while the server is idle and
     while it serves reads.
5. **No C dependency.** `crates/rbd-core/tests/no_c_dependency.rs` must still pass (the tree stays
   free of `parquet` and `zstd-sys`; `rmcp` keeps default features off). If Windows CI has not run
   when this lands, ADR 0012's Evidence says `Windows: not yet run`.
6. **Deviations go in the contract.** Deviations from `remaining-commands.md` section 10 are
   written into that document in the same change, as in 7a.

## Calls made where the contract left room

The owner can overturn any of these while reading.

- **Flags on `rbd mcp`.** `rbd mcp` is a plain subcommand of the existing CLI, so the global
  `--json`, `--dir` and `--actor` flags already parse. `--dir` and `--actor` are honoured the same
  way as everywhere else (`RBD_DIR`, `RBD_ACTOR` still apply, and the flag wins). `--json` is
  meaningless for the server and is refused with exit 2 rather than silently ignored. The actor is
  resolved once at startup and used for every write; `claim` still refuses it when it resolves to
  `unknown`, with the core's own message.
- **`context` shape.** The tool `context` takes `mode` (`lean` or `full`, default `full`) and
  returns the CLI's `prime --json` `data` unchanged as `structuredContent`; that data already
  carries the exact prime text in its `text` field (`PrimeOutput`), so the text and the data are
  one object and cannot drift. The message text item is the same compact JSON (not the raw prime
  text), keeping the one result rule of contract section 10. `mode: lean` is `prime --lean`.
- **`export` shape and cap.** `export` takes `include_wisps` (bool, default false) and returns
  `structuredContent` = `{"format": "jsonl", "text": "<JSONL, newline after each line>",
  "truncated": <bool>}`. The cap is on the **whole serialized result as the client receives it** —
  `structuredContent` plus the duplicate compact-JSON text item, JSON escaping included (the text
  travels twice: plain in `structuredContent` and escaped once as a JSON string in the text item).
  `text` is cut at the last whole line that keeps that whole result under 1 MiB (1,048,576 bytes);
  `truncated` is true when lines were dropped. The test uses a store whose issues carry long,
  heavily escaped descriptions (quotes, backslashes, control characters) so the escaping is real,
  and asserts the whole result's byte length stays under the cap. The same object is the
  compact-JSON text item.
- **`include_hidden` on `tools/list`.** Carried in the JSON-RPC `params._meta` object as
  `{"include_hidden": true}`, the protocol's place for request metadata; absent or false gives the
  14 always-loaded tools. Hidden tools stay registered and callable by name either way. This is
  the MCP-spec-clean channel if `rmcp` exposes it (its own server may instead need a
  list-tools handler with `_meta`); the builder confirms which `rmcp` API the pinned version has
  and, if no meta reaches the handler, records the mechanism it used in ADR 0012's Evidence and in
  contract section 10.
- **Paging.** `list`, `ready` and `blocked` take `limit` (default 50, maximum 200 — a limit above
  200 or 0 is a `usage` error) and `cursor` (opaque base64 of the next offset). Malformed base64
  or a non-numeric offset is a `usage` error. The result is `{"items": [...], "next_cursor":
  <string|null>}`; `next_cursor` is null on the last page. `blocked` items keep the CLI's
  `reasons` field. `ready`/`blocked`/`list` share one paging helper so the three cannot diverge.
- **`dep` and `comment` are one tool each with an `action`.** `dep` takes `action` (`add` | `rm` |
  `list`) with `from`, `type`, `to` for `add`/`rm` and `id` for `list`; `comment` takes `action`
  (`add` | `list`) with `issue` and `text` (for `add`) or `issue` (for `list`). A missing or
  mismatched argument for the action is a `usage` error. Their results are the CLI's `data` for the
  matching subcommand.
- **`stats` and `context` are read-only; `show` takes `comments` (bool, default false), matching
  the CLI's `--comments`.** Tool argument names mirror CLI flags with `--` removed and `-` replaced
  by `_` (contract section 10), so `close` takes `reason`, `create` takes `type`, `priority`,
  `description`, `design`, `acceptance`, `notes`, `parent`, `label` (repeated), `external_ref`.
- **`doctor`** takes `fix`, `stale_days`, `conflicts` (bool), `clear_conflicts` (bool). `fix: true`
  or `clear_conflicts: true` requires `confirm: true`, so `doctor` is annotated `destructiveHint:
  true` (contract section 10 names `doctor` with `fix` or `clear_conflicts` among destructive
  tools; the annotation is per tool, so `doctor` carries it for all calls). The `confirm` check
  runs before any work: missing or false `confirm` is a `usage` error and nothing is written.
- **`wisp_gc`**: `force` false (dry run) needs no `confirm`; `force: true` needs `confirm: true`.
  `wisp_delete` and `forget` always need `confirm: true`.
- **Annotations by tool — always stated, never defaulted.** MCP defaults `destructiveHint` and
  `openWorldHint` to true, so every tool sets all three hints explicitly: `readOnlyHint: true` for
  `ready`, `blocked`, `list`, `show`, `context`, `stats`, `discover_tools`, `get_tool_info`,
  `gate_list`, `wisp_list`, `wisp_show`, `recall`, `memories`, `export` (with `destructiveHint:
  false`, `openWorldHint: false`); `openWorldHint: true` for `sync` only (the one tool with it, the
  rest state `openWorldHint: false`); `destructiveHint: true` for `forget`, `wisp_delete`,
  `wisp_gc`, `doctor` (it can write with `fix`/`clear_conflicts`; an annotation is per tool, so
  `doctor` is not marked read-only, `openWorldHint: false`); every other tool is `readOnlyHint:
  false`, `destructiveHint: false`, `openWorldHint: false`. `idempotentHint` is the builder's call.
  The per-tool table is in the test and is checked against the server's own list output.
- **Outcome unknown.** If the `spawn_blocking` task for a write panics or is cancelled after the
  call started, the handler answers `isError` with code `unexpected`, `retryable: false` and the
  message `outcome unknown: read the issue before retrying` (contract section 10). A panic before
  any write is impossible to distinguish inside the handler, so the message is the same for every
  panicking write tool; read tools map a panic to `unexpected` with the panic text summarised to
  one line. The README's limits note says the same in one sentence, and adds that `doctor` carries
  `destructiveHint` for all calls, so a host may ask for confirmation even for a plain check.
- **No lock between calls.** Each handler opens the store exactly like the CLI (`with_store_read`
  or `with_store_write`), and the handle is dropped before the handler returns. The server keeps
  the resolved `where` output and the actor in its state and nothing else — no `Connection`, no
  `LockGuard`, no cached store.
- **Server instructions.** Two sentences naming `context` and `discover_tools` (contract section
  10), in the server's `instructions` field; exact wording is the builder's.
- **`rbd://prime` resource and `prime` prompt.** The resource's text is the lean prime text
  (`prime --lean`); the prompt's single user message is the full prime text. Both are read-only and
  resolve the store at call time under the shared lock only (no startup snapshot).

## Claude Desktop (README snippet and manual checklist)

The README gains a short section after the quickstart. The snippet, with the binary path and store
path as placeholders:

```json
{
  "mcpServers": {
    "rbd": {
      "command": "/absolute/path/to/rbd",
      "env": {
        "RBD_DIR": "/absolute/path/to/project/.rbd",
        "RBD_ACTOR": "ada"
      }
    }
  }
}
```

`env` names the store (Claude Desktop cannot set a working directory) and gives the agent an actor
that is not `unknown` (`claim` refuses `unknown`). `--dir` / `--actor` in `args` work too. A store
that does not exist makes the server exit 3 before the handshake; create it once with `rbd init`.

Manual checklist (the owner's run against the real client; not an acceptance gate):

1. Register the snippet in Claude Desktop's config and restart the app.
2. The server shows as connected; `tools/list` shows the 14 always-loaded tools.
3. Ask for the session context (`context`) — the prime text comes back.
4. Ask what is ready (`ready`) — the open, unblocked issues come back.
5. Ask to claim one issue (`claim`) — the issue shows `assignee`/claim fields set to `RBD_ACTOR`;
   a second claim by the same actor is an idempotent success.

## Build order (the slices)

Each slice is a self-contained change with green `mise run ci` on macOS and Linux.

### Slice 1 — the crate, the process and the handshake

- `rmcp` pinned (exact version) with default features off and `server`, `macros`, `transport-io`,
  `schemars`; `tokio` with `rt`, `macros`, `io-std`; `rmcp` client with
  `transport-child-process` as a dev-dependency. Record the version in ADR 0012's Evidence.
- `crates/rbd-mcp`: one current-thread runtime, stdio transport, startup resolution through
  `rbd_core::resolve_store` (`ResolveRequest` from cwd, `--dir`/`RBD_DIR`, `--actor`/`RBD_ACTOR`),
  exit 3 before the handshake when no store resolves (message on stderr, stdout empty).
- `rbd mcp` in `rbd-cli`: parses the global flags, refuses `--json` with exit 2, calls
  `rbd_mcp::run`.
- Tests: handshake with `rmcp`'s client over `transport-child-process`; stdout carries only frames
  (a failing startup leaves stdout empty); a missing store exits 3; `no_c_dependency` still green
  (the lock file is updated once).

### Slice 2 — the read tools, paging, the token budget

- `ready`, `blocked`, `list`, `show`, `context`, `stats` as always-loaded tools; `spawn_blocking`
  around every core call; the result and error mapping helper shared by all tools.
- Paging helper and the `limit`/`cursor` surface for `list`, `ready`, `blocked`.
- Tests: each read tool against a real store (shape equals the CLI's `--json` `data`); error
  mapping for `not_found`; paging across 120 issues (all three tools, a bad cursor, a limit over
  200, the last page's null cursor); a handler panic on a read is `unexpected`.
- **Measure the initial `tools/list` serialized size** and enforce the 12,000-character budget in
  a test (see the budget note below).

### Slice 3 — the write tools

- `create`, `update`, `close`, `claim`, `dep`, `comment` with the shared result/error mapping and
  the `usage` checks on action arguments.
- The outcome-unknown mapping for panicking write handlers.
- Tests: a create → claim → comment → close round trip over the protocol; `busy` mapping with a
  held lock and `RBD_LOCK_WAIT_MS=100`; `conflict` mapping (claim by the wrong status); `claim`
  refuses `unknown`; the panic test returns `isError` with `unexpected` and the exact message.

### Slice 4 — discoverability, annotations, resource and prompt

- `discover_tools` (optional `query` substring filter) and `get_tool_info` (the input JSON Schema
  from the same Rust types as the handler, plus a one-line description); the 14-tool initial list
  and `include_hidden` on `tools/list`.
- The annotation table; the `rbd://prime` resource; the `prime` prompt; the server instructions.
- Tests: the 14-tool initial list; `include_hidden` returns everything; `discover_tools` and its
  `query` filter; `get_tool_info` for a hidden tool then a call to it; the annotations per tool;
  the resource and the prompt answer with the prime text.

### Slice 5 — the hidden tools, `confirm`, the export cap

- `reopen`, `release`, `gate_add`, `gate_list`, `gate_resolve`, `wisp_create`, `wisp_list`,
  `wisp_show`, `wisp_close`, `wisp_promote`, `wisp_delete`, `wisp_gc`, `remember`, `recall`,
  `memories`, `forget`, `sync`, `doctor`, `export` — each the matching core call under
  `with_store_read`/`with_store_write`.
- `confirm: true` on `forget`, `wisp_delete`, `wisp_gc` with `force`, `doctor` with `fix` or
  `clear_conflicts`; `export`'s 1 MiB cap with `truncated`.
- Tests: a destructive tool without `confirm` is a `usage` error and writes nothing; with
  `confirm: true` it does the work; `wisp_gc` without `force` needs no `confirm`; `export` over
  the cap sets `truncated: true` and keeps whole lines; a hidden tool called by name without
  discovery works; `sync` is the only `openWorldHint`.

### Slice 6 — concurrency, the README, the evidence

- Tests: the server holds no lock between calls — a CLI write succeeds while the server is idle and
  while it serves reads; a CLI writer and the server writing in turn leave the store consistent;
  the step 5 lock is the only serialisation point (the server never exits 5 under normal load).
- README: the Claude Desktop snippet, the limits sentence (outcome unknown; a missing store exits
  3 before the handshake; `doctor` carries `destructiveHint` for all calls, so a host may confirm
  even a plain check), and the manual checklist reference.
- ADR 0012 Evidence: verified `rmcp` version, binary size delta (before/after `rbd mcp`),
  `Windows: not yet run` unless the Windows CI leg has run, the measured initial `tools/list`
  size, and any mechanism deviation for `include_hidden`.
- Contract section 10 corrected for every call made here that departs from its text
  (`remaining-commands.md` in the same change), and `implementation-spec.md` section 9 if needed.

## The token budget

The initial `tools/list` holds the 14 always-loaded tools and must serialize to under 12,000
characters (the JSON of the `result.tools` array as the client receives it, compact). The test
measures that JSON — with descriptions and input schemas — and fails over the budget. The measured
number is recorded in ADR 0012's Evidence and in the README's MCP section as text, not left in a
test alone. If the measurement says the 14 tools cannot fit under 12,000 characters without losing
a description or a schema field that matters, the number is reported as a comment on `rbd-1gc` and
the owner decides; the budget is not raised silently. If `rmcp` adds a fixed per-tool envelope that
makes the count meaningless on its own, the measurement says what it counted.

## Reminders

- The CLI's `--json` `data` is the tool's `structuredContent` — serialize the core result with the
  same `Serialize` types the CLI uses (`Digest`, `FullIssue`, `Stats`, `PrimeOutput`, `Comment`,
  `Gate`, `Wisp`, `GcOutcome`, `PromoteOutcome`, `SyncOutcome`, `DoctorReport`, ...). The
  `Envelope` wrapper is the CLI's; the server does not wrap success, and on failure emits the
  `ErrorBody` itself (`Error::body()`).
- `Error::code()`, `Error::message()`, `Error::retryable()`, `Error::body()` are the only mapping
  from a core error to the wire — no new code strings, no new exit codes.
- Nothing goes to stdout except frames; diagnostics go to stderr (`tracing` is not required; a
  plain `eprintln!` on a fatal startup error is enough, and the `rmcp` stdio transport owns stdout).
- `no_c_dependency.rs` runs `cargo tree --workspace --target all --offline --locked`; adding
  dependencies to `rbd-mcp` means updating `Cargo.lock` in the same change, and the tree must
  still contain neither `parquet`, `zstd-sys`, nor anything else C.
- Every write goes through `with_store_write`, so it inherits the `MERGE_HEAD` refusal (exit 6) and
  the exclusive lock; every read through `with_store_read`. The lock wait is the core's
  (`RBD_LOCK_WAIT_MS`), so `busy` comes out as exit-5's error code `busy`, retryable.
- Tests: the protocol tests (the `rmcp` client over `transport-child-process` driving the built
  binary) live in `crates/rbd-cli/tests/`, where `env!("CARGO_BIN_EXE_rbd")` and `common/mod.rs`
  already are; `crates/rbd-mcp` keeps unit tests only (tool schemas, paging helper, cursor
  encoding, the `{"value": ...}` wrapper, description lengths).
- `crates/rbd-mcp` is the only new code; `rbd-core` changes only if a needed call has no core
  function, and then it is a small `pub` addition, not a new shape.

## What is left to the builder

- Module layout inside `crates/rbd-mcp` (one module per tool group, a shared result/error helper,
  the tool macro ergonomics of the pinned `rmcp`), and the exact `rmcp` API shape for `_meta` and
  for list-tools filtering.
- The wording of the two-sentence server instructions and each tool's one-line description, within
  the character budget.
- The exact cursor encoding details beyond "opaque base64 of the next offset".
- The panic-capture mechanism for the outcome-unknown test (a dev-only tool or a test-only
  handler injected under `cfg(test)` are both fine; the production path must map a panicking
  `spawn_blocking` join error to the exact message).
- Commit size inside each slice.

## Settled by the builder check
A fresh builder read this document and the contract and asked five questions. None needs the
owner: each is settled here, and the ones that touch the wire are recorded in contract section 10
in the same change that builds them.

1. **`structuredContent` when the CLI's `data` is not a JSON object.** MCP requires
   `structuredContent` to be an object, and `rmcp` 3.12 strips a non-object value for peers on an
   older protocol (Claude Desktop among them), leaving only the text. So the one rule is: when
   the CLI's `data` is an object, `structuredContent` is that object unchanged; when it is an
   array, `null` or a number (`comment list`, `gate_list`, `wisp_list`, `memories`,
   `discover_tools`, `doctor` `conflicts`, `doctor` `clear_conflicts`, `forget`), it is
   `{"value": <data>}` — one wrapper for every such result, so the value cannot drift from the
   CLI's data. The text item is always the compact JSON of `structuredContent`. This is a
   contract deviation and goes into section 10. Paging's `{"items", "next_cursor"}` is already a
   wrapper and is unchanged.
2. **`doctor`, `doctor conflicts`, `clear_conflicts` and `sync` lock internally.** Those core
   functions take the store path and take their own lock (sync's is phased and released across
   fetch and push), so their handlers call them directly with the resolved store and do not wrap
   them in `with_store_read`/`with_store_write`; that reminder covers the `Connection`-based
   operations only. Each call releases its lock before it returns, so the no-lock-between-calls
   property holds for these too.
3. **`discover_tools` and `get_tool_info`.** `discover_tools` enumerates the 19 hidden tools only
   (the always-loaded ones are already in `tools/list`), in registration order (the order listed in
   contract section 10), as `[{name, summary}]`; `query` filters case-insensitively on a substring
   of the name or the summary, and no match is
   `{"value": []}` (success, not an error). `get_tool_info(name)` returns `{name, description,
   input_schema}` and accepts any registered tool name, hidden or always-loaded; an unknown name
   is `not_found`.
4. **`doctor` modes and combinations.** `conflicts: true` returns the conflict record array;
   `clear_conflicts: true` returns the cleared count; otherwise the `DoctorReport`. The CLI's
   refusals are `usage` errors here too: `conflicts` with `fix` or `stale_days`, and
   `clear_conflicts` with `fix`, `stale_days` or `conflicts`. `clear_conflicts` needs
   `confirm: true` (it plays the role of `--yes`), `fix: true` needs `confirm: true`. A report
   whose checks carry errors is a **successful** call (`isError: false`) carrying the report; the
   CLI's exit 6 is a CLI convention and is not the MCP outcome.
5. **Hint flags are stated explicitly.** `destructiveHint` and `openWorldHint` default to true in
   MCP, so "neither hint set" would have advertised every write tool as destructive and
   open-world. Every tool states all three hints as in the annotation table above.

One correction to the contract follows from these: contract section 10's "No tool returns a bare
string" stays, and its `structuredContent` sentence gains the `{"value": ...}` rule for
non-object results; the `discover_tools` shape and the annotation defaults are spelled out there
too.
