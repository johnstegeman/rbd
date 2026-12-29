# 0013. v0.1 scope cuts: gates, formulas, import, release channels

Status: accepted (step 7 design). Amends the PRD functional requirements. Partly reversed for pi-rex adoption (2026-12-29): formulas and molecules by ADR 0018, `stale` and `lint` by ADR 0019, gate types beyond human by ADR 0020 (`gate check` and any `gh` dependency stay cut).

## Context

The PRD lists gate types human, gh:pr and gh:run with `gate check`, molecules and formulas, stale and lint, and one-command install. Owner rulings at step 7 narrow the first release.

## Decision

- Gates: human gates only. `gate add|list|resolve`. `gh:pr`, `gh:run`, timer and bead gates and `gate check` are not built; no `gh` dependency. The Gate `type` and `state` properties keep room for them (`failed` reserved).
- Formulas, molecules, `mol`, `stale`, `lint`: not built in v0.1.
- General `import`: not built. `export` (JSONL, bd field names where they exist) is the exit path. Amended by ADR 0014: `rbd convert-from-bd` converts a bd store into rbd.
- Release: archives, SHA256SUMS, `install.sh`, `install.ps1`, a tag-triggered release workflow file. No Homebrew tap, no crates.io publish, no signing.
- Wisp cleanup is the explicit `wisp gc` only; memories have no corpus budget.

## Evidence

Owner answers during the step 7 design; `docs/design/remaining-commands.md`.

## Consequences

- PRD requirements Gates (gh), Molecules and Hygiene move to a later release; the PRD milestone list is updated.
- Adding a gate type later is additive: a new `type` value and a `gate check`; readiness already treats any non-`passed` gate as a reason.
- Anything published (tag, release, tap) needs owner approval at that time.
