# 0023. Body text and section markers: escape on write

Status: accepted (design chat, 2026-12-31; bead rbd-d3xq). Amends ADR 0001 decision 3 (body properties).

## Context

rbd stores an issue's `description`, `design`, `acceptance` and `notes` as the note body (ADR 0001): `description` is the bare body and the other three render as `## <name>` sections. Relate's body grammar (`relate-markdown/src/body.rs`) reads a line as a section marker when it starts exactly `## ` and its first word, compared through the vault's case fold, is one of those four names. The rest of the line is not part of the match, so `## Notes`, `## Notes on the design`, `## Acceptance criteria`, `## Design decisions` and `## Description of the bug` are all markers. `## description` is a marker only while the description is still blank. The word is a boundary: `## notebook` is not a marker.

The writer fails closed. It re-parses its own render and refuses any value that would be re-split, with "a value contains the '<name>' heading the next open would re-split", or "body section '<name>' appears twice" when the matching field is also set. Nothing is stolen silently, but rbd reports both as exit 1 (unexpected), although the cause is ordinary user text. bd has no such restriction, so agents and pi-rex that write `## Acceptance Criteria` in a description fail on create, update and `mol pour`, and two records of the pi-rex export failed `convert-from-bd`. Comment text, Memory text and the Gate `reason` are frontmatter properties, not body, and are not affected.

## Decision

- **Escape, do not refuse.** Before a write, every line of the four body properties of an Issue or Wisp that the grammar reads as a section marker gets one leading space. The text is kept and renders as the same heading. A line is escaped when it starts exactly `## ` and its first word, compared through the same case fold relate uses, is `description`, `design`, `acceptance` or `notes`. All four names are escaped in all four properties, whatever the note's other fields hold, so one property's escape never depends on another's presence. A line that already has a leading space is not a marker and is left alone, which makes the escape idempotent.
- **One-way.** Nothing is undone on read: `show`, `export` and every other reader return the stored text, with the added space. Reading text and writing it back is a no-op.
- **One function, one choke point.** A single function in rbd-core escapes the text of one body property. Every write of those properties on an Issue or Wisp goes through it: create, update (CLI and MCP), `mol pour` step descriptions and `convert-from-bd`. There is never a second predicate.
- **Body errors are validation, not unexpected.** Any body error relate still raises for a value (a NUL byte, a re-split the predicate missed) is `Error::Validation`, exit 6, with relate's message and the property named. Exit 1 stays for genuine unexpected failures.
- **Scope.** Issue and Wisp notes, the four body properties. Comment text, Memory text and Gate `reason` are untouched. Merge and sync need no change: bodies merge as whole sections (ADR 0011) and every stored value is already escaped. Existing stores need no migration, because the writer never accepted a marker line, so none is stored; a line the user legitimately indented before this change is untouched.

## Evidence

Relate 1.7.0 `body.rs`: `marker_heading` (private, hence rbd's own predicate), `parse_body_properties`, `render_body_properties`. The pi-rex export records `pi-rex-b9y` (`## Acceptance criteria` in its description) and `pi-rex-ve8` (`## Acceptance`), which failed `convert-from-bd`; the same failure reproduces with `rbd create --description $'## Acceptance criteria\nbody' --acceptance acc`. Owner choices in the design chat: escape rather than refuse, and one-way rather than undone on read.

## Consequences

- The predicate lives in rbd because relate's check is private, so it can drift. Tests run a table of variants through a real store and reopen it (case, `## Notes on x`, tab and other Unicode whitespace after the word, trailing whitespace, `## description`, composed and decomposed characters, a marker as the value's first line, which relate then stores in frontmatter, a line inside a fenced code block, which relate does not special-case) and assert no body error and the text preserved apart from the added spaces. The exit 6 mapping is the safety net if relate's grammar ever changes.
- The stored text can differ from what the caller sent by leading spaces on marker lines. The space is harmless in markdown (up to three leading spaces still render as a heading).
- A value whose first line is an escaped marker now begins with a space. Relate does not keep a value with outer whitespace in the body: it stores that property as a frontmatter property instead, and it reads back identically. So the storage form of such a property differs (frontmatter, not a body section), the stored text and every reader are unchanged, and the cases are covered by tests that reopen the store.
- A structural test proves no write of the four properties bypasses the function.
- `convert-from-bd` (bead rbd-7w8v) carries a conversion-only neutraliser in the meantime; this change replaces it with the shared function and keeps the report note that counts escaped records.
- Documentation: `remaining-commands.md` and `implementation-spec.md` (writes), README, CHANGELOG and `convert-from-bd.md`.
- Tests: escape table and idempotence; create, update, `mol pour` and convert with a marker heading in each of the four properties, round-tripping through a reopen; an update that sets one property when another already holds an escaped line; a NUL body is exit 6; MCP create and update; sync of an escaped note between two clones.
