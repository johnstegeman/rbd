# 0012. The MCP server uses rmcp, stdio only

Status: accepted (step 7 design).

## Context

`rbd mcp` is a second front end over `rbd-core` (PRD, spec section 9). The protocol layer is either the official Rust SDK (`rmcp`, modelcontextprotocol/rust-sdk) or hand-written JSON-RPC. `rbd-core` is synchronous; `rmcp` is async on tokio.

## Decision

- Use `rmcp` with default features off and `server`, `macros`, `transport-io` (plus `schemars`) on. No HTTP, auth or TLS features, so no extra C or TLS dependency enters the tree (`no_c_dependency.rs` keeps guarding this).
- Pin the exact version in `Cargo.toml`; the build bead records the version it verified in Evidence below.
- Run one current-thread tokio runtime in `rbd mcp`; every tool handler calls `rbd-core` in `spawn_blocking`.
- Dev-dependency: `rmcp` client with `transport-child-process` for the integration tests.
- Fallback: if `rmcp` fails to build on any of the five release targets or adds a C dependency, hand-roll JSON-RPC over stdio and supersede this ADR.

## Evidence

docs.rs shows `rmcp` as the official SDK, at 3.x, with `server`, `macros`, `transport-io` and `schemars` features and HTTP/auth behind separate features. Owner chose it over a hand-rolled server. The bullets below record what was verified at build: the version, binary size delta, token count, platform results and the `include_hidden` mechanism.

- Verified at build (step 7b, slice 1, 2026-12-27): `rmcp = "=3.12.0"` resolves from crates.io and the stdio handshake passes with the `rmcp` client on macOS. crates.io showed 3.17.0 as latest; 3.12.0 is the exact version the design and the builder check were done against. Size delta, Windows and the token count are in the bullets below.
- `include_hidden` on `tools/list` (step 7b, slice 4, 2026-12-27): the flag travels in the JSON-RPC `params._meta` object as the design says. In `rmcp` 3.12 the request serde layer (`model/serde_impl.rs`) moves a request's `params._meta` into the request's extensions before the handler runs and strips it from `PaginatedRequestParams`, and the service hands it to the handler as `RequestContext.meta`; `list_tools` therefore reads `context.meta`, not `request.meta`. The wire shape is unchanged.
- Binary size, release build of `rbd-cli` on macOS arm64: before 37,656,368 bytes (main at 8aefdd3, the pre-MCP checkout, so the delta is the whole MCP work), after 41,408,800 bytes (this workspace), delta 3,752,432 bytes.
- Initial `tools/list`: 14 tools, 7,101 serialized characters (budget 12,000); every argument struct carries `#[serde(deny_unknown_fields)]`, so each schema states `additionalProperties: false` (an unknown argument key is a `usage` error, not a silent no-op).
- Linux: `mise run test-linux` green (Docker, rust 1.100.1). Windows: not yet run.
- `include_hidden`: `params._meta.include_hidden` on `tools/list` (mechanism above).

## Consequences

- Protocol drift (spec revisions, resources, prompts) is the SDK's job.
- The binary gains tokio and rmcp; startup and size are measured once and recorded here.
- Tool schemas derive from Rust types via `schemars`, so `get_tool_info` cannot drift from the handlers.
