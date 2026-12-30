# 0022. Excluding molecule steps from `list` and `ready`

Status: accepted (design chat, 2026-12-29; bead rbd-xs6p, epic rbd-3df0). Amends ADR 0015 (listing surface) and builds on ADR 0018 (molecules and formulas).

## Context

A consumer that lists work a person can pick (pi-rex's new-work picker) must drop molecule steps. In rbd a molecule root is an Issue of type `molecule` and is never in `ready`; each step is a child Issue with a dotted id and a `step:<key>` label that rbd stamps itself (ADR 0018). After ADR 0015, `list` and `ready` rows carry `parent` and `labels`, so a client can recognise a step, but the store cannot exclude one, and a client-side filter breaks `--limit` because the limit applies before the filtering. The bead was first filed against bd 1.4.2, where a step is indistinguishable from ordinary work in `bd ready --json` and the only discriminator is the id prefix. rbd does not have that gap, only the missing filter. The id shape is not a usable discriminator: real child beads such as `<prefix>-pxhb.1` have dotted ids too.

## Decision

- **A filter, not a row change.** `list` and `ready` take `--exclude-molecule-steps` (boolean, default off). The MCP `list` and `ready` tools take `exclude_molecule_steps: boolean`.
- **A step is defined by structure.** An Issue whose parent is an Issue of type `molecule`. Not by the `step:` label and not by id shape, so a step whose label was removed is still excluded and a child of an epic or task is never excluded.
- **Applied in the core filter before `--limit`**, like the other `ListFilter` fields. Digest rows do not change. `ready` keeps its default behaviour: steps are ordinary ready work for `ready --mol` and `mol current`.
- **`ready --mol <root-or-step>` together with `--exclude-molecule-steps` is a usage error, exit 2**, because the combination selects steps and excludes them.
- **Wisps are unaffected**; they have no parent.

## Evidence

pi-rex's picker (rex-config) hid real child beads when it matched on `.` and showed unlabelled steps when it matched on labels; the structural rule is the one bd's own `issueops/molecule.go` states ("membership is the parent-child edge"). Owner choice in the design chat among: this flag; this flag plus a row field naming the root; a generic `--exclude-label`.

## Consequences

- Depends on ADR 0018 (the `molecule` type and pour), so it lands after bead rbd-h5g0.
- MCP schemas grow by one boolean on two tools; the builder re-measures `tools/list` against the 12,000-character budget of ADR 0012.
- The initial MCP `tools/list` measures 9,425 serialized characters (9,163 before this bead), within the 12,000-character budget of ADR 0012.
- Tests: a step is excluded; a child of a non-molecule parent is kept; the root is absent from `ready` either way; the limit counts after the exclusion; `ready --mol` with the flag is exit 2.
