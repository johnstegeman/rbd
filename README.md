# rbd (relate beads)

A small, graph-native issue tracker for AI-supervised development, built on [relate](https://github.com/relatedb/relate), Neo4j's embedded openCypher database.

rbd keeps the core of what [beads](https://github.com/steveyegge/beads) offers for agent workflows: issues, typed dependency edges, a computed list of what is ready to work on, claims, gates, memories and exchange through GitHub. Issues are stored as one markdown note each in a relate store, so the data is readable, diffable and mergeable with ordinary git, and relate answers the graph questions.

## Status

v0.1 is implemented: the command set below, the MCP server (`rbd mcp`), release archives with
`SHA256SUMS` and the install scripts. CI runs on pushes to `main`, on pull requests and on
`workflow_dispatch`: `lint` on Ubuntu and Windows and `test` on Ubuntu on every change, with the
macOS and Windows tests only on manual dispatch or the `full-ci` pull-request label, and the
Cargo registry and `target/` cached per job. See [Limits](#limits) for what is still unrun or
unreleased.

## Getting started

### Install

macOS and Linux:

```sh
curl -fsSL https://github.com/johnstegeman/rbd/releases/latest/download/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/johnstegeman/rbd/releases/latest/download/install.ps1 | iex
```

`johnstegeman/rbd` is the single repository constant, at the top of `install.sh` and of
`install.ps1` and in the two lines above. The scripts verify the archive's SHA-256 against
`SHA256SUMS` and refuse a mismatch without installing anything. They copy the binary into
`$HOME/.local/bin` on macOS and Linux (`%LOCALAPPDATA%\rbd\bin` on Windows), or into the
directory named by `--dir <path>` (`-Dir <path>`), and print a PATH hint when that directory is
not on `PATH`. `RBD_VERSION` picks another version and `RBD_RELEASE_BASE` another download base.
Releases are published from `v*` tags; the latest is `v0.3.0`.

### Create a store

Run these from your project directory. The examples set `RBD_ACTOR=ada` so every change records the
same actor; `--actor ada` works too. `claim` refuses an unknown actor while other writes accept one.

```sh
export RBD_ACTOR=ada
rbd init --prefix rbd      # syncs through the project origin's rbd-data branch
```

`rbd init` creates the store in `.rbd/` beside the repository's git common directory, so every
worktree of the repository shares it, and exits 0 on a rerun without writing anything. Without
`--local` the store syncs through the project's `origin` remote (or the URL given as
`rbd init --remote <url>`); a repository with no `origin` gets a local-only store. `--local` asks
for a local-only store outright, and `--local` together with `--remote` is exit 2.

The store prefix is one or more segments of `a-z0-9` joined by single dashes (no leading,
trailing or doubled dash), at most 32 characters: `rbd`, `pi-rex` and `a-b-c` are valid. The
whole prefixes `gate` and `cmt`, and any prefix whose last segment is `w`, are reserved (they
would collide with gate, comment and wisp ids), and every prefix refusal is exit 2. Without
`--prefix`, the prefix is derived from the store parent directory name, lowercased, ASCII
letters and digits only, first 8 characters, falling back to `rbd` when that is empty or
reserved, so a dashed prefix comes only from an explicit `--prefix`:

```sh
rbd init --prefix pi-rex
```

The prefix is validated against that rule on every store open, so a store whose `config.yaml`
holds a prefix over 32 characters, a reserved prefix or a malformed one exits 2 on any command.
Existing single-segment stores and ids are unchanged, except an id of the old permissive shape
whose text after the prefix carries another dash — `my-proj-8qpl` in a store with prefix `my` —
which is now reported as a `bad_id` (the parsed prefix is `my-proj`).

### Work through an issue

```sh
ISSUE=$(rbd create "Ship the quickstart" -d "Write the README.")
rbd show "$ISSUE"
rbd ready
rbd claim "$ISSUE"
rbd close "$ISSUE" --reason "quickstart written"
rbd sync
```

`rbd create` prints the new id (it exits 6 for an empty title and 2 for an unknown type or a
priority outside 0-4), `rbd ready` lists the open issues that nothing blocks and no gate holds,
`rbd claim` takes the issue for the current actor, `rbd close` closes it with a reason (refusing
an issue held by an open blocker or a pending gate unless `--force` is given), and
`rbd sync` commits, merges and pushes the store (see [Sync model](#sync-model)). On a local-only
store there is no remote, so `rbd sync` exits 2 with `sync is unavailable (no remote configured)`.

In text mode `rbd show` prints a header line (`<glyph> <id> · <title>   [P2 · OPEN]`), the meta
lines (`Created by: … · Type: …`, `Created: … · Updated: …`) and upper-case sections
(`DESCRIPTION`, `DESIGN`, `NOTES`, `ACCEPTANCE CRITERIA`, `LABELS: …`, `METADATA`, the edge
sections); `rbd ready`, `rbd list` and `rbd blocked` print one row per issue
(`<glyph> <id> [P2] [task] - <title>` on a terminal, `<id> <state> p2 task <title>` when piped).
`--json` is unchanged. See [JSON output, global flags and exit codes](#json-output-global-flags-and-exit-codes).

### Drive it from an AI host

`rbd mcp` serves the same store over the Model Context Protocol on stdio; [MCP setup](#mcp-setup)
has the configuration snippet.

## Sync model

The store's vault is `.rbd/data/`, an independent git clone with its own `.git`, tracking the
`rbd-data` branch of the project remote. The project's own branches are never touched. `rbd sync`
runs the whole exchange:

1. Commit anything a command wrote in `data/` as `rbd: <actor> <timestamp>`.
2. Fetch `rbd-data`; if the remote has no such branch, push the local one and stop.
3. Merge the remote branch, run validation and checkpoint the store. A note changed on both sides
   is merged per field by `rbd merge-driver`, which git calls through the `merge.rbd.driver`
   configuration entry that `rbd init` registers in the data repository.
4. Push. A rejected push (another clone moved the branch) gets one fetch-and-merge retry; a second
   rejection is exit 4 (`remote moved twice; run sync again`).

Each issue, gate, comment and memory is one note file, so changes to different notes never conflict
in git. When both sides changed the same note, the driver keeps every field only one side changed
and, where both changed the same thing, takes the side with the later `updated_at` (status and
claim move as whole groups; equal clocks break the tie deterministically). Every conflict it had to
settle is appended to `.rbd/conflicts.jsonl`, which `rbd doctor conflicts` lists. Validation then
repairs what rbd can (stub nodes, cycles, a second parent, claim consistency); a case-only id
collision is settled earlier, in git's index before the store opens (the lowercase note wins, the
other is dropped and kept in `conflicts.jsonl`; see `docs/design/sync.md` §4.1 and ADR 0011). A
merge that leaves something a person must resolve stops `rbd sync` with exit 6 naming the path,
and the next `rbd sync` resumes there.

## Worktree and store layout

rbd keeps one store per workspace, shared by the primary checkout, every linked worktree and every
subdirectory. It asks git for the common git directory and puts the store in `.rbd/` beside it (for
a repository laid out as a bare container with worktrees such as `main/`, that is the container's
`.rbd/`). `rbd where` prints which store a directory resolves to: the store path, the data
checkout, the issue prefix, the `kind` (primary, linked_worktree, bare_repository, jj_workspace,
outside_repo) and `resolved_by` (explicit, walk_up, git_common_dir, extended_walk, jj_pointer).
`--dir <path>`, then `RBD_DIR`, overrides resolution and is used as is. Outside a git repository
the walk up stops at the home directory and never adopts `~/.rbd`.

```
.rbd/
  config.yaml          schema_version, prefix, remote (a name; empty when local-only), branch
  lock                 the advisory lock
  conflicts.jsonl      merge conflicts reported and not fatal
  .gitignore           contains *: the store never shows in the project's git or jj status
  data/                the relate markdown vault and a git working tree
    .git               its own single-branch repository: branch rbd-data of the project remote
    ontology.yaml      the committed vault ontology: labels and relationship types
    Issue/<id>.md, Gate/<id>.md, Comment/<id>.md, Memory/<key>.md
    Wisp/<id>.md       local only, never committed
    .relate/           relate's WAL and manifest: a disposable cache
```

Notes are written when the store closes, so every command opens the store, runs one short
transaction and closes it. `.relate/` is never committed; deleting it and reopening rebuilds the
store from the notes. A jj secondary workspace that is not a colocated worktree is resolved through
its `.jj/repo` pointer (rbd never runs `jj`); an unresolvable pointer exits 3 and says to run
`jj git colocation enable` or set `RBD_DIR`.

Issue and wisp notes keep the body in relate's four body properties: `description` is the bare
body and `design`, `acceptance` and `notes` render under a `## <name>` heading; a comment's or
memory's whole text is the note's `description`. A line that starts exactly `## ` and whose first
word folds (lowercase, then NFC) to one of those four names would be read as a section heading, so
every write gives it one leading space (ADR 0023). The escape is one-way: `show`, `export` and
every other reader return the stored text with the added space, and writing it back changes
nothing. A relate body error that still gets through is exit 6; a gate's `reason` is frontmatter
and is never escaped.

Concurrent commands, from one worktree or several, wait on `.rbd/lock`: a write takes it
exclusively, a read shared, and one wait deadline applies per command (`RBD_LOCK_WAIT_MS`
overrides it); a command that cannot take the lock in time exits 5.

Formulas are found outside the store: `RBD_FORMULA_PATH` (`:` between directories, `;` on
Windows), then `<store>/formulas/`, then `~/.rbd/formulas/`.

## MCP setup

`rbd mcp` serves the same store over the Model Context Protocol on stdio (rmcp 3.12.0), so an MCP host can drive rbd directly. It loads 14 tools (`ready`, `blocked`, `list`, `show`, `create`, `update`, `close`, `claim`, `dep`, `comment`, `context`, `stats`, `discover_tools`, `get_tool_info`); the rest sit behind `discover_tools` / `get_tool_info` and stay callable by name. The initial `tools/list` is 9,129 characters of JSON (the budget is 12,000); `ready` takes a `mol` parameter and `mol_pour`, `mol_show`, `mol_current` and `formula_list` are hidden tools.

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

`env` names the store (`RBD_DIR`; Claude Desktop cannot set a working directory) and the actor (`RBD_ACTOR`; `claim` refuses `unknown` while other writes accept it); `--dir` and `--actor` in `args` work too. The molecule tools read the formula search path from `RBD_FORMULA_PATH` (`:` on Unix, `;` on Windows), then `<store>/formulas/` and `~/.rbd/formulas/`. A store that does not exist makes the server exit 3 before the handshake, so run `rbd init` once. A write handler that panics or is cancelled after the write began returns `outcome unknown: read the issue before retrying` — read the issue before retrying. `doctor` carries `destructiveHint` for all calls (it can write with `fix` or `clear_conflicts`), so a host may ask for confirmation even for a plain check. No environment variable can make a tool panic. Nothing but protocol frames goes to stdout; diagnostics go to stderr.

Manual check:

1. Register the server in Claude Desktop and restart it.
2. Confirm the 14 always-loaded tools are listed; the 23 hidden tools are not (call `discover_tools` to find them, or call one by name).
3. Call `context` and check the briefing carries the store's counts.
4. Call `ready`, then `claim` an issue and confirm it leaves `ready`.

## Command reference

### Issues, types and metadata

```sh
ISSUE=$(rbd create "Ship the quickstart" -t story --set-metadata review.verdict=pending)
rbd update "$ISSUE" --set-metadata cost.agents.a.tokens=1200 --remove-metadata review.verdict
rbd show "$ISSUE" --json                             # carries "metadata": {...} after "labels"
rbd close "$ISSUE" --reason "done"                    # refused when blocked or gate-held
rbd close "$ISSUE" --force                            # close anyway when blocked or gate-held
```

Issue types are `task`, `bug`, `feature`, `epic`, `chore`, `decision`, `spike`, `story` and `molecule` (default `task`); an unknown type is exit 2. `molecule` is the root of a molecule (`rbd mol pour` is the supported way to make one; `create -t molecule` is accepted). `rbd close` refuses an issue held by an open `BLOCKS` blocker or a pending gate: exit 4 with `error.code` `blocked` and `details` naming `closed` and `refused` (`blockers`, `gates`); `--force` skips the check and leaves the gates alone. Open children get an entry in `warnings`, and a `warning:` line on stderr in text mode; `WAITS_FOR` and ancestors do not refuse. `close` and `reopen` take several ids in one transaction and one checkpoint; their `--json` data is `{"closed": [digest...], "refused": [], "warnings": [{"id", "children"}]}` and `{"reopened": [digest...], "refused": []}`.

Metadata is a flat string map on issues and gates, stored as one `meta.<key>` property per key. `--set-metadata k=v` is repeatable on `create` and `update` and splits at the first `=`; `--remove-metadata k` is repeatable on `update`. Keys match `^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*$` and are at most 128 bytes; values are UTF-8 strings at most 1,024 bytes; a node holds at most 256 keys (bad keys or values and the limit are exit 6; a value without `=` is exit 2). `show` and `export` carry `metadata` (`{}` when empty), after `labels` on issue and wisp lines. `update <gate-id>` with metadata flags writes a gate's metadata and accepts no other field on a gate id; wisps have no metadata (exit 2). A metadata call that changes nothing writes nothing. `update` with metadata flags only also succeeds on a closed issue, which stays closed with its `closed_at` and `close_reason` untouched (a no-op metadata call still moves nothing); any other field on a closed issue is exit 4 with `run rbd reopen first`, and metadata given alongside another field writes nothing at all.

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

A gate holds its issue until someone passes it, whatever its type: `human`, `timer` (with `--timeout 30m`), `gh:run` or `gh:pr` (with `--await-id 42`). rbd stores `type`, `timeout` and `await_id` and never evaluates them — an expired timer still holds, and there is no `gate check` or `gh` call — so callers resolve gates with `gate resolve`. `gate list` shows `timeout=` and a JSON-quoted `await_id=` after the usual fields when set, and hides passed gates unless `--all` is given. `gate add` exits 6 on a closed issue or a wisp and 2 for an unknown type or a missing or refused `--timeout` / `--await-id`. `gate resolve` exits 3 for a missing gate and is an idempotent success (exit 0) on a gate already passed.

### Molecules and formulas

```sh
rbd formula list                                      # every formula file on the search path
rbd mol pour superpowers-workflow --var topic="ship the widget" --unique-label ws:main
rbd mol show "$ROOT"                                  # steps in dotted order with needs and gates
rbd mol current                                       # the store's one unfinished molecule
rbd ready --mol "$ROOT"                               # only the steps of that molecule
rbd mol pour demo --file ./demo.formula.toml --dry-run
```

A formula is a TOML file (`<name>.formula.toml`) in a strict subset: `formula`, `description`, `version`, `type = "workflow"`, `[vars.<name>]` and `[[steps]]` (`id`, `title`, `description`, `type`, `priority`, `labels`, `needs`, `[steps.gate]` with `type` (`human`, `timer`, `gh:run` or `gh:pr`) and optional `timeout` and `await_id` under ADR 0020's rules). Any other key, a gate field combination `gate add` refuses, an unknown variable or a bad step value is exit 6 naming it. `mol pour` searches `RBD_FORMULA_PATH` (`:` on Unix, `;` on Windows), then `<store>/formulas/`, then `~/.rbd/formulas/`, first hit wins; `--file` reads one file instead. A formula name that no directory holds is exit 3 (`not_found`) naming every directory searched.

`mol pour` makes a root issue of type `molecule` (title the formula name, description the substituted formula description) and one child step per formula step with the dotted ids `<root>.1`, `<root>.2`, ... in formula order and the label `step:<key>`; a `needs` entry becomes a `BLOCKS` edge and a gated step gets a gate of its declared type with `timeout` / `await_id`. `--label` goes on the root and every step. `--unique-label L` also labels the new molecule with `L` and refuses with exit 4 (`error.code` `molecule_exists`, `details.existing` naming each `{root, title, status, progress: {done, total}}`) when an unfinished molecule (root not closed) already carries `L`; without the flag there is no guard, and the guard is per store only — two clones pouring the same formula each keep their molecule. `--dry-run` runs every check, the guard included, and writes nothing. `--json` data is `{root, formula, steps: [{key, id, title, gate_id}]}` (`root` and the ids null on a dry run); the text form prints the steps and ends with the root id (`(dry run)` on a dry run).

`mol show --json` returns `{root, steps, progress}`: steps in dotted order (closed included), each a digest row with `needs` (formula step keys) and `gate` (`{id, state}` or null); `progress` is `{done, total}`. This differs from bd's `{root, issues, dependencies, ...}` subgraph. `mol current` returns bd's `MoleculeProgress` frames as a one-element array: `{molecule_id, molecule_title, current_step, next_step, steps, completed, total}`, each step `{issue, status, is_current, gate}`, where the additive `gate` field reports a gate rbd stores as a Gate node and not as a step issue. Without a root, `mol current` uses the store's one unfinished molecule (none is exit 3; two or more is exit 6). `ready --mol <root-or-step>` returns `{molecule_id, molecule_title, total_steps, ready_steps, steps}` restricted to that molecule; `--limit` caps `steps` only. `list` and `ready` take `--exclude-molecule-steps` (ADR 0022) to drop molecule steps — an issue with any `PARENT_OF` parent of type `molecule`, one hop, applied before `--limit`; the root and wisps stay, an excluded step still blocks, `blocked` and `stats` have no such flag, and with `ready --mol` the flag is exit 2. `formula list` prints one line per hit (`name`, `version` or `--`, `source`, `(shadowed)` after the first hit of a name) and never fails on a broken file.

### Wisps

A wisp is a scratch issue that stays on this machine. Wisps appear only when asked: `--include-wisps` on `list`, `ready` and `export`; `blocked` and `stats` have no such flag. A wisp is never pushed by `sync`. A wisp merged into a `list` or `ready` listing keeps its place in the normal sort order and is marked `wisp: true` with `parent` null and `blocked_by` `[]`.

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
rbd memories                                          # newest first; bold keys on a terminal
rbd memories build                                    # case-insensitive filter over key and text
rbd forget build-toolchain
```

`remember` exits 6 for empty text, text over 2,048 bytes or an invalid `--key`; a single word that already looks like a key is exit 2 (`give an explicit --key to store a single word`). `recall` and `forget` exit 3 for a missing key. Piped, `memories` prints `key: first line`; on a terminal each key is bold on its own line above the wrapped text.

### Hygiene: stale and lint

```sh
rbd stale                                             # issues not updated in 30 days (limit 50)
rbd stale --days 7 --status in_progress --limit 50    # abandoned in-progress work
rbd stale --label "pi-rex" --label-any "bug,p0"       # the list label grammar on stale rows
rbd lint                                              # open issues missing acceptance criteria
rbd lint --status all --type task                     # closed issues too, tasks only
rbd lint "$ISSUE" --json                              # exactly these issues, in the order given
```

`stale` lists issues whose stored `updated_at` is at least N days old (the boundary is inclusive): by default `open`, `in_progress` and `blocked`; `deferred` only with `--status deferred`; closed issues, wisps and gates never. `--status` accepts only those four values (`closed` is exit 2, as is `--days` or `--limit` below 1). Rows are the `list` digest row plus `days_stale` (whole days, floored; null when `updated_at` is missing or unparseable, which sorts first); order is oldest first with the id as tie-break. `--json` data is `{days, status, limit, total, issues}` where `status` is the value given or null on the default set and `total` counts matches before `--limit`. Always exit 0, read-only.

`lint` reports issues missing a required section; findings are data, so it exits 0 either way. Without ids it lints open issues in `list` order (`--status all` for every status, or one status, plus `--type`); with ids it lints exactly those (an unknown id is exit 3 for the whole call, a wisp id exit 6, and `--status`/`--type` do not filter them). Wisps and gates are never linted. The built-in rule requires a non-empty `acceptance` section (after trimming) on `task`, `bug`, `feature`, `epic`, `story`, `spike` and `decision`; `chore` and `molecule` have none. `config.yaml` adds sections per type with flat keys, additive to the built-ins:

```yaml
lint_sections_task: design, notes
lint_sections_chore: acceptance
```

The value is a comma list of `description`, `design`, `acceptance` and `notes`. Only `lint` reads these keys (on the CLI and in the MCP server): an unknown type or section name is exit 6 naming the key from `lint` only, and every other command ignores the keys. `--json` data uses bd's field names: `{total, issues, checked, results: [{id, title, type, missing, warnings}]}` — `warnings` is the length of `missing`, `results` holds only issues with findings, `total` is their sum, `issues` the count with findings and `checked` the number linted. Text prints `<id> [<type>]: <title>` then a `  missing: <section>` line per finding, or `no lint warnings (<n> issues checked)` on a clean run.
### Session context and counts

```sh
rbd prime                                             # the briefing an agent loads once per session
rbd prime --lean                                      # compact, at most 700 characters; ignores --budget
rbd prime --budget 2000                               # trim the full mode to 2,000 characters
rbd stats                                             # issues, ready, gates, comments, memories, wisps
```

`prime` is deterministic (no clock, no timestamps) and read-only. `--lean` ignores `--budget`; the full mode's default budget is 6,000 characters. `prime` counts issues only, never wisps; `stats` reports issue counts that never include a wisp, plus a separate `wisps` count. Piped, `stats` prints one `key: value` line per field; on a terminal it prints headed blocks (`ISSUES`, `FRONTIER`, `BY TYPE`, `GATES`, `COMMENTS`, `MEMORIES`, `WISPS`).

### Sync and closing work

```sh
rbd claim "$ISSUE"                                    # claim an open, ready issue
rbd release "$ISSUE"                                  # clear the claim; add --force for another actor
rbd close "$ISSUE" --reason "quickstart written"
rbd close "$ISSUE" --force                            # close anyway when blocked or gate-held
rbd reopen "$ISSUE"                                   # clear closed_at, close_reason and the claim
rbd sync                                              # fetch, merge, validate, push
rbd sync --dry-run                                    # report what a sync would do, writing nothing
```

`claim` exits 4 when another actor holds the issue and 6 when the issue is not open and ready; it also refuses an unknown actor while other writes accept one. `close` refuses an issue with an open `BLOCKS` blocker or a pending gate (exit 4, `error.code` `blocked`, `details` naming `closed` and `refused`); `--force` skips the guard and leaves gates pending; `close` and `reopen` take several ids in one transaction, and their `--json` data is `{"closed": [digest...], "refused": [], "warnings": [...]}` and `{"reopened": [digest...], "refused": []}`. `sync` publishes the store to the data branch (`rbd-data`) of the project remote; it exits 7 when the remote is unreachable, 4 when a push is rejected twice, and 6 when a merge leaves a path that needs a person. On a store created with `--local` there is no remote, so `rbd sync` exits 2 with `sync is unavailable (no remote configured)`.

### Converting from bd

```sh
rbd convert-from-bd                                   # run bd export and convert the store
rbd convert-from-bd --from export.jsonl --dry-run     # plan a saved export, writing nothing
rbd convert-from-bd --from - --skip-invalid --report report.json
```

`convert-from-bd` reads `bd export --all --include-memories` from `--bd-dir` (default: the current
directory) or a saved export from `--from <file|->`. Create the rbd store with the bd store's prefix
(`rbd init --prefix <bd prefix>`); a dashed prefix such as `pi-rex` works. A bd id that is already a
valid rbd issue id for that prefix is kept as it is; one that is not (a molecule root
`<prefix>-mol-<hash>`, a proto) is minted deterministically — the same export gives the same ids
every time — and carries the label `bd-id:<old id>` so a re-run finds it and never duplicates it. An
id with a different prefix is a preflight problem that names both prefixes. bd is only read: the one
bd command rbd runs is `bd export --all --include-memories`.

Suggested order: `--dry-run` first and read the report, then the real run, then `rbd sync`.

What each bd record becomes:

- Issues become rbd issues, with labels and timestamps kept. `decision`, `spike` and `story` are real rbd types; any other bd type rbd still lacks becomes `task` with a `bd-type:<value>` label.
- Molecules become rbd molecules: a non-template bd `molecule` issue with `mol_type` empty or `work` becomes a molecule root with its parent-child descendants as steps (`rbd mol show`, `rbd mol current`, `rbd ready --mol`), keeping labels (including `step:` and `ws:`), statuses and closed state; a template molecule becomes a `deferred` `epic` labelled `template` and `bd-type:molecule`; `mol_type` swarm or patrol and the infra beads are skipped and counted.
- Metadata: bd issue `metadata` becomes rbd's flat string metadata map (`meta.<key>` properties); entries that break the key grammar or limits are dropped and counted under `dropped.metadata_keys`, and `source_formula` sets `mol.formula`.
- Dependencies become rbd edges, inverted into rbd's edge directions; bd-only types become `RELATED` with the bd type kept.
- Gates: typed gates (ADR 0020) — `timer` keeps its `timeout` (written in whole seconds as `1d`, `1h30m`, `30m`), `gh:run` and `gh:pr` keep their `await_id`, `human` stays human; any gate that cannot be typed degrades to a human gate with the condition in its reason and is counted under `gates.degraded`. Every converted gate is resolved with `rbd gate resolve`.
- Ephemeral issues become wisps with new ids, local only.
- Templates become `deferred` issues labelled `template` (closed templates stay closed).
- Pinned issues get the label `pinned`.
- Comments become rbd comments on their issue.
- Memories become rbd memories.

Re-runs skip every id already in the store and never modify it, so a re-run adds only new records;
edits made in bd after a conversion are not picked up. Convert into a fresh store to refresh.

`convert-from-bd` creates the converted issues, gates, edges, comments, wisps and memories in the
existing store in one transaction. `--dry-run` prints the report and writes nothing,
`--skip-invalid` drops the records that fail preflight and the edges to them, exits 0, and lists
them in the report's `problems`, and `--report <path>` also writes the JSON report to a new path.
The report counts minted ids by reason (`minted`), created gates by bd and rbd type (`gates`),
dropped metadata keys (`dropped.metadata_keys`), and molecule roots and steps under `created`.
Exit codes are 0 converted (or dry run), 2 usage (bd missing, bad flags, empty input, an existing
`--report` path), 3 missing store or export file, 5 busy, 6 preflight problems (nothing written)
and 1 unexpected. The command is not an MCP tool; see `docs/design/convert-from-bd.md` for the
mapping and the report.

### JSON output, global flags and exit codes

Every command accepts `--json`; success prints `{"ok":true,"data":...}` and failure prints `{"ok":false,"error":{"code","message","retryable","details"?}}`. The global flags are `--json`, `--dir <path>` (same as `RBD_DIR`), `--actor <name>` (default `RBD_ACTOR`, then the git user name, else `unknown`) and `--color <auto|always|never>`. `claim` refuses an unknown actor while other writes accept one.

Text output (ADR 0024): on a terminal that supports it, `show`, `list`, `ready`, `blocked`, `memories`, `doctor`, `comment list`, `show --comments` and `stats` print status glyphs (`○` open, `◐` in progress, `●` blocked, `✓` closed, `❄` deferred, `⊘` gated), colour, light markdown in bodies and comments, and wrap to the terminal width. Piped or redirected they print the same data plain, unwrapped, with the status words instead of glyphs. `--color=never` turns colour, glyphs and markdown off while wrapping still follows the terminal; `--color=always` forces colour and glyphs (a pipe still never wraps). With `auto`, `NO_COLOR` (non-empty) wins over `CLICOLOR_FORCE`, and `TERM=dumb` or `CLICOLOR=0` turns styling off. `--json` is never styled or wrapped. `show`'s piped text uses the section layout (`DESCRIPTION`, `DESIGN`, `NOTES`, `ACCEPTANCE CRITERIA`, `LABELS`, `METADATA`, edges) with stored timestamps; `list`, `ready` and `blocked` rows keep their field order with `@assignee` and `[labels]` added and the derived state word.

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | unexpected failure |
| 2 | usage error |
| 3 | not found (issue, gate, wisp, memory key, store, formula name) |
| 4 | conflict (already claimed, status transition not allowed, close refused by the guard, `molecule_exists` from the `--unique-label` pour guard) |
| 5 | busy (could not take the store lock within the wait) |
| 6 | validation failed (bad id, invalid input, bad metadata key or value or the 256-key limit, a relate body error such as a NUL byte or a missed section-marker heading, merge conflict needing a person; also `doctor` with an error check) |
| 7 | remote unavailable (retryable) |

## Doctor

```sh
rbd doctor                                            # offline checks; exit 0 when no check is an error
rbd doctor --fix                                      # repair what is allowed; never deletes a note file
rbd doctor conflicts                                  # entries of conflicts.jsonl, oldest first
rbd doctor --clear-conflicts --yes                    # truncate conflicts.jsonl
```

`doctor` prints one line per check and a summary (on a terminal each check is marked `✓` ok, `!` warn or `✗` error in colour; piped it prints `<status> <check>: <message>` lines); its exit code is 6 when any check is an `error` (warnings do not change it). `--fix` takes the exclusive lock and leaves `data/` uncommitted; it refuses with exit 6 while a merge is in progress (`MERGE_HEAD` exists). `--clear-conflicts` without `--yes` exits 2, as does combining `doctor conflicts` with `--clear-conflicts`. The checks include a non-fixable `metadata` warning when a node is over 256 metadata keys.

## Export

```sh
rbd export                                            # one JSON object per line on stdout
rbd export --output backup.jsonl                      # the same bytes written to a file
rbd export --include-wisps                            # include local-only wisps
```

The JSONL is a one-way exit, ordered by kind (`issue`, `gate`, `comment`, `memory`, `wisp`) then id, and uses bd's field names where they exist. `--format` other than `jsonl` exits 2; an `--output` path that cannot be created exits 1 and writes nothing. The JSONL is the data itself, so `--json` only wraps errors for `export`.

## Limits

- **No license yet.** See [License](#license).
- **No archive is smoke-tested by the release workflow.** The workflow builds the five archives
  and publishes them without running `scripts/smoke.sh` on any of them; the end-to-end check runs
  in CI against the debug binary and locally through `mise run smoke`. `aarch64-unknown-linux-gnu`
  (cross-built on an x86_64 runner) and `x86_64-apple-darwin` (cross-built on the arm64 runner)
  are built but never run on their own architecture. Do not assume any archive was run.
- **Network file systems are unsupported.** Stores on NFS, SMB or cloud-sync folders are not
  supported: `flock` semantics there are unreliable and relate's own writer lease has the same
  limit.
- **A write with an unknown outcome must be read before retrying.** An MCP write handler that
  panics or is cancelled after the write began returns `outcome unknown: read the issue before
  retrying`; read the issue before retrying.
- **There is no general `import`.** `rbd export` (JSONL, bd field names where they exist) is the one-way
  exit path. A bd store comes in through `rbd convert-from-bd` (ADR 0014).
- **The macOS archive is unsigned and not notarized.** After installing, the first run is blocked
  by Gatekeeper; remove the quarantine attribute with `xattr -d com.apple.quarantine <path>`.
- **git is required on `PATH`.** Store resolution and sync both drive the git CLI.

## Measured costs

Measured on macOS arm64 with a release build on this machine, unless marked as a budget. Budgets
are ceilings, not measurements: the `#[ignore]`d perf tests check them through `mise run perf-*`,
and `mise run test` skips those tests.

| What | Value | Kind |
|---|---|---|
| Cold open, 2,000 issues | 82 ms | measured |
| `ready` query, 2,000 issues | 8.5 ms | measured |
| Peak RSS, 2,000 issues | 41.3 MiB | measured |
| Cold open, 10,000 issues | 317 ms | measured |
| `ready` query, 10,000 issues | 39.8 ms | measured |
| Peak RSS, 10,000 issues | 123.7 MiB | measured |
| Merge driver, per merged note | about 231 ms | measured |
| `rbd sync`, 2,000 issues after one remote change | about 1.2 s | measured |
| Release binary, macOS arm64 | 41,497,072 bytes (about 39.6 MiB) | measured |
| Host archive `rbd-0.1.0-aarch64-apple-darwin.tar.gz` | 14,137,207 bytes (about 14.1 MB) | measured |
| `rbd list`, 2,000 issues | 176–180 ms | measured |
| `rbd list --exclude-molecule-steps`, 2,000 issues | 123–127 ms | measured |
| `rbd close`, 20 ids at 2,000 issues | 0.8–1.0 s | measured |
| `rbd mol pour` (12-step formula), 2,000 issues | 476–509 ms | measured |
| `rbd mol current`, 2,000 issues | 136–154 ms | measured |
| `rbd mol show`, 2,000 issues | 128–137 ms | measured |
| `rbd stale`, 2,000 issues | 149–170 ms | measured |
| `rbd lint`, 2,000 issues | 154–171 ms | measured |
| `rbd list`, 2,000 issues | under 500 ms | budget |
| `rbd list --exclude-molecule-steps`, 2,000 issues | under 500 ms | budget |
| `rbd ready`, 2,000 issues and 2,500 edges | under 500 ms | budget |
| `rbd sync`, 2,000 issues | under 10 s | budget |
| `rbd prime`, 2,000 issues | within 6,000 characters and under 500 ms | budget |
| `rbd doctor`, 2,000 issues | under 2 s | budget |
| `rbd mol pour`, 2,000 issues | under 1 s (a write: one per workflow run, linear in notes written) | budget |
| `rbd mol current`, `rbd mol show`, 2,000 issues | under 500 ms each | budget |
| `rbd stale`, `rbd lint`, 2,000 issues | under 500 ms each | budget |

## Documentation

- [Product requirements](docs/design/prd.md)
- [Implementation specification](docs/design/implementation-spec.md)
- [Architecture decision records](docs/ADRs/)

## Contributing

Read `AGENTS.md` first. It describes the conventions, including when a change needs an architecture decision record.

Build from source with `mise run build` (the release binary lands at `target/release/rbd`; the
Rust toolchain is pinned in `mise.toml`). Run the tests with `mise run test` and the lint with
`mise run lint`. `mise run dist` packages the host archive into `dist/`, and `mise run smoke` runs
the end-to-end check against the release binary.

## License

rbd has no license yet; it is not licensed for reuse until one is added.
