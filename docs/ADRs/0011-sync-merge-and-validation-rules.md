# 0011. Sync, merge driver and validation rules

Status: accepted (step 6 design). Details: `docs/design/sync.md`.

## Context

Step 6 designed the merge driver, the sync state machine and validation against real git and relate behaviour. Measurements changed four things in spec sections 6 and 7 and ADR 0002, and the owner made four decisions.

## Decisions

1. **Validation runs before the explicit checkpoint.** An explicit checkpoint writes a note for every stub node (a property-less `type` and `name` file), so a stub deleted afterwards can no longer be recognised by "no note file". Spec 7 and ADR 0002 decision 2 had the checkpoint first; the order is now: reopen, validate and fix, explicit checkpoint, commit.
2. **The driver reuses relate** to parse the three notes and to render the result (temp vaults, explicit checkpoint), so its output is relate's canonical form by construction. It never rejects dangling links (a driver sees one file); validation removes them. This amends ADR 0002 decision 3.
3. **Sync resolves what git never gives the driver:** modify/delete (the modified file is kept) and `ontology.yaml`. Merges use `-X rename-threshold=100%`, because `merge.renames=false` and `-X no-renames` did not stop git pairing a deleted and a new issue as a rename.
4. **Owner decisions.**
   - Claim group merges as a unit: a new claim beats a release; both claiming keeps the earlier `claimed_at`; status is plain last-write; `open` with a claim becomes `in_progress`, `in_progress` without one becomes `open`.
   - A same-id add/add merges as one issue and keeps both original notes in `conflicts.jsonl` (`id_collision`).
   - Validation fixes cycles (drop the latest `created_at` edge) and two parents (keep the dotted or earliest parent) deterministically, records them, commits and pushes.
   - `ontology.yaml` is owned by rbd: first line `# rbd-ontology: <n>`; sync settles it itself (newer remote: exit 6; older: rewrite; equal: nothing) and `doctor` repairs stores that lack it. Changes the init constant and the deterministic root commit hash once.
5. **The lock is held in phases:** exclusive for the local commit and for the merge/validate/commit, released across `git fetch` and `git push`.

## Consequences

- Spec sections 6 and 7 are rewritten as summaries pointing at `sync.md`.
- The root commit hash changes once more (ADR 0004, ADR 0007 literals in tests).
- Two clones fix the same cycle the same way, so concurrent fixes converge.
- A relate upgrade that changes the note rendering changes the driver output with it; the canonical-form test must also run on a driver-produced vault.

## Amendment (2026-12-23, step 6 build check)

- Case-only id collisions are settled in git's index before the store opens: the lowercase path wins, the other is dropped and kept in full in a `bad_id` record (`sync.md` 4.1). Measured: relate collapses the pair into one node and its checkpoint deletes one note, so "report only" would lose data silently.
- `rbd sync --dry-run` is a fetch-and-report path that writes nothing in `data/` (`sync.md` section 9).
