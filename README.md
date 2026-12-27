# rbd (relate beads)

A small, graph-native issue tracker for AI-supervised development, built on [relate](https://github.com/relatedb/relate), Neo4j's embedded openCypher database.

rbd keeps the core of what [beads](https://github.com/steveyegge/beads) offers for agent workflows: issues, typed dependency edges, a computed list of what is ready to work on, claims, gates, memories and exchange through GitHub. Issues are stored as one markdown note each in a relate store, so the data is readable, diffable and mergeable with ordinary git, and relate answers the graph questions.

## Status

The command set of step 7a is built: issues, dependencies, claims, comments, human gates, wisps, memories, `prime`, `stats`, `doctor`, `export` and `sync`. The MCP server (`rbd mcp`) is built in step 7b. There is no installable archive yet; build from source with `mise run build` (the binary lands at `target/release/rbd`). Release packaging arrives in the next step.

## Quickstart

Run these from your project directory. The examples set `RBD_ACTOR=ada` so every change records the same actor; `--actor ada` works too.

```sh
export RBD_ACTOR=ada
rbd init --local --prefix rbd      # local-only; omit --local to use the project origin remote for sync
ISSUE=$(rbd create "Ship the quickstart" -d "Write the README.")
rbd show "$ISSUE"
rbd ready
```

`rbd init` exits 0 on a rerun and writes nothing; `--local` together with `--remote` is exit 2. `rbd create` exits 6 for an empty title and 2 for an unknown type or a priority outside 0-4.

### Comments

```sh
rbd comment add "$ISSUE" "First pass looks good."     # prints the comment id
rbd comment list "$ISSUE"
rbd show "$ISSUE" --comments                          # the same comments embedded in the issue
```

Comments are immutable `Comment` notes, each its own file, so two people commenting never touch the same note. `comment add` takes the write id rules (a full id or an exact bare hash) and exits 6 for empty or whitespace-only text, text over 65,536 bytes, or a wisp id; a missing issue exits 3. `comment list` takes the read rules (unique abbreviations are allowed).

### Gates

```sh
GATE=$(rbd gate add "$ISSUE" --reason "Owner review")
rbd gate list                                         # pending gates, oldest first
rbd blocked                                           # shows (gate: gate-...)
rbd gate resolve "$GATE"                              # exits 0; the issue is ready again
rbd ready
```

A human gate holds its issue until someone passes it; `gate list` hides passed gates unless `--all` is given. `gate add` exits 6 on a closed issue or a wisp, and 2 for any `--type` other than `human`. `gate resolve` exits 3 for a missing gate and is an idempotent success (exit 0) on a gate already passed.

### Wisps

A wisp is a scratch issue that stays on this machine: it is never in `ready`, `blocked`, `list`, `stats` or `export` (unless `--include-wisps`), and it is never pushed by `sync`.

```sh
WISP=$(rbd wisp create "Scratch idea" -t task)
rbd wisp list                                         # --all includes closed wisps
rbd wisp show "$WISP"
rbd wisp close "$WISP" --reason "not needed"          # a wisp closed again is a no-op
rbd wisp promote "$WISP"                              # prints <wisp> -> <new issue id>
SECOND=$(rbd wisp create "Disposable scratch")
rbd wisp delete "$SECOND" --yes
rbd wisp gc --age 24h                                 # dry run; add --force to delete
```

`wisp create` takes the same flags and validation as `create` minus `--parent` and `--external-ref` (empty title exit 6, unknown type or priority exit 2). `wisp delete` without `--yes` exits 2; `wisp gc --age` accepts only `<n>m`, `<n>h` or `<n>d` (anything else exits 2), and `in_progress` and `deferred` wisps are never candidates. A missing wisp id exits 3, and `wisp show` needs the full id or an unambiguous suffix of at least four characters after `-w-` (ambiguity exits 6).

### Memories

```sh
KEY=$(rbd remember "Always run tests through mise")   # prints the derived key
rbd remember "The build uses Rust 1.100.1" --key build-toolchain
rbd recall "$KEY"                                     # prints the text
rbd memories                                          # key: first line, newest first
rbd memories build                                    # case-insensitive filter over key and text
rbd forget build-toolchain
```

`remember` exits 6 for empty text, text over 2,048 bytes or an invalid `--key`; a single word that already looks like a key is exit 2 (`give an explicit --key to store a single word`). `recall` and `forget` exit 3 for a missing key.

### Session context and counts

```sh
rbd prime                                             # the briefing an agent loads once per session
rbd prime --lean                                      # compact, at most 700 characters; ignores --budget
rbd prime --budget 2000                               # trim the full mode to 2,000 characters
rbd stats                                             # issues, ready, gates, comments, memories, wisps
```

`prime` is deterministic (no clock, no timestamps) and read-only. `--lean` ignores `--budget`; the full mode's default budget is 6,000 characters. `prime` counts issues only, never wisps; `stats` reports issue counts that never include a wisp, plus a separate `wisps` line.

### Doctor

```sh
rbd doctor                                            # offline checks; exit 0 when no check is an error
rbd doctor --fix                                      # repair what is allowed; never deletes a note file
rbd doctor conflicts                                  # entries of conflicts.jsonl, oldest first
rbd doctor --clear-conflicts --yes                    # truncate conflicts.jsonl
```

`doctor` prints one line per check and a summary; its exit code is 6 when any check is an `error` (warnings do not change it). `--fix` takes the exclusive lock and leaves `data/` uncommitted; it refuses with exit 6 while a merge is in progress (`MERGE_HEAD` exists). `--clear-conflicts` without `--yes` exits 2, as does combining `doctor conflicts` with `--clear-conflicts`.

### Export

```sh
rbd export                                            # one JSON object per line on stdout
rbd export --output backup.jsonl                      # the same bytes written to a file
rbd export --include-wisps                            # include local-only wisps
```

The JSONL is a one-way exit, ordered by kind (`issue`, `gate`, `comment`, `memory`, `wisp`) then id, and uses bd's field names where they exist. `--format` other than `jsonl` exits 2; an `--output` path that cannot be created exits 1 and writes nothing. The JSONL is the data itself, so `--json` only wraps errors for `export`.

### Sync and closing work

```sh
rbd claim "$ISSUE"                                    # claim an open, ready issue
rbd release "$ISSUE"                                  # clear the claim; add --force for another actor
rbd close "$ISSUE" --reason "quickstart written"
rbd reopen "$ISSUE"                                   # clear closed_at, close_reason and the claim
rbd sync                                              # fetch, merge, validate, push
rbd sync --dry-run                                    # report what a sync would do, writing nothing
```

`claim` exits 4 when another actor holds the issue and 6 when the issue is not open and ready. `sync` publishes the store to the data branch (`rbd-data`) of the project remote; it exits 7 when the remote is unreachable, 4 when a push is rejected twice, and 6 when a merge leaves a path that needs a person. On a store created with `--local` there is no remote, so `rbd sync` exits 2 with `sync is unavailable (no remote configured)`.

### JSON output, global flags and exit codes

Every command accepts `--json`; success prints `{"ok":true,"data":...}` and failure prints `{"ok":false,"error":{"code","message","retryable","details"?}}`. The global flags are `--json`, `--dir <path>` (same as `RBD_DIR`) and `--actor <name>` (default `RBD_ACTOR`, then the git user name, else `unknown`).

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | unexpected failure |
| 2 | usage error |
| 3 | not found (issue, gate, wisp, memory key, store) |
| 4 | conflict (already claimed, status transition not allowed) |
| 5 | busy (could not take the store lock within the wait) |
| 6 | validation failed (bad id, invalid input, merge conflict needing a person; also `doctor` with an error check) |
| 7 | remote unavailable (retryable) |

### MCP server

`rbd mcp` serves the same store over the Model Context Protocol on stdio (rmcp 3.12.0), so an MCP host can drive rbd directly. It loads 14 tools (`ready`, `blocked`, `list`, `show`, `create`, `update`, `close`, `claim`, `dep`, `comment`, `context`, `stats`, `discover_tools`, `get_tool_info`); the rest sit behind `discover_tools` / `get_tool_info` and stay callable by name. The initial `tools/list` is 7,101 characters of JSON (the budget is 12,000).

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

`env` names the store (`RBD_DIR`; Claude Desktop cannot set a working directory) and the actor (`RBD_ACTOR`; `claim` refuses `unknown`); `--dir` and `--actor` in `args` work too. A store that does not exist makes the server exit 3 before the handshake, so run `rbd init` once. A write handler that panics or is cancelled after the write began returns `outcome unknown: read the issue before retrying` — read the issue before retrying. `doctor` carries `destructiveHint` for all calls (it can write with `fix` or `clear_conflicts`), so a host may ask for confirmation even for a plain check. A host that sets `RBD_MCP_PANIC_TOOL=<tool name>` makes that tool's handler panic (the test seam for the outcome-unknown message). Nothing but protocol frames goes to stdout; diagnostics go to stderr.

Manual check:

1. Register the server in Claude Desktop and restart it.
2. Confirm the 14 always-loaded tools are listed; the 19 hidden tools are not (call `discover_tools` to find them, or call one by name).
3. Call `context` and check the briefing carries the store's counts.
4. Call `ready`, then `claim` an issue and confirm it leaves `ready`.

## Documentation

- [Product requirements](docs/design/prd.md)
- [Implementation specification](docs/design/implementation-spec.md)
- [Architecture decision records](docs/ADRs/)

## Contributing

Read `AGENTS.md` first. It describes the conventions, including when a change needs an architecture decision record.

## License

Not yet chosen.
