# **rbd (relate beads): Product Requirements Document**

> This file is the authoritative PRD. It began as a Google Doc, "rbd (relate beads) PRD", exported on 2026-12-22; that Doc was the review copy and is no longer maintained. Implementation details are in implementation-spec.md in this folder, and decisions with evidence are in docs/ADRs/.

Status: v0.1 implemented; CI passes on macOS, Linux and Windows. First written 2026-12-18; last updated 2026-12-28. Owner: Steggy. Supersedes the scope brief in rbd.md where the two differ; decisions taken in this document are listed in the Decisions section.

## **Executive summary**

rbd should be built as a small, graph-native issue tracker for AI-supervised development, stored in an embedded relate database using relate's markdown folder layout, with one note per issue. Because the store is a folder of plain files, cross-machine exchange can be ordinary git push and pull to GitHub, with a thin merge layer on top. This removes the two things that made the original brief large: a bespoke merge protocol and an append-only history journal. Neither is needed, since the owner does not want versioned issues and git already merges per file.

The design rests on assumptions about relate's markdown mode. Most were verified by testing on 2026-12-22 (see Risks and the findings under Questions for the relate team). The first milestone is a time-boxed spike that confirms the language and binding and proves the sync approach before any feature work.

```mermaid
flowchart LR
 H["Terminal user"] --> CLI
 A["AI agent: prime and json"] --> CLI
 A2["AI agent: MCP"] --> MCP["rbd mcp"]
 CLI["rbd CLI"] --> Core["rbd-core library"]
 MCP --> Core
 Core --> R[("relate markdown store")]
 R --> G["Git clone .rbd/data"]
 G <--> GH[("GitHub branch rbd-data")]
 Core -. "gate check" .-> GHC["gh CLI"] --> PR["GitHub PRs and runs"]
```

*Figure 1: System overview. The relate markdown store is a git clone, and GitHub is the exchange point.*

## **Background and problem**

The owner uses beads (bd) daily across about 12 workspaces. Usage data shows that 81% of 1,171 invocations are list, show and Dolt push/pull. Roughly 15% of beads' surface is in use: issues, typed dependency edges, the ready frontier, claims, gates, molecules, wisps, memories, and exchange between machines. The rest of beads exists to serve Dolt and ecosystem breadth. Porting beads to another engine was evaluated and rejected, because its storage interface (110 core methods) and SQL-bound conformance suite carry the cost of a non-Dolt backend with them.

rbd is a greenfield tool that keeps the good ideas and drops the rest. It is not a fork, not a drop-in bd replacement, and does not aim for Dolt or SQL compatibility.

## **Goals**

  - Cover every workflow the owner actually uses in beads, with equal or better ergonomics for humans and agents.
  - Sync a workspace between machines through GitHub, offline-first, with no server to run.
  - Use relate as the single storage and query engine, so the dependency graph (ready frontier, blockers, trees, cycles, molecule rollups) is queried by traversal and never stored as derived state.
  - Keep agent context cost low through a lean prime block, digest reads, full bodies only on show, and an MCP server with a small curated tool set.
  - Show what relate can do: a standalone, polished tool that demonstrates relate to users inside and outside Neo4j and can grow its own user base.
  - Ship like a product: one-command install on macOS, Linux and Windows, documentation and examples, and error messages that say how to fix the problem.

## **Non-goals**

  - Versioned issue history: no per-issue journal, no history or diff commands, no as-of time travel, no branches. (Git history of the sync repo exists as a side effect but is not a product surface.)
  - Server mode, multi-writer databases, an HTTP API, federation.
  - Tracker integrations. An external_ref field is kept; no sync to Linear, Jira, GitLab, ADO or Notion.
  - Being a drop-in replacement for bd, hooks, commands that create or manage worktrees (resolving the right store from any worktree is in scope), backup and compaction commands, raw query surface in v0.
  - Workflow orchestration policy such as routing, scheduling or model choice.

  - Cut from v0.1 (ADR 0013): gh:pr, gh:run, timer and bead gates and `gate check`; formulas, molecules (reinstated by ADR 0018), `stale` and `lint`; general `import` (`convert-from-bd` is added by ADR 0014); Homebrew tap, crates.io publish and signing. Reinstated for pi-rex adoption (2026-12-29): formulas and molecules (ADR 0018), `stale` and `lint` (ADR 0019) and gate types timer, gh:run and gh:pr as stored, caller-resolved gates (ADR 0020); `gate check` and any `gh` dependency stay cut. Other accepted amendments: ADRs 0015 (listing surface), 0016 (close guard, issue types, metadata), 0017 (dashed prefixes) and 0021 (convert-from-bd update).

## **Decisions taken**

|  |  |  |
| :-: | :-: | :-: |
| Topic | Decision | Basis |
| Exchange (rbd.md section 5) | Neither A, B nor C as framed. Local database is the source of truth; GitHub is the exchange point, using git on a folder of markdown notes. | Owner: sync to GitHub like beads does, but do not version the issues. Prefer relate's native markdown storage over JSON. |
| History | No journal, no history or diff commands. updated\\_at is kept on each issue for staleness and conflict resolution. | Owner: not looking to version issues. |
| Gate types | human, timer, gh:pr, gh:run; `--type`, `--timeout` and `--await-id` are stored and resolved by callers, never evaluated — no `gate check` and no `gh` dependency (ADR 0020). | Owner answer. |
| Build location | \\\~/Projects/\\_ai/rbd, created when design is approved. | Owner answer. |
| Gates as nodes | A gate is its own :Gate node with a GATES edge to the issue it blocks. | Proposed in this document; see Data model. |
| Readiness | Computed by traversal on every read. No stored is\\_blocked flag. | Proposed; removes the largest bug class in beads' changelog. |
| MCP server | In scope for v0 as a second front end over the same core library as the CLI (rbd mcp, stdio). Replaces the MCP server non-goal in rbd.md. | Owner. |
| Worktrees and workspaces | Every worktree and subdirectory of a repository resolves to one shared store, as bd works today. Workspaces stand alone, with no umbrella or prefix routing in v0. | Owner. |
| GitHub scope | Sync means repository sync, the equivalent of bd dolt push and pull. No mirroring to GitHub Issues. | Owner. |
| Data location | A dedicated branch (rbd-data) of the project's own GitHub remote. | Owner. |
| Beads interop | None. rbd does not read or write beads issues.jsonl and does not run beside bd as a companion. | Owner. |
| Umbrella | Not in v0. No umbrella exists on the owner's machine, so there is no workspace registry, prefix routing or aggregate reads. | Owner. |
| Issue IDs | Per-workspace prefix plus content-hash IDs, as in beads (for example hugin-rpe). | Owner. |
| Language and binding | Rust, linking relate in-process from crates.io. Decided by Spike 0 (bead rbd-g7u); see ADR 0001. | Owner. |
| Positioning | A standalone product that shows what relate can do, aimed at a substantial user base inside and outside Neo4j. Polish is a requirement, and it will not replace beads. | Owner. |

## **Users and primary use cases**

  - The owner, working in a terminal across several projects and machines, reading lists and issue bodies many times per day and pushing sync regularly.
  - AI coding agents (for example the pi-rex pi-beads bridge) that need a short orientation block, cheap list reads, and reliable claim and close operations.
  - Developers inside and outside Neo4j who want a working example of a relate-backed tool, and teams that adopt rbd for their own agent workflows.

Core flows: find what is ready, claim it, work, close it with a reason; discover follow-up work and link it with discovered-from; pour a molecule from a formula and step through it; park work behind a human or GitHub gate; leave a memory for future sessions; sync to GitHub from one machine and pull on another.

## **Functional requirements**

|  |  |  |
| :-: | :-: | :-: |
| Area | Requirement | Priority |
| Workspace | init, where, info. A workspace is a directory containing the relate markdown store plus configuration. | Must |
| Issues | create, show, list, update, close (with reason, multiple ids), reopen, delete with cascade and force options. Content-hash IDs with a per-workspace prefix. | Must |
| Edges | Typed edges: blocks, conditional-blocks, waits-for, parent-child, related, discovered-from, tracks. Commands: dep add, dep remove, dep list, dep tree. Cycle detection on add for blocking types. | Must |
| Ready | ready with options for molecule scope, including wisps, and atomic claim. blocked lists issues with live blockers and names them. | Must |
| Claims | Claim is a conditional write and is safe under concurrent local processes. No double claim. | Must |
| Threads | comment, comments. | Must |
| Gates | gate add (type human, timer, gh:pr or gh:run, with the issue it blocks and its `--timeout` or `--await-id`), gate resolve, gate list. The type, timeout and await_id are stored and resolved by callers; rbd never evaluates a gate (no `gate check`, no `gh` dependency). Resolution unblocks the gated issue. | Must |
| Molecules | mol pour from a formula (with the opt-in `--unique-label L` guard of ADR 0018, which refuses with `molecule_exists` (exit 4) when an unfinished molecule already carries `L` and also labels the new molecule with `L`; without the flag there is no guard), mol show (its `{root, steps, progress}` differs from bd's subgraph), mol current, ready scoped to a molecule, formula list. Formulas come from `--file` or the search path `RBD_FORMULA_PATH`, `<store>/formulas/`, `~/.rbd/formulas/`; a name no directory holds is `not_found` (exit 3). Templates are excluded from ready. | Must |
| Wisps | Ephemeral tier excluded from sync. promote converts a wisp to a durable issue. Wisp delete and garbage collection. | Must |
| Memories | remember, recall, memories, forget. Synced. Injected in the prime block. | Must |
| Hygiene | stale (by updated\_at cutoff: `--days`, `--status`, `--limit`, label filters; digest rows plus `days_stale`) and lint (required template sections per type, `acceptance` on tasks by default, additive `lint_sections_<type>` config; bd-shaped `{total, issues, checked, results}`). ADR 0019. | Should |
| Agent surface | prime with a lean mode, and a json flag on every read command with stable shapes and exit codes. | Must |
| Sync | sync (commit, fetch, merge, reload, push), push, pull, status. See Storage and sync. | Must |
| Doctor | doctor checks store integrity: dangling links, duplicate ids, schema version, unresolved sync conflicts. | Should |
| MCP server | rbd mcp over stdio with a curated tool set, discover\\_tools for the rest, prime as a resource, structured errors, and no raw Cypher. See MCP server. | Must |
| Worktrees and workspaces | Resolve the same store from the primary checkout, any linked worktree and any subdirectory. where reports workspace, store, prefix and checkout kind. Each workspace stands alone. See Worktrees and workspaces. | Must |

## **Data model**

Properties are those listed in rbd.md section 4, minus fields that existed only for Dolt or history (row_version, lease and heartbeat fields, no_history, storage_class). row_version returns only if claim handling needs it (see Concurrency).

  - Issue node: id, title, description, design, acceptance_criteria, notes, status, priority, issue_type, assignee, owner, labels, metadata, created_at, created_by, updated_at, closed_at, close_reason, due_at, defer_until, external_ref, is_template, mol_type.
  - Wisp node: the same properties under a separate :Wisp label. See Storage and sync for why a second label is preferred to a tier property in the markdown layout.
  - Edges: one relationship type per dependency type, from dependent to dependency or child to parent as in rbd.md, stored on the source note.
  - Comment node with an ON edge to its issue. Memory node. Config node.
  - Gate node: type (human, timer, gh:pr, gh:run), reason, timeout, await_id, state (pending or passed), created_at, checked_at, created_by, with a GATES edge to the blocked issue; the type, timeout and await_id are stored and resolved by callers, never evaluated (ADR 0020). A separate node keeps gates out of issue listings, ready, mol show and batch create, which beads must filter for explicitly. The cost is that readiness must include unresolved gates, which the ready query handles directly.

Readiness query: an issue is ready when it is open, durable, not a template, has no incoming blocking edge from a non-closed issue, and has no incoming GATES edge from an unresolved gate. This is computed on read. At the expected scale of a few thousand issues no denormalized flag is needed.

```mermaid
flowchart LR
 I1["Issue"] -- BLOCKS --> I2["Issue"]
 I1 -- PARENT_OF --> I4["Issue (child)"]
 I1 -- DISCOVERED_FROM --> I3["Issue"]
 C["Comment"] -- ON --> I1
 G["Gate: human, timer, gh:pr, gh:run"] -- GATES --> I2
 W["Wisp (local only)"] -. "promote" .-> I1
 Me["Memory"]
```

*Figure 2: Data model. Each dependency type is its own relationship type; gates and wisps are separate nodes.*

```mermaid
flowchart LR
 S["Issue"] --> O{"open?"}
 O -- no --> X["Not ready"]
 O -- yes --> B{"Open blocker via BLOCKS or WAITS_FOR, own or a parent's?"}
 B -- yes --> X
 B -- no --> Gt{"Pending gate?"}
 Gt -- yes --> X
 Gt -- no --> R["Ready"]
```

*Figure 3: Readiness is computed on every read and never stored.*

## **Storage and sync**

### **Store layout**

The database is a relate markdown folder. As documented, each node is a markdown note at Label/name.md, each relationship is a wikilink in the source note's frontmatter, one property becomes the note body, and the folder remembers its settings so it reopens without flags. rbd uses the issue id as the note name and the description as the body, so an issue is one human-readable file that diffs cleanly in git and opens in any editor.

### **Exchange through GitHub**

  - The store folder is a git clone. By default it lives at .rbd/data in the project and tracks a dedicated branch of the project's own GitHub remote (rbd-data), so no second repository is needed. A separate repository is a supported configuration.
  - rbd sync performs: commit local changes, fetch, merge, reload the database from the merged files, validate, push. Push and pull are available separately.
  - Git merges per file, so edits to different issues never conflict. Edits to the same issue merge cleanly when they touch different properties, provided relate writes each property on its own line in stable order (to be verified).
  - When two machines changed the same property of the same issue, rbd resolves it by last writer wins on updated_at, implemented as a git merge driver declared in the data branch's gitattributes. Conflicts the driver cannot resolve stop the sync and are reported by status and doctor; nothing is silently dropped.
  - Deletes are file deletions, which git propagates natively, so no tombstone records are needed. A delete on one machine and an edit on the other resolves in favor of the edit.
  - After any merge, rbd validates links and removes edges that point to deleted notes.

### **Wisps**

Wisps use their own label and therefore their own folder (Wisp/), which is listed in the data branch's gitignore. This keeps the ephemeral tier out of GitHub while leaving it in the same database, so one traversal spans both tiers. promote relabels a wisp as an issue, which moves the file into the synced folder. Edges from a durable issue to a wisp are rejected, because they would sync a reference to a file that does not travel. Edges from a wisp to a durable issue are stored on the wisp and stay local.

### **Cross-machine claims**

A claim on one machine is visible to others only after sync. Two machines can claim the same issue between syncs; the merge driver resolves by updated_at and the loser sees the issue assigned elsewhere on its next sync. rbd does not promise global mutual exclusion across replicas. Strong claim semantics are limited to concurrent processes on one machine.

```mermaid
sequenceDiagram
 participant A as Machine A
 participant GH as GitHub rbd-data
 participant B as Machine B
 A->>A: edit issue, commit
 B->>B: edit same issue, commit
 A->>GH: rbd sync (push)
 B->>GH: rbd sync (fetch)
 GH-->>B: A's changes
 B->>B: merge per file, driver resolves same-field conflicts by updated_at
 B->>B: validate links, reload store
 B->>GH: push merged result
```

*Figure 4: Two machines edit the same issue and converge through GitHub.*

## **Concurrency**

  - relate allows one writer process per database. rbd serializes its own writes through a single short-lived process per command and retries on relate's retryable write conflict (exit code 5).
  - Claim is read, conditional write, retry. A write whose outcome is unknown is never replayed automatically.
  - Acceptance gate: a test with N concurrent claimers draining one ready frontier must converge with no double claim and no livelock, run in CI from the first milestone that has claims.

## **Agent and context surface**

  - prime in lean mode returns a block of about 150 tokens or fewer, injectable once per context segment, and states whether the session is in the primary checkout or a linked worktree.
  - list returns digest rows without description; show returns the full body. Reference measurement from pi-beads: four ready issues are 9,460 characters of raw JSON against 446 as a digest.
  - Every read command supports a json flag with stable field names and documented exit codes.

## **MCP server**

rbd ships an MCP server for agents that call tools instead of a shell. It is a second front end over the same core library as the CLI, so both enforce the same rules.

  - Transport: stdio, started with rbd mcp from a workspace. Local only. No HTTP transport and no authentication surface in v0.
  - Tool surface: a curated set rather than one tool per command, starting from the 23 tools pi-beads exposes today (ready, list, show, deps, comments, create, update, close, reopen, dep, comment, claim, gate create and resolve, mol pour, show and current, memories, remember, sync). Less-used operations sit behind discover_tools and get_tool_info, the pattern the current beads MCP tools use, so the initial tool list stays small.
  - Reads follow the same context rules as the CLI: list and ready return digest rows without description, show returns the full body, and long results page with a cursor.
  - Prime: the lean prime block is exposed as an MCP resource and prompt, so a host loads it once per session instead of every turn.
  - Safety: there is no raw Cypher tool. Read tools are annotated read-only. Delete with cascade or force is annotated destructive and requires an explicit confirm argument. Sync pushes only when called, and gate check runs gh with the user's own credentials.
  - Errors: tools return structured errors with a retryable flag that matches the CLI exit codes. A write whose outcome is unknown is reported as indeterminate and is never replayed automatically.
  - Relate's own MCP server: relate serve can expose MCP over a store, but it exposes raw Cypher and bypasses rbd's rules (cycle checks, claims, readiness, wisp handling). rbd neither uses nor exposes it.

## **Worktrees and workspaces**

A workspace is one repository's store. Every worktree of that repository, and every subdirectory in them, must resolve to the same store, as bd does today. This behavior was checked against bd's source; see the implementation specification, section 2.

  - Resolution: rbd asks git for the common git directory, which is the same from the primary checkout and from every linked worktree, and uses a shared .rbd directory next to it: the parent of .git, or the common directory itself in a true bare repository. This follows bd's rule, which is verified in the implementation specification. Outside a git repository it walks up the directory tree looking for .rbd. The RBD_DIR environment variable overrides both. The .rbd directory is excluded from the project repository through .git/info/exclude.
  - One store and one data checkout: the relate store and the git clone used for sync exist once, in that shared location. Linked worktrees hold no copy and are never synced separately. Running sync from any worktree acts on the shared store, and switching branches or removing a worktree never changes issues.
  - Concurrent writers: agents in several worktrees will write at the same time. Each command or MCP call opens the store, runs one short transaction and closes it, retrying on relate's conflict signal, so processes interleave instead of failing. The concurrency test runs across worktrees as well as across processes in one directory.
  - Identity: rbd where reports the resolved workspace, the store path, the issue prefix, and whether the current directory is the primary checkout or a linked worktree. prime uses the same facts.
  - Several workspaces: each repository keeps its own store and issue prefix and is used on its own. Routing ids to workspaces by prefix and aggregate reads across workspaces, as the pi-beads umbrella does, are not in v0, because no umbrella exists on the owner's machine. A workspace flag, an MCP argument and RBD_DIR select a workspace explicitly.
  - Cross-workspace edges: relate holds one graph per store, so edges between issues in different workspaces are not supported.
  - MCP in a worktree: rbd mcp resolves its workspace from the directory it starts in, using the same rules, and reports the resolved workspace in its prime resource.

## **Architecture**

  - Language: Rust, linking relate in-process from crates.io to produce a single binary with no FFI (ADR 0001).
  - All storage access goes through one thin interface, so the relate binding can change without touching command code.
  - Each command should issue as few relate calls as possible; show in particular must not fan out into many round trips.
  - Schema version is stored in the workspace. A newer binary opening an older store migrates explicitly; an older binary opening a newer store refuses.
  - One core library implements every operation. The CLI and the MCP server are thin front ends over it, which keeps their behavior identical.

## **Success criteria**

|  |  |
| :-: | :-: |
| Criterion | Target (proposed, to be confirmed in the spike) |
| Lean prime size | 150 tokens or fewer |
| Typical read latency (list, show, ready) on a 2,000 issue workspace | Under 200 ms end to end including process start |
| Claim concurrency | 0 double claims across a multi-process drain test |
| Sync convergence | Randomized edits on two replicas with sync between rounds always end in identical stores, with any unresolved conflict reported |
| Readiness correctness | Ready, blocked, dep tree and cycle results match a reference implementation over generated graphs, including after deletes and merges |
| Coverage of owner workflows | Every command in the Functional requirements table marked Must works against a fresh workspace |
| MCP and worktree parity | Initial MCP tool list under 2,000 tokens. Every MCP tool returns the same result as the matching CLI command. A concurrency drain run from three worktrees of one repository loses no writes and double-claims nothing. |
| Polish and release | One-command install on macOS, Linux and Windows. A README, quickstart and examples. Every command has help, and every error message says how to fix the problem. A new user reaches a first ready issue in under five minutes. |

## **Risks and unverified assumptions**

|  |  |  |
| :-: | :-: | :-: |
| Risk | Detail | Mitigation |
| Markdown mode maturity | Mostly resolved by testing (see the findings under Questions for the relate team). Open: layout stability promise; case-only collisions fail at checkpoint; rbd validates ids. | Spike repeats the tests as a regression suite. Keep the JSON fallback only if a later relate release breaks them. |
| Edge properties | Dependency edges carry created\\_at, created\\_by and metadata in beads. Tested: relate stores them in the frontmatter link. | Verified: edge properties persist in markdown mode, so no workaround is needed. |
| Cypher coverage | The ready query uses an existential subquery and variable-length paths. Tested against relate: both work. | Verified: EXISTS subqueries and variable-length paths over alternated types work. |
| Merge validity | A merge can produce a store that violates invariants: dangling links, two open molecules of one formula, a claim by two assignees. | Post-merge validation, doctor, and explicit conflict reporting. |
| Working set in memory | relate holds the working set in memory, so open cost grows with store size. | Measured: 10,000 issues open in 0.34 s using 127 MB. |
| Bulk writes | A single commit's WAL record is capped at 256 MiB. | Import runs in chunks and is resumable. |
| Ecosystem | No integrations, hooks, or agent bridges exist. | The MCP server, a thin pi bridge later, documentation and examples. |
| Beads regression classes | Claim races, orphan handling after delete, retried writes, timestamp ordering and keyset pagination, case folding, ID derivation, version skew. | Use beads' changelog as the source for the test plan. |

## **Milestones**

1.  Spikes. Spike 0 is done (language and binding, ADR 0001). Next: init, create, dep add, ready, show with json against a markdown store, and verify every item in the markdown mode risk row, including the cost of opening and checkpointing notes that changed on disk, as after a git pull. Run a two-clone git sync experiment with concurrent edits, deletes and wisps. Measure latency. Gate: proceed only if the Cypher reads cleanly, the binding is acceptable, and merges behave as assumed.
2.  Core: workspace, issues, edges, ready and blocked, comments, claims, and the concurrency and readiness test harnesses.
3.  Sync: sync, push, pull, merge driver, validation, doctor, wisp exclusion.
4.  Workflow objects: gates (human, gh:pr, gh:run), formulas and molecules, promote, memories, stale and lint.
5.  Agent surface, MCP server and release: prime, digest and json shapes, the MCP server (rbd mcp), worktree resolution tests, one-command install for macOS, Linux and Windows, documentation and polish.

## **Open questions**

1.  Resolved in the implementation specification (section 9): which MCP tools are always loaded and which sit behind discover_tools? Start from the 23 tools pi-beads exposes and cut.
2.  Resolved in the implementation specification (section 2): should the default store location be the primary checkout's .rbd directory, or a directory inside the git common directory (which no checkout can accidentally track or delete)?

### **Questions for the relate team**

These questions were answered by reading relate's source and docs (checkout at commit 18f0b04b) and by testing markdown mode with the relate-db 1.7.0 Python package. Findings, with the design consequence of each:

  - Naming: a node's file is <PrimaryLabel>/<key>.md, where the key is a unique, non-null property (name by default), so the rbd id becomes the filename. A case-only collision (rbd-ab12 and RBD-AB12) is accepted at write time and then fails at checkpoint. A key containing a slash creates subdirectories. Consequence: rbd lowercases and validates every id ([a-z0-9-]) before writing.
  - Edge properties persist. An edge with properties is written as a map with a target link plus its properties; an edge without them is a bare link. Tested with since and reason on a BLOCKS edge. Consequence: created_at and created_by stay on dependency edges.
  - Git stability: output is deterministic (type first, properties sorted, one per line, relationship keys sorted, entries sorted by target). Changing one issue rewrote only that issue's file. index.md and log.md are regenerated views. Consequence: keep them out of the data branch, so they cannot conflict.
  - Durability: note files are written only at checkpoint (clean close, flush, 64 MiB or 10,000 commits of WAL, or a 5 minute timer). Before that the writes exist only in the .relate WAL; no note files appeared after a CREATE until flush. Consequence: every rbd command opens, writes and closes, so each command ends with a checkpoint.
  - Changes on disk: notes added, edited or deleted while the store is closed are loaded at the next open (tested, including relationships). If the WAL holds uncheckpointed writes and the files also changed, the open refuses. A copy of only the markdown files, with no .relate directory, opens correctly and rebuilds the sidecar. Consequence: .relate is a disposable cache that is not committed, and rbd doctor can delete and rebuild it. A link to a missing note becomes a stub node (and a file at the next checkpoint), so post-merge validation must delete stubs as well as dangling edges.
  - Stability: the docs treat markdown as the built-in folder codec (ADRs 0406 to 0877), chosen with --snapshot-format markdown or RELATE_SNAPSHOT_FORMAT. The CLI reference that lists only parquet and json looks stale. No compatibility promise for the file layout was found (see remaining questions).
  - Scale (tested with about one edge per node, against the five per node planned): 2,000 nodes opened in 0.06 s with 62 MB peak memory; one write took 3 ms and the closing checkpoint 0.07 s. 10,000 nodes opened in 0.34 s with 127 MB; one write 8 ms, the ready query 32 ms, the closing checkpoint 0.33 s. Writing 10,000 files for the first time took 6.7 s (42 MB on disk). Comfortably inside the per-command budget.
  - Cypher: EXISTS and NOT EXISTS subqueries and variable-length paths over alternated types ([:BLOCKS|WAITS_FOR\*1..8]) work, and the ready query with a pending-gate check returned the expected issues. Relabelling a node (REMOVE :Issue SET :Wisp) moved its file from Issue/ to Wisp/. Index use for these patterns was not checked.
  - Concurrency: one writing process per store. A second writable open fails with a storage-locked error (exit code 5 in the CLI), and the JSON error marks it as not retryable; only a write-write conflict is retryable. Read-only opens can coexist with a writer. Consequence: rbd takes its own advisory lock with a bounded wait around each command instead of relying on the retryable flag, and the concurrency test covers it.
  - Binding: relate ships a Go client over a C ABI (clients/go, cgo, native library from the release archive), a Python package, and a CLI with multi-statement scripts and transaction blocks. Consequence: the spike compares in-process cgo with CLI shell-out; cgo is the likely choice, at the cost of cgo distribution.

Remaining questions for the relate team:

  - Is the markdown codec stable, and is the file layout covered by a compatibility promise?
  - Can a second opener wait for the lock with a timeout instead of failing immediately?
  - Could a case-only key collision be refused at write time instead of at checkpoint?

## **References**

  - rbd.md in the relate beads project: scope brief with usage data, scar list and data model sketch.
  - Relate by Neo4j documentation and repository (github.com/relatedb/relate, relatedb.ai/docs): storage forms, markdown mode, serve, clone, limits.
  - Beads repository documents named in rbd.md section 13: project charter, pluggable storage proposal, sync setup guide, changelog.