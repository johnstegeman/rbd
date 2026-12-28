# ADR 0002: sync canonicalizes notes and deletes nodes whose note is gone

- Status: accepted
- Date: 2026-12-22
- Decided by: Spike 1 (bead rbd-7r0); measurements in `spikes/1-pull-cost/RESULTS.md`.

## Context

rbd syncs by making relate's markdown vault a git clone (spec sections 3 and 7), and merges notes with `rbd merge-driver` (spec section 6). After a pull or merge, notes have changed on disk while the store is closed, and the next command opens the store and closes it (checkpointing).

Spike 1 measured what relate 1.7.0 does with notes changed on disk:

- A pull of K canonically formatted notes costs only the load — 73–85 ms for a 2,000-note vault, 286–319 ms for 10,000, whatever K is — and relate rewrites **no** notes; `git status` is clean afterwards. A fresh clone with no `.relate/` sidecar behaves the same and bootstraps the sidecar without touching a note.
- Relate rewrites a note at checkpoint only when the note's bytes differ from its own rendering — and then it rewrites **every** such note, whichever notes actually changed: one ordinary edit in a vault with 1,000 non-canonical notes rewrote all 1,000 (19 s on macOS, ≈19 ms each). No data is lost; only the formatting is normalized.
- A note deleted on disk disappears from the graph only when nothing links to it. When another note still links to it, the node survives as a property-less stub, its edges stay, and relate never writes a note for it — the graph ends up ahead of the notes. A wikilink to a note that does not exist does the same at open, happily.
- Git conflict markers and invalid YAML fail the open outright, with an error naming the file and the line, leaving every file untouched; fixing the note reopens the store with `.relate/` intact.

The merge driver's output therefore decides whether a merge with any change of our own turns into a mass rewrite, and whether deletions actually propagate.

## Decision

1. **The merge driver writes relate's canonical note form.** Byte-identical to what relate would render: LF line endings and a trailing newline; frontmatter keys in relate's order (`type`, `name`, then the rest sorted); relationship keys sorted, entries sorted by target; values quoted only where YAML requires it; one blank line between the frontmatter and the body; the `description` property as the bare body and every further body property as a `## <name>` section.
2. **Sync canonicalizes through relate after the merge.** `rbd sync` reopens the store after the merge and runs an explicit checkpoint before committing and pushing, so any note the driver or a hand edit left non-canonical is rewritten in the same commit rather than in someone's later edit. The checkpoint writes nothing when every note is already canonical, so the common case stays free.
3. **The driver never writes a dangling link or a conflict marker.** A merged relationship entry whose target has no note in the merge result is dropped and recorded as a conflict. A note the driver cannot parse or resolve stops the sync with exit 6 naming the file — relate would refuse the open anyway.
4. **Sync deletes nodes whose note is gone.** After the reopen, before validation finishes, every node with no note file on disk (the property-less stub a deleted note leaves behind, and the stub a dangling link made) is deleted together with its edges and reported in the summary. Nothing else in relate removes them.
5. **A pull that brings only canonical notes stays free.** No requirement is added to the sync path beyond the reopen; the checkpoint in (2) does nothing when the notes are already canonical.

## Evidence

- Scenario A (canonical pull, 2,000 and 10,000-issue vaults, K = 10, 100, 1,000): 0 notes rewritten, 0 dirty lines in `git status`, open 73–85 ms / 286–319 ms, close 0.3–0.4 ms / 1.6–1.9 ms. Scenario A on Linux (2,000 issues): the same, open 42–45 ms.
- Scenario B (fresh clone, no `.relate/`): 0 notes rewritten, git clean, open 82 ms (2,000) and 286 ms (10,000), close under 2 ms; the second open of the same clone is no slower and no cleaner.
- Scenario C (1,000 non-canonical notes in a 2,000-issue vault): open and close with nothing changed rewrote 0 notes (close 0.4 ms); one edit plus close rewrote all 1,000 (19,293 ms); a second edit rewrote 0 (close 145 ms); the graph's data before and after is identical apart from the property the test itself changed.
- Scenario D: conflict markers and invalid YAML fail the open naming the file and line and leave files untouched (fixing the note reopens normally); a missing link target makes a stub node (200 → 201 nodes, no note written); deleting a linked note leaves a property-less stub with its edge (200 nodes, 199 notes); deleting an unlinked note, or a note and its link, removes the node (199 = 199); a note added on disk is loaded and kept byte for byte.

## Consequences

- The merge driver is tied to relate's exact rendering, and relate's rendering is not a documented contract — a relate upgrade can change it. Spike 0's test plan already puts the relate regression suite in CI; a canonical-form check (open a store, edit one note, assert the rest of the vault is unchanged) belongs there so a rendering change is noticed as a mass rewrite rather than as a surprise diff.
- Sync performs a write (the explicit checkpoint) after every merge, so a merge that brought non-canonical notes pays ≈19 ms per note on APFS (≈0.9 ms on Linux) once, in the sync commit.
- The spec's validation list grows: deleting a node with no note file is not optional bookkeeping, it is the only thing that makes a deleted note stay deleted.
- An open that fails on a bad note is recoverable in place: rbd can tell the user which file and line to fix, and does not need to delete `.relate/`.
- No change to the store layout or to the ready query; the PRD is unchanged.

## Erratum (2026-12-22)

Decision 1 says frontmatter keys are in the order `type`, `name`, then the rest sorted. The golden note written by the step 1 canonical-form test (`tests/golden/issue-note.md`) shows the real order: `type` (the label) first, then every property sorted by name, with `name` in its sorted place. A property named `type` is written as `type_property` and read back as `type` (spec section 4). The decision itself is unchanged: the driver writes exactly what relate renders, and the golden file is the reference.

## Amendment (2026-12-22, ADR 0007)

The vault layout gains `ontology.yaml`, a committed product file that `rbd init` writes and relate reads as the vault's ontology declaration (ADR 0007). It is not a note and the merge driver does not touch it. The consequence above that the store layout is unchanged held when this ADR was accepted; ADR 0007 supersedes that point.

## Amendment (2026-12-23, ADR 0011)

Decision 2: the explicit checkpoint must come **after** validation has deleted the stub nodes, not before it. Measured on relate 1.7.0: an explicit checkpoint writes a property-less note for every stub node, after which "no note file" no longer identifies it. Decision 3: the driver does not check link targets (it sees one file, and a one-sided merge never calls it); validation removes dangling links.
