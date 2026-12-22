# ADR 0007: the data vault carries a committed ontology declaration

- Status: accepted
- Date: 2026-12-22
- Decided by: the step 4 whole-branch review (bead rbd-ejd). Applied in the same change as the step 4 fix pass.

## Context

Relate 1.7.0's markdown codec fails closed when a note's frontmatter holds a relationship key whose entries are all map-form (property-carrying) links and no file in the vault declares that relationship type with a bare wikilink (`relate-codec-markdown-1.7.0/src/load.rs`, `reject_undeclared_map_links`):

`Issue/<id>.md: 'BLOCKS' holds map-form link entries but no file declares the relationship type with a bare wikilink; declare it or use a bare link`

The learned relationship vocabulary lives in the `.relate/` sidecar, which `data/.gitignore` excludes and a rebuild deletes; a bare frontmatter wikilink in some note would also declare a type, but rbd never writes one. Every rbd edge write carries properties (`created_at`, `created_by`), so `create --parent` (step 3, `PARENT_OF`) and every `dep add` (step 4, all five edge types) produce map-form entries.

`rbd init` wrote only `data/.gitignore` and `data/.gitattributes`, so a store read back from its notes alone — a fresh clone of the `rbd-data` branch, or a rebuild after deleting `.relate/` — could not be opened: reads failed with `storage error: read-only open requires a root database …` and writes with the malformed-note error above. The step 4 corpus rebuild tests passed only because the test helper wrote a test-only `ontology.yaml` that no rbd command produced, so they exercised a layout the product never created.

## Decision

1. **`rbd init` writes `data/ontology.yaml` and commits it in the deterministic root commit** beside `.gitignore` and `.gitattributes`. The contents are product constants in `crates/rbd-core/src/init.rs` (`ONTOLOGY_FILE`, `DATA_ONTOLOGY`), re-exported from `rbd_core`.
2. **The declaration is the rbd vocabulary.** It declares the node labels `Issue`, `Wisp`, `Gate`, `Comment` and `Memory`, and every relationship type at every endpoint combination that can carry properties: `BLOCKS`, `WAITS_FOR`, `PARENT_OF`, `RELATED` and `DISCOVERED_FROM` over `Issue`/`Wisp` in both directions, plus `GATES` (`Gate` to `Issue`) and `ON` (`Comment` to `Issue`), so a future property-carrying edge never breaks the load. It uses the ontology-graph-spec schema relate reads (`https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json`).
3. **The ontology is part of the vault and travels with the notes.** It is a reserved non-`.md` file at the vault root that relate reads and never writes, so the git commit on `rbd-data` carries it and a clone or rebuild has the vocabulary.
4. **The corpus helper uses the product's own file** (`rbd_core::DATA_ONTOLOGY` written to `rbd_core::ONTOLOGY_FILE`), not a test-only copy, so the rebuild tests exercise the exact file `rbd init` writes.
5. **A rerun is unchanged.** A store that already exists (`store already exists`) is left untouched; this ADR does not add the file to existing stores.

## Evidence

- Reproduction with the built `rbd` before this change: `rbd init --local --prefix rbd`; `rbd create Alpha`; `rbd create Beta`; `rbd dep add <A> blocks <B>`; `rm -rf .rbd/data/.relate`; then every command failed with the relate error above (`create --parent` reproduced it with `PARENT_OF` alone, with no step 4 code involved).
- After this change the same store reopens and answers: `rbd create C` succeeds, and `rbd dep list`/`rbd blocked` print the edges and reasons; `create --parent` followed by `dep add` and `rm -rf .rbd/data/.relate` also reopens. `git -C .rbd/data ls-tree -r --name-only HEAD` lists `.gitattributes`, `.gitignore` and `ontology.yaml`, and the deterministic root commit hash is `037401e1db66cfd1c20c652ff687eaaa5d9d8aee`.
- After this change the same store reopens and answers: `rbd create C` succeeds, and `rbd dep list`/`rbd blocked` print the edges and reasons; `create --parent` followed by `dep add` and `rm -rf .rbd/data/.relate` also reopens. `git -C .rbd/data ls-tree -r --name-only HEAD` lists `.gitattributes`, `.gitignore` and `ontology.yaml`, and the deterministic root commit hash was `037401e1db66cfd1c20c652ff687eaaa5d9d8aee` at the time of this reproduction; it later became `34dcf29ea9c2f3b4ac881980230f06cf1391ff20` when the ontology gained the `Memory` label (`implementation-spec.md` section 4).

## Consequences

- The data store gains `ontology.yaml`; the deterministic root commit changes (ADR 0004 decision 5's contents now include it, and the literal hash in the tests is updated). The store layout in `docs/design/implementation-spec.md` section 3 and the relationship table in section 4 name the file.
- Stores created before this ADR lack the file. They keep working while `.relate/` exists, but a rebuild from notes fails to open until they are re-initialised or repaired by step 6's `doctor`; repairing existing stores is out of scope here.
- Adding a new property-carrying relationship type or endpoint combination now requires a matching entry in `DATA_ONTOLOGY`; otherwise the vault fails closed when it is rebuilt.
- `rbd init` writes one more file and its `git add` includes it in the root commit; `docs/design/readiness.md` section 4 records the relate finding (the oracle scripts in `tests/readiness/oracle/` predate it and are reference-only).
- ADR 0002's "no change to the store layout" note and ADR 0004's "no new files beyond …" note are amended by pointers to this ADR.
