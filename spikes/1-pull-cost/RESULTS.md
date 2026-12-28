# Spike 1 results: what does relate do with notes that changed on disk?

Date: 2026-12-22. Bead: rbd-7r0. Decisions recorded in `docs/ADRs/0002-sync-canonical-notes-and-deletions.md`.

## Answer

A pull of canonical notes costs nothing but the load: relate rewrites **no** notes, however many changed, and the vault reopens clean. A fresh clone with no `.relate/` sidecar costs the same. Two things do cost, and both constrain the merge driver:

1. **Non-canonical notes are rewritten — all of them — at the next checkpoint that writes at all.** One ordinary edit in a store with 1,000 non-canonically formatted notes rewrote all 1,000 (19 s on macOS, ≈19 ms each). So the merge driver's output must be relate's exact canonical form, or every merge turns into a mass rewrite.
2. **A deleted note is not always deleted.** A note nothing links to disappears cleanly; a note another note still links to leaves a property-less stub node in the graph, with its edges intact and no note on disk — the graph and the notes diverge. rbd's sync must delete stub nodes (and their edges) explicitly.

Bad notes fail loudly and specifically, naming the file and the line, and a fixed note reopens without deleting `.relate/`.

## Environment

- Apple M4 Max, 48 GiB, macOS 27.3.1, APFS; rustc 1.100.1; `relate = { version = "1.7.0", default-features = false }` from crates.io (same setup as Spike 0).
- Linux: `docker run rust:1.100.1` (Linux arm64) for one Scenario A run.
- The remote for Scenarios A and B on macOS was a throwaway private GitHub repository created with `gh` and deleted afterwards; the Linux run used a local bare repository. The pull path is the same.

## How the harness works

`spikes/1-pull-cost/` (throwaway): a cargo project whose binary has subcommands — `build <dir> <n>` (a vault of n issues, one `BLOCKS` edge each, descriptions of realistic length, body properties `description,design,acceptance,notes`), `edit <dir> <k> <tag>` (change the `notes` property of k issues), `cycle <dir>` (open, count, close; prints open time, close time, peak RSS and how many notes were rewritten), `touch <dir>` (`cycle` plus one edit, so the checkpoint really writes), `open`, `dump` (every issue and edge, for data comparison) and `hashes`. Rewritten notes are counted by FNV-1a hash of every note's bytes before open and after close, with generated views (`index.md`, `log.md`, per-label `Issue/index.md`) excluded; `git status` after each cycle is the cross-check.

`scenarios.sh <a|b|c|d> [dir]` drives the four scenarios; `noncanonical.py` makes six kinds of non-canonical note.

## Scenario A: a canonical pull

A second clone edits K issues, commits and pushes; the vault (whose `.relate/` sidecar predates the pull) pulls; then it is opened and closed. `notes changed by the pull` is from `git diff --name-only` and confirms the pull really changed K notes; `dirty lines` is `git status` after open+close (0 = relate rewrote nothing).

| Vault | K | Open | Close | Peak RSS | Notes rewritten | Dirty lines |
|---|---|---|---|---|---|---|
| 2,000 | 10 | 75 ms | 0.3 ms | 38.9 MiB | 0 | 0 |
| 2,000 | 100 | 73 ms | 0.3 ms | 38.5 MiB | 0 | 0 |
| 2,000 | 1,000 | 79 ms | 0.3 ms | 39.3 MiB | 0 | 0 |
| 10,000 | 10 | 291 ms | 1.7 ms | 125.1 MiB | 0 | 0 |
| 10,000 | 100 | 286 ms | 1.6 ms | 124.0 MiB | 0 | 0 |
| 10,000 | 1,000 | 319 ms | 1.9 ms | 124.9 MiB | 0 | 0 |

Linux, 2,000 issues: k=10 open 43 ms / close 0.6 ms / 31.3 MiB; k=100 42 ms / 0.6 ms / 31.9 MiB; k=1,000 45 ms / 0.6 ms / 31.9 MiB; 0 rewritten, git clean. Same answer.

**Answer to question 1: no notes are rewritten, and the cost does not grow with K.** Open is dominated by parsing the whole vault and is flat across K; close writes nothing because the WAL is clean (the store is only checkpointed when something actually changed).

## Scenario B: a fresh clone (no `.relate/`)

| Vault | Open | Close | Peak RSS | Notes rewritten | Dirty lines |
|---|---|---|---|---|---|
| 2,000, first open | 82 ms | 0.4 ms | 37.8 MiB | 0 | 0 |
| 2,000, second open | 53 ms | 0.4 ms | 38.8 MiB | 0 | 0 |
| 10,000, first open | 286 ms | 1.6 ms | 127.0 MiB | 0 | 0 |
| 10,000, second open | 268 ms | 1.8 ms | 126.4 MiB | 0 | 0 |

**Answer to question 2: a fresh clone is as cheap as a reopen.** The writable open bootstraps `.relate/` (manifest, learned schema, schema mirror) and leaves every note exactly as it was found; `git status` stays clean. No sidecar is needed in the repository.

## Scenario C: non-canonical notes

A 2,000-issue vault, 1,000 of its notes rewritten by script into six forms that are valid but not relate's output: keys in a different order, `name`/`status` double-quoted, an extra blank line before the body, CRLF line endings, no trailing newline, an extra space after the colon plus a leading space in the body.

| Step | Open | Close | Peak RSS | Notes rewritten |
|---|---|---|---|---|
| Open and close, nothing changed | 65 ms | 0.4 ms | 38.5 MiB | 0 |
| Open, edit ONE issue, close | 53 ms | 19,293 ms | 48.7 MiB | **1,000** |
| Open, edit ONE issue again (already canonical), close | 52 ms | 145 ms | 49.4 MiB | 0 |

**Answer to question 3: they are not rewritten until a checkpoint writes at all, and then every one of them is rewritten into canonical form at once** (≈19 ms per note on APFS, against 19 ms on Spike 0's numbers — same per-note durable write). **No data is lost**: `dump` before and after is identical except the property the test itself edited. The rewritten files are relate's canonical form: LF, trailing newline, keys `type`, `name`, then the rest sorted, relationship entries sorted by target, quoted only where they must be, the body after one blank line, additional body properties as `## <name>` sections.

## Scenario D: bad notes

Seed: a 200-issue vault. Each case is a copy of the closed vault with one thing changed on disk, then opened.

| Case | Open result | After open+close |
|---|---|---|
| D1 git conflict markers in `Issue/rbd-b000010.md` | fails: `folder codec 'markdown': malformed: Issue/rbd-b000010.md: storage error: markdown frontmatter: line 4: simple key expect ':'` | file untouched, store untouched, nothing written; the error names the file and the line |
| D2 invalid YAML (`title: Broken: title`) in `Issue/rbd-b000011.md` | fails: `… Issue/rbd-b000011.md: storage error: markdown frontmatter: line 4: mapping values are not allowed in this context` | fixing the note and reopening works — `OK issues=200` — with `.relate/` intact |
| D3 link to a missing note (`[[Issue/rbd-missing]]` in `rbd-b000199.md`) | **succeeds**; issue count 200 → 201: a property-less stub node is created for the missing target | stub is never written to disk (no `Issue/rbd-missing.md`); nothing rewritten; the edge to the stub stays |
| D4 delete a note that other notes link to (`rm Issue/rbd-b000013.md`) | succeeds | 200 nodes, 199 note files: the node survives as a **property-less stub** (`rbd-b000013||||`), the incoming edge stays, the note is not written back |
| D4b delete a note nothing links to (`rm Issue/rbd-b000000.md`) | succeeds | 199 nodes, 199 note files; the node is gone |
| D4c delete a note and the link to it | succeeds | 199 nodes, 199 note files; the node is gone |
| D5 add a note outside relate (`Issue/rbd-new001.md`) | succeeds; count +1 | the note is loaded and kept byte for byte as written; nothing rewritten |

**Answer to question 4:** conflict markers and invalid YAML both fail the open with an error naming the file and the line, leave every file untouched, and reopen once the note is fixed without deleting `.relate/`. A link to a missing note is not an error at all: it makes a stub node in the graph that no note describes. A deleted note is forgotten only when nothing links to it; when something does, its node survives as a stub with its edges, and the graph is one node ahead of the notes.

## Answer to question 5: what the merge driver must guarantee

1. **Exact canonical form.** After a merge, the next checkpoint that writes rewrites every note whose bytes differ from relate's rendering — measured at 19 ms each for 1,000 notes. The driver's output must therefore be byte-identical to what relate would write: LF line endings, a trailing newline, keys in relate's order (`type`, `name`, then the rest sorted), relationship keys sorted with entries sorted by target, quoting only where YAML needs it, one blank line between the frontmatter and the body, and each additional body property as a `## <name>` section. A cheap safety net: rbd's sync step reopens the store and checkpoints explicitly before committing what it pushes, so anything the driver wrote differently is canonicalized in that same commit rather than in someone's later edit.
2. **Never leave conflict markers.** They are not recoverable by relate — the open fails on the note, naming the file and line — so the driver must resolve or refuse.
3. **No dangling wikilinks in what it writes.** A wikilink to a note that does not exist makes a stub node in the graph that no note describes. A merged note's `BLOCKS`/`WAITS_FOR` entries must point at notes that exist in the merge result, or the link must be dropped and recorded as a conflict.
4. **Deletions must be explicit in the graph.** `git pull` that removes a note does not remove its node when another note still links to it: the node survives as a property-less stub and the edges stay. `rbd sync` must therefore, after the reopen, delete nodes that have no note file (the spec's stub-node rule, and it must run whether or not anything links to them) together with their edges, and record them in the summary. Relate will not write a note for such a node, so the graph and the notes stay divergent until validation does this.
5. **Additions and edits need nothing special.** A note added or changed on disk is loaded as it is; a canonical one costs no write at all.

## Notes for the sync design

- Everything about a pull's cost is the open: 73–85 ms for 2,000 notes, 286–319 ms for 10,000, whatever K is; the close is under 2 ms when nothing changed. So an ordinary sync is cheap; the expensive operation is a checkpoint that has something to write.
- The explicit checkpoint (`Database::checkpoint()`, which always writes) is the one that rewrites notes; `checkpoint_if_pending()` (the close path) writes nothing when the WAL is clean. That is why a pull with no changes of our own costs nothing.
- APFS is slow at the durable write: the same 2,000-issue build took 18.4 s on macOS and 2.3 s on Linux in Docker (≈19 ms against ≈0.9 ms per note). The canonical-form damage from a non-canonical merge is ~20× cheaper on Linux but still a mass rewrite and a huge diff.
- A note with a non-canonical body property (say `## notes` with an extra blank line) has its body preserved; only the formatting around it is rewritten.

## What was not done

- No 10,000-issue run of Scenario C or D (the behaviour does not depend on size; the 2,000-issue numbers make the per-note cost).
- No Linux run of Scenarios B, C or D.
- No rbd product code.

## How to re-run

```
mise run spike-pull        # scenarios C and D (local, no network)
mise run spike-pull-git    # scenarios A and B, 2,000 and 10,000 issues
mise run spike-pull-linux  # scenario A on Linux in Docker
mise run test              # Spike 0's check plus Spike 1's C and D
```
