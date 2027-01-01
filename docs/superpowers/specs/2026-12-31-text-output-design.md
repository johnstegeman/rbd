# Human-readable text output for rbd commands

Bead `rbd-r79c`. The owner's decisions are the DESIGN RULINGS comment on the bead
(2026-12-31) and the approved playback with additions (2026-12-31). The sequencing line in the
bead description is superseded: this lands before the pi-rex cutover. Where this document adds
a detail the owner did not rule on, it is marked **(builder call)** so it can be checked and
overridden.

## Intent and why

rbd's text output is a wall of text: `key: value` lines and the raw markdown body, with a
literal `## acceptance` heading. The owner is used to bd's formatted output (bd's source is the
reference: `internal/ui/styles.go`, `internal/ui/terminal.go`, `cmd/bd/show.go`,
`cmd/bd/list_format.go`, `cmd/bd/doctor.go`, `cmd/bd/memory.go`; a read-only checkout was
consulted during design). When the owner redirects output the plain text must still be complete,
so the goal is one renderer with two capability sets, not two renderers.

## Goals

1. One shared text renderer in `rbd-cli`, used by eight commands: `show`, `list`, `ready`,
   `blocked`, `memories`, `doctor`, `comments` (`rbd comment list` and `show --comments`),
   `stats`.
2. On a terminal that can carry it: bd's glyphs and colours, bd's layout, light markdown
   rendering, wrapping to the terminal width.
3. Piped or redirected: the same layout with no colour, no glyphs, no wrapping and no
   markdown styling. On a terminal with `NO_COLOR` set or `--color=never`: no colour, no glyphs
   and no markdown styling, still wrapped to the terminal width — ruling 5 ties wrapping to
   the terminal, ruling 2 ties plainness to colour. Every datum a command prints today is
   still present in every mode.
4. A global `--color=always|never` flag overrides the automatic decision.
5. Windows is in scope: colour and Unicode glyphs only when the console can handle them;
   otherwise the plain form.
6. Tests: renderer unit tests (decision function, glyphs, wrapping, truncation, markdown,
   dates), a plain-text snapshot per in-scope command, and the existing text-output assertions
   that change, listed in §7.
7. `docs/ADRs/0024-text-output-contract.md` records the output contract as built, the new
   dependencies and their licences, the Windows rule and the changed assertions. The spec and
   README are brought into step with it.

## Non-goals

- Commands outside the eight: `mol show`, `mol current`, `mol ready`, `gate list`, `wisp *`,
  `prime`, `dep list`, `stale`, `lint`, `sync`, `migrate`/`convert-from-bd`, `export`,
  `doctor conflicts`. They keep today's text this pass; the renderer is shaped so they can move
  over later without redesign.
- `where` and `init` (pinned by ADR 0004): unchanged in both modes.
- JSON envelopes and `--json` data; the MCP server; any stored text; any exit code.
- No pager. Output goes straight to stdout.
- No full markdown renderer, no tables, no code-block syntax highlighting, no hyperlinks.
- No new query per row, and no change to any `rbd-core` read that JSON or MCP uses.

## Anti-goals

- A plain form that drops a datum a terminal shows, or a terminal form that drops a datum the
  current text form prints.
- Styling leaking into JSON, into stderr messages, or into a redirected file.
- The renderer rewriting stored text: on a terminal the only stored characters it removes are
  the markdown markers listed in §1.6 and the control characters dropped by that section's
  builder call; when piped it changes none (the ADR 0023 leading space and any escaped marker
  line come through untouched).
- A glyph whose meaning had to be guessed: ● and ⊘ come from the digest the read already
  returns.

## Constraints

- Terminal detection is `std::io::IsTerminal` on stdout. No crate for it.
- `NO_COLOR` counts as set only when non-empty.
- New dependencies are pure Rust only: the `no_c_dependency` test stays green and
  `THIRDPARTY-NOTICES.md` stays current.
- Where the owner's rulings are silent, bd's behaviour is the reference.

## 1. The shared renderer

New module `crates/rbd-cli/src/text/` (submodules `style`, `width`, `markdown`, `date`,
`list`, `show`, `doctor`, `stats`, `comments`, `memories` — the exact split is the builder's).
`main.rs` keeps argument parsing and calls into it.

### 1.1 Capabilities

One pure function decides everything, from injected inputs so it can be unit-tested without a
terminal or process environment:

```rust
pub enum ColorChoice { Auto, Always, Never }

pub struct StyleInputs {
    pub is_terminal: bool,      // std::io::IsTerminal on stdout
    pub flag: ColorChoice,      // --color, default Auto
    pub no_color: bool,         // NO_COLOR set and non-empty
    pub term_dumb: bool,        // TERM is "dumb" (case-insensitive)
    pub clicolor_zero: bool,    // CLICOLOR=0
    pub clicolor_force: bool,   // CLICOLOR_FORCE set and non-empty (bd honours it)
    pub ansi_supported: bool,   // §1.2: true off Windows; the console probe on Windows
}

pub struct Capabilities {
    pub color: bool,            // SGR colours and attributes
    pub glyphs: bool,           // status glyphs instead of status words
    pub width: Option<usize>,   // Some(n): wrap and truncate to n columns; None: never wrap
    pub markdown: bool,         // light markdown rendering of bodies and comment text
}
```

Rules, in order:

1. `--color=never` → `color = glyphs = markdown = false`.
2. `--color=always` → `color = glyphs = true`; `width` is still `Some(w)` only when
   `is_terminal`, so a pipe is never wrapped (ruling 5); and `markdown = color && is_terminal`,
   so stored text is rendered only on a terminal (ruling 8).
3. `Auto`: `color = glyphs = (is_terminal && !no_color && !term_dumb && !clicolor_zero &&
   ansi_supported) || (clicolor_force && !no_color && ansi_supported)`. `CLICOLOR_FORCE` is
   bd's; where bd lets it beat `NO_COLOR`, **`NO_COLOR` wins** (owner, spec review): a set
   `NO_COLOR` turns colour, glyphs and markdown off in every case, including `CLICOLOR_FORCE`.
4. `width = is_terminal.then_some(terminal_width)`; `terminal_width` is the width reported for
   stdout, falling back to 80 when unknown or 0 (the fallback is the ruling's; bd also caps at
   100 — **builder call**: no cap, the ruling says the terminal width). Wrapping and truncation
   therefore depend on `is_terminal` alone, never on colour: a terminal with `NO_COLOR` set
   still wraps; a pipe never does.
5. `markdown = color && is_terminal` in every rule above. `color` and `glyphs` are
   separate fields only so a unit test can pin that one boolean drives both.

All env inputs are gathered once by a thin wrapper over `std::env` (unit tests build
`StyleInputs` directly). The console probe (§1.2) runs only when `is_terminal` and the flag and
env say styling is possible, so the piped and `NO_COLOR` paths never touch it.

### 1.2 Windows

Colour and glyphs need a console that interprets ANSI sequences. The choice:

- Off Windows `ansi_supported = true`.
- On Windows, a `cfg(windows)` probe asks the console itself, with no crate: `kernel32`
  `GetStdHandle(STD_OUTPUT_HANDLE)`, `GetConsoleMode`, `SetConsoleMode`, declared locally
  (`#[link(name = "kernel32")] extern "system"`). If the mode already has
  `ENABLE_VIRTUAL_TERMINAL_PROCESSING` (0x0004), the probe returns true; otherwise it tries
  `SetConsoleMode(mode | 0x0004)` and returns whether that succeeded. A failed `GetConsoleMode`
  (not a console handle) or a failed `SetConsoleMode` returns false → the plain form.
  When the probe turned the flag on itself, a drop guard calls
  `SetConsoleMode(handle, original_mode)` before exit, so the console is left as it was found
  (the choice: restore, rather than accept leaving ANSI processing enabled).
- No environment sniffing (`WT_SESSION`, `TERM_PROGRAM`, …): the console mode is the actual
  capability, and it is the same question the escape sequences depend on.
- Glyphs are safe there: Rust's Windows stdout writes a console handle through `WriteConsoleW`
  (UTF-16), so the characters do not depend on the console code page.
- The decision itself is the pure function of §1.1, unit-tested with injected
  `ansi_supported` values; the FFI shim is a few lines and is exercised by Windows CI (a test
  asserts the probe returns a bool without crashing).

### 1.3 Palette and attributes

bd's Ayu colours, dark-background values, emitted as 24-bit SGR (no crate; one small writer for
`\x1b[…m`). **Builder call**: no light/dark detection — bd uses lipgloss's adaptive palette,
rbd uses the dark values, which read on both a dark and a light background.

| role | SGR |
|---|---|
| reset | `\x1b[0m` |
| bold | `\x1b[1m` |
| dim | `\x1b[2m` |
| italic | `\x1b[3m` |
| pass (ok, closed-ok) | `#c2d94c` |
| warn (in_progress, warning) | `#ffb454` |
| fail (blocked, error, problem) | `#f07178` |
| muted (deferred, closed rows, inline code, secondary text) | `#6c7680` |
| accent (gated, epic) | `#59c2ff` |
| priority P0 | `#f07178` + bold |
| priority P1 | `#ff8f40` |
| priority P2 | `#e6b450` |
| priority P3, P4 | no colour |

Every styled line resets before its newline, so a line's styling never leaks into the next.

### 1.4 Glyph table and the derived status

| state | glyph | colour | plain word |
|---|---|---|---|
| `open` | ○ | none | `open` |
| `in_progress` | ◐ | warn | `in_progress` |
| `blocked` (stored) | ● | fail | `blocked` |
| `closed` | ✓ | pass | `closed` |
| `deferred` | ❄ | muted | `deferred` |
| gated (derived) | ⊘ | accent | `gated` |
| blocked (derived) | ● | fail | `blocked` |

Every rbd status has a bd glyph, so none is invented. bd's `pinned`, `custom` and `gated`
status values are not rbd statuses; ⊘ is used only for the derived state below.

**Derived state of a digest** (no extra query — the digest already carries it):
`Digest.status` wins unless it is `open`. An `open` digest is `gated` when any id in
`Digest.blocked_by` parses as a gate (`rbd_core::parse_id(id).map(|s| s.kind) == Ok(IdKind::Gate)`),
else `blocked` when `blocked_by` is non-empty, else `open`. (`blocked_by` is readiness query
3.4: direct open blockers, awaited issues and pending gates; gate ids are `gate-<8>` and an
issue prefix can never be `gate`, so the shape test is exact.) Precedence when an issue has both
a pending gate and a blocker is **gated** (builder call: resolving the gate is the action the
owner takes). A wisp row is a digest too; it carries no `blocked_by`, so it is its stored
status.

The glyph carries the state only where glyphs are on. Where they are off, the state is spelled
with the plain word above, so redirecting never loses the difference between `open`, `blocked`
and `gated`.

The **glyph** is the derived one wherever `blocked_by` is at hand: `list`, `ready`, `blocked`
rows and the `show` header. The **word** in `show`'s badge is the stored status, and its
` · GATED` and ` · BLOCKED` suffixes mark a pending gate and a dependency-blocked open issue (§2).
`show`'s edge-target rows use the target's stored status too (§2.1).

Doctor uses the ruling's marks: `✓` ok, `!` warning, `✗` problem; plain words `ok`, `warn`,
`error` as today. Bullet in rendered markdown: `•`.

### 1.5 Width, wrapping and truncation

- Only when `Capabilities.width` is `Some(w)`. A line is wrapped at word boundaries; the
  indentation of the wrapped block counts toward `w`; a word longer than the remaining width is
  placed on its own line and broken at `w`; cell widths are Unicode display width
  (`unicode-width`), so wide CJK and emoji count 2.
- A source line's own leading spaces are kept, and its wrapped continuations align to them on
  top of the block indent (all of which counts toward `w`). Lines inside a fenced block are
  never re-flowed: their runs of spaces stay, and a fenced line wider than the width is broken
  by whole characters, its continuations keeping the block indent and the line's own leading
  spaces.
- Stored paragraph breaks (blank lines) are kept; wrapping never joins paragraphs.
- Truncation (list rows only) ends the trimmed text with a single `…`. **Builder call**:
  the ellipsis sits at the end of the title.

### 1.6 Markdown (terminal only)

Light, built-in, applied to bodies and comment text when `Capabilities.markdown`:

- A line that starts at column 0 with `- ` or `* ` becomes a `• ` bullet. Column 0
  only: an escaped marker line (ADR 0023's leading space) is left as stored, and an indented
  line is not a bullet — no nested-list rendering.
- A line that starts at column 0 with `#`…`######` + space drops the hashes and prints bold;
  the bold is reopened after an inner span's reset, so a heading containing inline code stays
  bold and still ends with one reset.
- Inline code `` `x` `` drops the backticks and prints `x` dimmed.
- `**x**` prints `x` bold; `*x*` and `_x_` print `x` italic, the marker only at a word
  boundary (`*x*`, not `foo_bar_baz`).
- Tables, code fences, links, images, HTML and every other construct are printed as stored; the
  content of a fenced block is otherwise untouched (no bullet/heading/inline transforms inside
  a fenced block).
- Text that is not a marker is printed as stored.

When `Capabilities.markdown` is false, stored text is printed line by line, indented two
spaces, with no transformation at all (the ADR 0023 leading space stays; a literal `## x` and
`` `x` `` stay as stored).

**Builder call — control characters.** On a terminal, ESC (0x1B) and other C0 controls except
newline and tab in stored text are dropped from the styled output so a stored body cannot
inject styling or move the cursor. The plain (piped) form passes stored bytes through unchanged;
`bd` sanitises similarly (`internal/ui/sanitize.go`).

### 1.7 Dates

- On a terminal, `show` prints dates as `YYYY-MM-DD` (UTC) — bd's rule — derived from the
  stored RFC 3339 timestamp through `rbd_core::parse_rfc3339_millis`; a timestamp that does not
  parse is printed verbatim.
- Comments on a terminal print a relative date from `now`: `< 60s` `just now`, `< 60m`
  `Nm ago`, `< 24h` `Nh ago`, `< 30d` `Nd ago`, else `YYYY-MM-DD`.
- When piped, every timestamp is printed exactly as stored.

## 2. `show`

Header line:

```
{marker} {id} · {title}   [P{priority} · {STATE}{ · GATED}]
```

- `{marker}` is the status glyph and a space on a terminal, empty when piped.
- `{STATE}` is the stored status word, uppercased (`OPEN`, `IN_PROGRESS`,
  `BLOCKED`, `CLOSED`, `DEFERRED`). Two suffixes are appended in both modes when the issue is
  `open`: ` · GATED` when it is held by a pending gate (a gate id in `blocked_by`), else
  ` · BLOCKED` when `blocked_by` is non-empty. The glyph is the derived one (§1.4), so an open
  gated issue's header is `⊘ rbd-a1b2 · title   [P2 · OPEN · GATED]` and an open issue blocked
  by a dependency is `● rbd-a1b2 · title   [P2 · OPEN · BLOCKED]` (and `[P2 · OPEN · BLOCKED]`
  with no marker when piped, which is why the suffix is printed in both modes).
- Styling: marker in its status colour, id in accent, badge status word in its colour, P0/P1/P2
  in priority colour.

Meta lines, joined with ` · `, a part omitted when its field is absent:

1. `Created by: {created_by}` · `Claimed by: {claimed_by}` · `Assignee: {assignee}` ·
   `Type: {type}`
2. `Created: {created}` · `Claimed: {claimed_at}` · `Updated: {updated_at}` ·
   `Closed: {closed_at}`

Then, each on its own line when present:

- `Close reason: {close_reason}` — when the reason has more than one line it becomes a
  `CLOSE REASON` section in the body position instead.
- `External: {external_ref}`

Both modes print every one of the fields the current `show` text prints: `created_by`,
`created_at`, `updated_at`, `closed_at`, `close_reason`, `claimed_by`, `claimed_at`,
`external_ref`, `assignee`, `labels`, `parent` (in the PARENT edge section), and `metadata`
(which today's `show` text does not print; the read carries it and the owner asked for it).
On a terminal the dates are dates (§1.7); piped they are the stored timestamps.

Body sections, in this order. Body text is indented two spaces in both modes and the
indent counts toward the wrap width (§1.5):

- `DESCRIPTION` — always printed; when empty the section shows `  (none)` (muted on a
  terminal), as bd does.
- `DESIGN`, `NOTES`, `ACCEPTANCE CRITERIA` — only when the stored text is present and not
  whitespace-only. (The order is the ruling's, which differs from today's
  description/design/acceptance/notes order.)
- `LABELS: {labels joined with ", "}` — one line, only when labels are set.
- `METADATA` — only when metadata is set: one `  {key}: {value}` per entry in key order.
- Edge sections: one per edge type side that has entries, in this order — `BLOCKED BY`,
  `BLOCKS`, `WAITS FOR`, `WAITED ON BY`, `PARENT`, `CHILDREN`, `RELATED`, `DISCOVERED FROM`,
  `DISCOVERED`, `GATES`, `GATED BY` (the mapping of `Edges` sides: `BLOCKS` in → `BLOCKED BY`,
  out → `BLOCKS`; `WAITS_FOR` out → `WAITS FOR`, in → `WAITED ON BY`; `PARENT_OF` in →
  `PARENT`, out → `CHILDREN`; `RELATED` both sides merged → `RELATED`; `DISCOVERED_FROM` out
  → `DISCOVERED FROM`, in → `DISCOVERED`; `GATES` out → `GATES`, in → `GATED BY`). The
  `ON` edge is a comment attachment (a Comment's `ON` edge to its issue, kept in
  `FullIssue.edges.on` for the JSON): it is not an edge section and never printed — comments
  print under `COMMENTS` (§2.3). A section heading is bold (uppercase) on a terminal, plain
  text when piped, and rows are indented two spaces.
- `COMMENTS` — only with `--comments` (as today): one block per comment (§2.3).
- `CLOSE REASON` — only for a multi-line close reason (**builder call**): a section in the
  body position, after `ACCEPTANCE CRITERIA` and before `LABELS`.
Section headings are blank-line separated (one blank line before each heading) exactly as bd
prints them.

### 2.1 Edge rows

A row is:

```
  {marker} {id} {title}
```

with `{marker}` the glyph of the target's stored status (or that stored status word when
piped, e.g. `  closed rbd-cc11 Fix the thing`), `{title}` omitted for a Gate target (a gate has
no title), and for a Gate target the marker is ⊘ while its state is pending and ✓ once passed,
with the plain word `pending`/`passed`. A referenced id nobody finds prints `{marker} {id}` with
`?` on a terminal and the word `missing` when piped (a dangling ref is `doctor`'s finding,
not `show`'s).

**Builder call — where the target's state and title come from.** `show_issue` returns edge
targets as ids only (`EdgeRef` has no title or status) and its JSON must not change. In text
mode `show` therefore makes one extra read through a new `rbd-core` function — one query for
the whole set of referenced ids (issues and gates together), returning id → (kind, state,
title) — never a query per row and never called from `--json`, MCP or any other command.
`FullIssue` and `show`'s JSON are unchanged.

### 2.2 Empty body

When `DESCRIPTION` is empty the section is still printed with `  (none)` — as bd does — in both
modes (the `(none)` word is a datum, not decoration).

### 2.3 Comments (in `show --comments` and `rbd comment list`)

Terminal, per comment, blank line between comments:

```
{author} · {relative date}
  {indented, wrapped, light-markdown text}
```

Piped, per comment, exactly today's shape (`print_comment`):

```
{created_at} {author}: {first line of text}
  {each line of the text, indented; blank lines empty}
```

In `show` the blocks sit under a `COMMENTS` heading; `rbd comment list` prints them with no
heading (as today).

## 3. `list`, `ready`, `blocked`

One row per digest. Terminal row:

```
{glyph} {id} [P{priority}] [{type}] @{assignee} [{labels}] - {title}
```

- `@{assignee}` only when assignee is set; `[{labels}]` (space-separated inside the brackets, as
  bd does) only when labels are non-empty.
- Closed rows are dimmed+muted as a whole line on a terminal, plain when piped.
- Trimming to the terminal width drops, in order: labels, assignee, then ellipsis-truncates the
  title (§1.5). The id, priority and type are never dropped; if the row still does not fit it
  overflows rather than hiding them.
- Piped row (glyphs off, so the state is a word), keeping today's field order with the two
  optional fields added:

```
{id} {state} p{priority} {type} @{assignee} [{labels}] {title}
```

- `blocked` appends the reasons to the row in both modes, exactly as today's datum set:
  ` ({kind}: {id}, {kind}: {id})`.
- `ready --mol` keeps its existing header line
  (`molecule: {id} — {title} · {n}/{total} ready`) above the rows in both modes.
- No footer, no summary line, no legend (bd's pretty tree and footer lines are not copied: the
  ruling asks for the compact row only).

## 4. `memories`, `doctor`, `stats`

### `memories`

Terminal: the key in bold on its own line, then the text wrapped and indented two spaces, one
blank line between memories. Piped: today's line (`{key}: {first line of the text, at most 80
characters}`), unchanged.

### `doctor`

One line per check, in report order, then the summary line.

- Terminal: `{mark} {check}: {message}{fixed}` where `{mark}` is `✓` in pass colour, `!` in
  warn colour, `✗` in fail colour, and `fixed` is ` (fixed)` as today; then a blank line and
  `summary: {n} ok, {n} warn, {n} error, {n} fixed` (muted label words as bd does not have an
  equivalent — builder call: keep the line as today, unstyled).
- Piped: exactly today's text (`{status} {check}: {message} (fixed)` and the summary line),
  so the existing doctor text assertions still hold.

### `stats`

Terminal: headed blocks of counts, labels left-padded in a column, headings bold uppercase:

```
ISSUES
  open         3
  in_progress  1
  blocked      2
  deferred     0
  closed       9
  total        15

FRONTIER
  ready               3
  blocked_by_reasons  2

BY TYPE
  task  10
  bug   5

GATES
  pending  1

COMMENTS
  4

MEMORIES
  2

WISPS
  open    1
  closed  0
```

Each block's labels are followed by two spaces at minimum: every label in a block is
padded with spaces to the width of the widest label in that block plus two, then the value.
A block with one bare value (`COMMENTS`, `MEMORIES`) prints it indented two spaces. The
snapshot pins the bytes.

Empty `by_type` prints the heading with `  (none)`. Piped: today's `key: value` lines
unchanged (the `EXPECTED_TEXT` snapshot in `stats.rs` stays green).

## 5. The new flag

A global `--color <auto|always|never>` (default `auto`), alongside the existing global flags in
`Cli`; it does not affect `--json` output, which is never styled or wrapped. Help text:
`When to colourise and glyph text output (default auto: only on a terminal that supports it).`

## 6. Dependencies and licences

Pure Rust only; the `no_c_dependency` test (`crates/rbd-core/tests/no_c_dependency.rs`) stays
green and `mise run notices` regenerates `THIRDPARTY-NOTICES.md`:

- `unicode-width` (MIT OR Apache-2.0) — display width of stored text and row fields.
- `terminal_size` (MIT OR Apache-2.0) — stdout width on Unix and Windows.

No crate for colour (a few SGR constants), terminal detection (`std::io::IsTerminal`), dates
(`rbd_core::parse_rfc3339_millis` plus a `YYYY-MM-DD` formatter) or the Windows console probe
(kernel32 FFI). `Cargo.lock` is committed.

## 7. Tests

- Renderer unit tests in `crates/rbd-cli/src/text/`:
  - the capability decision table: every combination of `is_terminal`, `--color` and the env
    flags, including `NO_COLOR=""` (not set) against `NO_COLOR=1` (set), `TERM=dumb`,
    `CLICOLOR=0`, `CLICOLOR_FORCE`, `ansi_supported=false`, that `--color=always` on a pipe
    turns colour and glyphs on but leaves `width = None` and `markdown = false`, that
    `NO_COLOR` or `--color=never` on a terminal leaves `width = Some(w)` while clearing
    `color`, `glyphs` and `markdown`, and that `NO_COLOR` set with `CLICOLOR_FORCE` set
    stays plain;
  - the glyph table and the derived-state rule (open, blocked by a blocker, gated by a gate,
    both, stored statuses, wisp row);
  - wrapping: exact widths, wide characters, long words, indentation, paragraph breaks, and no
    wrapping when piped;
  - row trimming order (labels, assignee, ellipsis) and that id/priority/type are never
    dropped;
  - the markdown subset (each rule, and that nothing else changes; fenced block untouched) and
    that piped text is verbatim;
  - date formatting and the relative thresholds, and the verbatim fallback;
  - ESC stripping on the styled path and pass-through on the plain path.
- A plain-text snapshot per in-scope command under `tests/golden/text/`: `show` (full issue with
  every optional field, sections, edges, metadata, labels), `show --comments`, `list`,
  `ready`, `ready --mol`, `blocked`, `memories`, `doctor`, `comment list`, `stats` — produced
  through the built binary with stdout piped, and compared after normalising the store's temp
  path and current timestamps where they appear.
- A styled snapshot for `show` and one `list` row set produced with `--color=always` (glyphs and
  SGR bytes pinned; wrapping and markdown are covered by the unit tests, since a test cannot
  make stdout a terminal).
- Existing assertions that change (owner's ruling: they change deliberately and are listed in
  the ADR): every text-mode assertion on the in-scope commands in
  `crates/rbd-cli/tests/issues.rs` (`show`), `comments.rs` (`comment list`, `show --comments`),
  `listing.rs`, `deps.rs` (`ready`, `blocked`), `memories.rs`, plus the new plain snapshots.
  `stats.rs`'s `EXPECTED_TEXT`, `doctor.rs`'s check lines and `scenarios.rs`'s `where` lines do
  not change; any that does during implementation is listed in ADR 0024.

## 8. Docs

- `docs/ADRs/0024-text-output-contract.md`: the contract as built (the layouts, the capability
  rules, the glyph table, the Windows rule, the new read for edge targets), the two new
  dependencies and their licences, and the changed assertions.
- `docs/design/implementation-spec.md`: the text form described for the eight commands
  (replacing "one `label: value` line per field" descriptions where they are for `show`,
  `list`, `ready`, `blocked`, `memories`, `doctor`, `comments`, `stats`).
- `docs/design/remaining-commands.md` and `README.md`: any example output updated; the
  `--color` flag documented.
- `AGENTS.md`: the technology paragraph notes the renderer and the two crates.

## 9. Builder calls (check these)

1. No cap on wrap width; the terminal width is the wrap width, 80 when unknown (§1.1).
2. bd's dark palette; no light/dark detection (§1.3).
3. Gated wins over blocked when an open issue has both (§1.4).
4. ESC and other C0 controls (except newline, tab) are dropped from styled output only; the
   piped form is byte-for-byte the stored text (§1.6).
5. One extra batch read in `rbd-core` for `show`'s text mode, to get edge-target states and
   titles without changing `show`'s JSON or adding a per-row query (§2.1).
6. A multi-line close reason becomes a `CLOSE REASON` section after the body sections (§2).
7. Empty `by_type` prints `(none)` under `BY TYPE`; the doctor summary line stays as today
   (§4).
8. Piped `stats`, `doctor`, `memories` and comments keep today's exact lines; piped `list`,
   `ready`, `blocked` keep today's field order with `@assignee`/`[labels]` added and the
   derived state word; piped `show` uses the new layout with full timestamps (§2, §3, §4).
9. A terminal with `NO_COLOR` or `--color=never` still wraps to its width; only a pipe is
   unwrapped (§1.1).
10. The `show` header spells the stored status and appends ` · GATED` or ` · BLOCKED`;
    its glyph is derived. Edge-target rows show the target's stored status and spell a pending
    gate `pending` (§1.4, §2, §2.1).
11. Body text is indented two spaces in both modes and the indent counts toward the wrap width
    (§2).

## 10. What is left to the builder

The module split inside `crates/rbd-cli/src/text/`, the SGR writer, the wrap/truncate routines,
the `rbd-core` target-summary read and its one query (or two: issues and gates), the markdown
subset parser, the snapshots and the unit tests, the ADR and doc updates, and the
`THIRDPARTY-NOTICES.md` regeneration. Nothing here needs the owner again unless a builder call
above is wrong when checked against the code.
