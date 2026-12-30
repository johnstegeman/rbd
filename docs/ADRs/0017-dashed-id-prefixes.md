# 0017. Dashed id prefixes and one id splitter

Status: accepted (design chat, 2026-12-29; bead rbd-c396, epic rbd-3df0). Amends ADR 0005 and the id-shape table in `docs/design/remaining-commands.md` section 1.

## Context

pi-rex's store prefix is `pi-rex` (ids such as `pi-rex-8qpl`), and bd's own `pi-packages` is a real case. rbd accepts only `[a-z0-9]+` prefixes, so the store cannot be recreated with the same ids and `convert-from-bd` cannot run for it. The wisp shape `<prefix>-w-<hash>` relied on a dash-free prefix ("exactly two dashes").

## Decision

- **Prefix grammar.** One or more segments of `[a-z0-9]+` joined by single `-` (no leading, trailing or doubled dash), at most 32 characters. Every refusal (grammar, length, reservations) is a usage error, exit 2, with a message naming the rule, as `validate_prefix` returns today. Reserved: the whole prefix `gate`, the whole prefix `cmt`, and any prefix whose last segment is `w`. Existing single-segment prefixes are unchanged and no id is rewritten.
- **One splitter, parsing from the right,** in `rbd-core`, used by validation (`label_shape_reason`, `validate_store` rule 6 and `bad_id`), resolution, `doctor`, `sync`, the conversion preflight and the MCP resolver. Order: `gate-<8>` and `cmt-<8>` exactly (two segments) are Gate and Comment ids; otherwise the last dash segment is the hash with any dotted `.n` child suffix stripped; if the segment before the hash is exactly `w` the id is a Wisp and the rest is the prefix; otherwise an Issue and the rest is the prefix. Because no prefix may end in `w` and `gate`/`cmt` are reserved, no id parses as two kinds. The rule "wisp ids have exactly two dashes" is replaced by this one.
- **Resolution.** A bare hash (no dash) behaves as before; an argument containing a dash is full-id-shaped and never abbreviates. Validation floors are unchanged (3 for existing ids, minting stays at 4).
- **No compatibility handling.** No `schema_version` bump: nobody uses rbd yet, so an older binary reading a dashed-prefix store is simply unsupported.

## Evidence

pi-beads `prefixFromId` and its tests (`pi-packages-mol-1`); bd's id shapes (`internal/types/types.go`, `IDPrefixMol`); `crates/rbd-core/src/ids.rs`.

## Consequences

- Ids bd mints as `<prefix>-mol-<hash>` or `<prefix>-proto-<hash>` are not valid rbd issue ids under a dashed prefix; `convert-from-bd` mints new ids for them (ADR 0021).
- Both the id-shape table and `docs/design/implementation-spec.md` (prefix regex, id format) are updated in the same change.
