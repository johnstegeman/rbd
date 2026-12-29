# Listing surface: label filters, row labels and `updated_at`, wisps in `list` and `ready`

Bead `rbd-3vyx`, epic `rbd-3df0` (pi-rex adoption). The decisions below are the owner's,
settled in the design chat of 2026-12-29 and recorded in `docs/ADRs/0015-listing-surface.md`
and the DESIGN RULINGS comment on the bead. Where this document adds a detail the owner did
not rule on, it is marked **(builder call)** so it can be checked and overridden; the owner's
rulings on those calls (2026-12-29) are marked **(owner override, 2026-12-29)**.

## Intent and why

pi-rex (packages/pi-beads) is moving its work off bd onto rbd. Four gaps in `~/rbd-gaps.md`
block that adoption (R4, R5, R8 and the listing half of R2), and all four touch the same
surface: what the listing rows carry and how a caller can narrow them.

- **R4** A caller cannot ask `list` or `ready` for the work carrying a set of labels. Today
  `--label` is a single value on `list` only (repeat it and clap calls it a usage error),
  a comma-joined value is not split and silently returns nothing, and `ready` has no label
  filter at all. bd takes `--label a,b` (all of them) and `--label-any a,b` (at least one),
  and pi-rex's tool parameters pass those spellings straight through.
- **R5** Listing rows do not carry `labels`, so the caller cannot render the digest's labels
  column or filter after the fact.
- **R2 (listing half)** Rows do not carry `updated_at`, so abandoned work cannot be found
  from a listing. The `stale` command (ADR 0019) needs the same field.
- **R8** Wisps are invisible to the triage view: `ready`, `blocked`, `list`, `stats` and
  `export` all exclude them, and only `wisp list` shows them in a different shape. The rule
  the workspace runs on is that an ephemeral brainstorming batch stays visible in `ready`.

One documentation gap rides along (item 10 of the gaps doc): `where --help` should say that
`claim` refuses an unknown actor while other writes accept one. `where` output itself does not
change (owner override, 2026-12-29): no new text line, no new JSON field.

## Goals

1. `list` and `ready` (CLI and MCP) accept repeatable `--label` (all required) and
   `--label-any` (at least one), with bd's comma spelling accepted inside a value.
2. `list`, `ready` and `blocked` rows carry `labels` and `updated_at`, in one documented shape
   pinned by a snapshot test, and stay free of body sections.
3. `list` and `ready` accept `--include-wisps` (hidden alias `--include-ephemeral`), wisp rows
   are marked, and the default output does not change.
4. `where --help` (and the spec and README where `claim` and `RBD_ACTOR` are described)
   state the claim-actor asymmetry; `where` text and JSON output are unchanged.
5. The initial MCP `tools/list` stays under ADR 0012's 12,000-character budget; `mise run ci`
   passes.

## Non-goals

- `stale` and `lint` (bead `rbd-wg15`, ADR 0019). They will reuse this row; they are not built
  here.
- No new filter flags on `blocked`, no `--include-wisps` on `blocked`, `stats` or `export`
  (export keeps wisps out as today).
- No `--parent`, `--include-gates` or bd's inverted `--all` (pi-rex-side adaptation, gaps doc
  Appendix A).
- No body text (`description`, `design`, `acceptance`, `notes`) on any row.
- No new label storage or label normalisation: matching is against the stored labels as they
  are written today.

## Anti-goals

- A row that grows into a second `show`.
- A filter that silently returns nothing where a usage error was meant: an empty label is
  exit 2, not an empty list.
- Changing the default output of `list`, `ready` or `blocked` for a caller who does not pass
  the new flags.

## Constraints

- The digest is a documented JSON contract (`docs/design/implementation-spec.md` section 5,
  the MCP results, `prime`, `claim`, `create`, `wisp list`). Adding to it is an addendum-level
  change: the spec rows and the ADR consequences move with the code.
- MCP tool schemas are part of the 12,000-character initial `tools/list` budget and are
  asserted in `crates/rbd-cli/tests/mcp_protocol.rs`; the builder reports the measured size.
- Rust workspace, edition 2021; all logic in `rbd-core`, argument parsing and text output in
  `rbd-cli`, a thin mirror in `rbd-mcp`. Tests under `cargo nextest` via `mise run ci`.

## Decided (owner's rulings, ADR 0015)

**Row shape.** `list`, `ready` and `blocked` share one digest row:
`{id, title, status, priority, type, assignee, parent, blocked_by, labels, updated_at}` with
`labels` a sorted array of strings (`[]` when none) and `updated_at` in the stored
24-character UTC millis form (field order as ruled, so the snapshot serializes in that order;
`wisp` joins after `updated_at`). Wisp rows, only when asked for, add `wisp: true`; issue rows
omit the field entirely (not `false`). Wisp rows have `parent` null and `blocked_by` `[]`.

**Label filters** on `list` and `ready` (and their MCP parameters). `--label X` is repeatable,
every value must be present (AND); a comma inside one value is AND shorthand
(`--label a,b` == `--label a --label b`). `--label-any X` is repeatable, a comma inside a
value splits it, at least one must be present (OR). Both together mean all of `--label` AND
any of `--label-any`. Matching is exact and case-sensitive, the same as the stored labels. An
empty label after splitting (`""`, `"a,,b"`, `"a,"`) is a usage error, exit 2. Filters combine
with `--status` and `--type` by AND. No match is an empty list, exit 0.

**Wisps.** `--include-wisps` on `list` and `ready`, MCP `include_wisps`;
`--include-ephemeral` is a hidden alias so pi-beads can pass bd's spelling through. Wisps are
merged into the same listing and the same sort order as issues (priority, then `created_at`,
then id), and the label, status and type filters apply to wisp rows too. Default output is
unchanged. `blocked`, `stats` and `export` do not get the flag.

**Docs.** `where --help` states that `claim` refuses an unknown actor while other writes accept
one, and the same sentence goes into the spec and README where `claim` and `RBD_ACTOR` are
described (owner override, 2026-12-29). `where` text and JSON output are unchanged.

## Builder calls

Each of these is a choice the rulings did not settle. Any of them can be overridden before the
plan is written.

1. **`Digest` grows rather than a second row type.** `Digest` in
   `crates/rbd-core/src/issues.rs` gains `labels: Vec<String>`, `updated_at: String` and a
   `wisp` marker (omitted from JSON when false). One struct serves every row, so list, ready
   and blocked cannot drift. The ripple is deliberate and additive (no field is removed or
   renamed): `create --json`, `claim` (its `digest`), `prime --json` (`claimed` and `ready`)
   and `wisp list` rows gain `labels` and `updated_at` too. `wisp list` does **not** gain
   `wisp: true`: its rows are wisps by construction, and that command's shape stays as it is.
   `prime`'s text output and its `--budget` are unaffected: the budget is measured over the
   text only, never over the JSON rows. The plan must name the existing tests this ripple
   changes (listed under "Existing tests that change" below) and treat their updates as
   expected.
2. **Text output.** The `list`/`ready`/`blocked` text line stays
   `{id} {status} p{priority} {type} {title}` and grows no labels column; a wisp row in text
   mode is the same line (its id already carries the `-w-` shape). pi-rex reads JSON, and a
   text change would be a change to a contract nobody asked to move.
3. **`ready` gets only the new flags.** It gains `--label`, `--label-any` and
   `--include-wisps` (and MCP equivalents). It gets no `--status` or `--type`: `ready` is
   open work by definition, and the ruling's "status and type apply to wisp rows" means
   wherever those filters exist (`list`). In `ready`, `--include-wisps` adds open wisps only;
   closed wisps stay out, exactly as closed issues do.
4. **Filter parsing and validation live in `rbd-core`.** `ListFilter` carries the parsed
   label sets, so the CLI and MCP cannot disagree on comma splitting, the empty-label error or
   the AND/OR combination. The CLI passes raw values; core splits and validates.
5. **MCP parameter shape.** `list` and `ready` take `label` and `label_any`, each accepting a
   single string (comma-split, as bd's callers pass it) or an array of strings, and
   `include_wisps` as a boolean. This is the smallest schema that covers bd's two spellings;
   the plan must confirm the added characters keep `tools/list` under 12,000.
6. **`where` note goes in `--help` and the docs (owner override, 2026-12-29).** `rbd where` text
   output gains no line and `where --json` gains no field. The sentence — claim refuses an
   unknown actor while other writes accept one — goes in the `where --help` text, and in the
   spec and README where `claim` and `RBD_ACTOR` are described. Existing `where` text tests
   stay unchanged.
7. **Snapshot placement.** One snapshot test in `rbd-core` builds a small fixture store (two
   issues with labels, one blocked by the other, one wisp) and pins the exact serialized JSON
   of a `list`, a `ready` and a `blocked` row; CLI and MCP tests then assert behaviour, not
   shape, so there is one place to change the row.

8. **Blank labels and the MCP spellings (settled from the builder check).** A label value is a
   usage error, exit 2, when it is empty or whitespace-only (`""`, `"   "`, `"a,,b"`, `"a,"`) —
   the same rule `normalise_labels` uses when labels are written. Everything else is matched
   exactly, untrimmed and case-sensitive. An empty `label` or `label_any` array in MCP is **no
   filter at all**, not an error and not an empty result. Every value is comma-split in both
   forms, so `label: ["a,b"]` is the same as `label: "a,b"`: both require `a` and `b`.
9. **The whole `ListFilter` applies to wisp rows.** A wisp row is a row: `--assignee`,
   `--priority` and `--all` filter wisps exactly as they filter issues, because the merged
   listing runs every row through one filter. The ruling named only labels, status and type
   because those are the filters the adoption needed, not because wisps are exempt from the
   rest.
10. **A row's `labels` are sorted when the row is built (owner override, 2026-12-29).** The row
    copies the stored labels and then sorts them. The ruling says "sorted array", and notes
    arriving by sync merge, `convert-from-bd` or hand edits can hold any order, so the row
    cannot rely on `create`/`update` having sorted them. Filtering is a membership test and is
    unaffected by order; matching is still exact and case-sensitive.

## Left to the builder

- Where in `issues.rs` and `wisps.rs` the merged listing is assembled (a shared helper that
  takes the filter, the sort order and the wisp inclusion, so `list_issues`, `ready_issues`
  and `blocked_issues` all use it).
- How `include_wisps` threads through `ready_issues` (it takes a `None` limit today) without
  losing the existing ordering guarantee.
- The exact wording of the usage error for an empty label.
- The docs edits: section 5 digest row, the `list`/`ready`/`blocked` command rows and `where
  --help`, `docs/design/remaining-commands.md` (wisp visibility), the spec and README text
  around `claim` and `RBD_ACTOR`, the ADR 0015 consequences (measured `tools/list` size), the
  amendment table row in the spec, and `CHANGELOG.md`.

## Test plan

- Label filter truth table (core and CLI): `--label` single, repeated, comma-joined;
  `--label-any` single, repeated, comma-joined; both together; no match (exit 0, empty list);
  empty label (`""`, `"a,,b"`, `"a,"`) exit 2; case sensitivity; each combined with
  `--status` and `--type`.
- Row shape snapshot for `list`, `ready` and `blocked`: labels sorted, `[]` when none,
  `updated_at` present, no body fields, `wisp` absent on issue rows.
- Unsorted stored labels: a note whose stored `labels` are written out of order (as a sync
  merge, `convert-from-bd` or a hand edit can leave them) still produces a sorted row.
- Wisps: not present by default in `list`/`ready`; present with `--include-wisps` and with
  `--include-ephemeral`; merged in sort order; `wisp: true`, `parent` null, `blocked_by` `[]`;
  label, status and type filters applied to them; closed wisps excluded from `ready`;
  `blocked` and `export` unchanged.
- `where --help` contains the sentence about `claim` refusing an unknown actor; the existing
  `where` text output tests stay unchanged.
- Performance check: `mise run perf-issues` before and after, because the merged wisp listing
  and the per-row labels touch the `rbd list` path (93 ms cold at 2,000 issues today, budget
  500 ms).
- `mise run ci` and, before hand-off, `mise run test-linux`.

## Existing tests that change

The `Digest` ripple (builder call 1) updates these; each is an expected change the plan must
name, not a breakage:

- `crates/rbd-cli/tests/mcp_protocol.rs::read_tools_return_cli_shapes` — the digest key list
  gains `labels` and `updated_at` (and `wisp` is asserted absent on issue rows).
- The in-crate `Digest { … }` literals that test helpers build: `crates/rbd-core/src/prime.rs`
  (`fn digest` in the prime text tests), `crates/rbd-core/src/issues.rs` and
  `crates/rbd-core/src/wisps.rs` unit-test constructors — compile-level field additions.
- No golden file changes: `tests/golden/issue-note.md` pins the markdown note and the golden
  test is untouched, because the digest is JSON only and the note's stored properties do not
  change.

## Acceptance

1. `list` and `ready` accept repeatable `--label` (all required) and `--label-any` (at least
   one); a comma-separated `--label` value works as AND shorthand; the MCP tools accept the
   same.
2. `list`, `ready` and `blocked` rows carry `labels` and `updated_at`; the shape is documented
   and pinned by snapshot tests; rows stay free of body sections.
3. `ready` and `list` accept `--include-wisps`; wisps are marked in the row; default output is
   unchanged.
4. `where --help` (and the spec and README) document the claim-actor requirement; `where`
   output is unchanged.
5. The MCP initial `tools/list` stays under the ADR 0012 budget; `mise run ci` passes.
