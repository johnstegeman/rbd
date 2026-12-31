# 0024. Text output contract: one renderer, two capability sets

Status: accepted (bead rbd-r79c; design in `docs/superpowers/specs/2026-12-31-text-output-design.md`).

## Context

rbd's text output was a wall of `key: value` lines and a raw markdown body with a literal `## acceptance` heading, the same bytes on a terminal and in a pipe. The owner asked for bd's formatted output instead — status glyphs, colour, bd's layout, light markdown and wrapping to the terminal — while keeping redirected output complete, plain and unstyled, because piped output is read by scripts and agents. Two renderers would drift; the goal is one renderer driven by one capability decision, used by eight commands (`show`, `list`, `ready`, `blocked`, `memories`, `doctor`, `comments` (`rbd comment list` and `show --comments`) and `stats`), with the remaining commands left on today's text until they move over.

`--json` data, JSON envelopes, the MCP server, stored text and every exit code stay unchanged; `where` and `init` (ADR 0004) stay unchanged in both modes. The design and its builder calls were approved with the design doc on 2026-12-31; this ADR records the contract as built.

## Decision

**One renderer, one decision.** `crates/rbd-cli/src/text/` holds the shared renderer: `style.rs` (the pure decision `decide`, `Style::detect`, `terminal_width`), `console.rs` (the Windows probe), `ansi.rs` (roles, SGR codes, `paint`, `RESET`), `glyph.rs` (the glyph table, `plain_word`, `role_of`, and the derived state `state_of_digest`), `width.rs` (`display_width`, `wrap`, `truncate`), `date.rs` (`date_only`, `relative`), `markdown.rs` (`render`, `strip_controls`, `stored_for_output`), and one module per command group: `show.rs`, `comments.rs`, `list.rs` (a shared row renderer for `list`, `ready` and `blocked`), `memories.rs`, `doctor.rs`, `stats.rs`. `main.rs` keeps argument parsing and calls into it; every in-scope command builds `Style::detect(cli.color)` and prints the rendered lines. Every styled line resets before its newline.

**The `--color` flag.** A global `--color <auto|always|never>` (default `auto`, `ColorChoice` in `main.rs`, help text `When to colourise and glyph text output (default auto: only on a terminal that supports it).`). It never affects `--json`, which is never styled or wrapped.

**Capability rules as built** (`style::decide`, from injected `StyleInputs`):

- `--color=never` → `color = glyphs = markdown = false`.
- `--color=always` → `color = glyphs = true` (still subject to `ansi_supported` on Windows: when the console probe fails the plain form is used); `markdown = color && is_terminal`, so stored text is rendered only on a terminal, and `width` is still `Some(w)` only when stdout is a terminal, so a pipe is never wrapped.
- `auto` → `color = glyphs = (is_terminal && !no_color && !term_dumb && !clicolor_zero && ansi_supported) || (clicolor_force && !no_color && ansi_supported)`. `NO_COLOR` counts only when non-empty and **wins over `CLICOLOR_FORCE`** (bd lets `CLICOLOR_FORCE` win; rbd does not). `TERM=dumb` (case-insensitive) and `CLICOLOR=0` turn styling off; `CLICOLOR_FORCE` counts only when non-empty.
- `width = is_terminal.then_some(w)`: the width reported for stdout through `terminal_size`, falling back to 80 when unknown or zero, **no cap**; `None` when not a terminal. Wrapping and truncation depend on `is_terminal` alone, never on colour: a terminal with `NO_COLOR` set or `--color=never` still wraps; a pipe never does.
- `markdown = color && is_terminal` in every rule.
- `Style::detect` gathers the environment once, runs the console probe only when styling is still possible (never on the piped or `NO_COLOR` paths), and decides again with `ansi_supported = false` when the probe fails.

Terminal detection is `std::io::IsTerminal` on stdout; no crate.

**Windows console probe.** Off Windows `ansi_supported = true`. On Windows a `cfg(windows)` kernel32 shim (`GetStdHandle(STD_OUTPUT_HANDLE)`, `GetConsoleMode`, `SetConsoleMode`, declared locally with `#[link(name = "kernel32")] extern "system"`) asks the console whether it interprets ANSI sequences: mode already has `ENABLE_VIRTUAL_TERMINAL_PROCESSING` (`0x0004`) → supported; otherwise it tries `SetConsoleMode(mode | 0x0004)` and returns whether that succeeded. A failed `GetConsoleMode` (not a console handle) or a failed `SetConsoleMode` → `false` (the plain form). When the probe turned the flag on itself, a `ConsoleGuard` drop guard restores the original mode, so the console is left as found. No environment sniffing (`WT_SESSION`, `TERM_PROGRAM`, …). Glyphs are safe because Rust's Windows stdout writes a console handle through `WriteConsoleW` (UTF-16), independent of the code page.

**Palette and attributes** (`ansi::Role`, 24-bit SGR, one small writer, no crate): reset `\x1b[0m`, bold `\x1b[1m`, dim `\x1b[2m`, italic `\x1b[3m`; pass `#c2d94c`, warn `#ffb454`, fail `#f07178`, muted `#6c7680`, accent `#59c2ff`; priority P0 `#f07178` + bold, P1 `#ff8f40`, P2 `#e6b450`, P3 and P4 no colour. Dark-background values only; no light/dark detection.

**Glyph table and derived state** (`glyph.rs`):

| state | glyph | colour | plain word |
|---|---|---|---|
| `open` | ○ | none | `open` |
| `in_progress` | ◐ | warn | `in_progress` |
| `blocked` (stored) | ● | fail | `blocked` |
| `closed` | ✓ | pass | `closed` |
| `deferred` | ❄ | muted | `deferred` |
| gated (derived) | ⊘ | accent | `gated` |
| blocked (derived) | ● | fail | `blocked` |

Doctor marks: `✓` pass, `!` warn, `✗` fail; plain words `ok`, `warn`, `error`. Markdown bullet `•`.

The derived state of a digest needs no extra query: the stored status wins unless it is `open`; an `open` digest is `gated` when any id in `blocked_by` parses as `IdKind::Gate` through `rbd_core::parse_id`, else `blocked` when `blocked_by` is non-empty, else `open`. **Gated wins over blocked** when both are present. A wisp row carries no `blocked_by`, so it is its stored status. Where glyphs are on, the glyph carries the state; where they are off, the plain word does.

**Width, wrapping and truncation** (`width.rs`). Wrapping only when `Capabilities.width` is `Some(w)`: word boundaries, the block's indent counts toward `w`, a word longer than the remaining width gets its own line and is broken by whole characters, stored paragraph breaks are kept, and cell widths come from `unicode-width` so a wide CJK or emoji character counts 2 and is never split. ANSI CSI sequences are kept whole and count zero cells; when a styled span breaks across a line the line ends with `\x1b[0m` and the active codes reopen after the indent on the next line. Truncation (list rows only) ends the trimmed text with a single `…`.

**Markdown** (`markdown.rs`, terminal only, i.e. `Capabilities.markdown`): a column-0 `- ` or `* ` line becomes `• `; a column-0 `#`..`######` + space heading drops the hashes and prints bold; inline `` `x` `` prints `x` dimmed; `**x**` prints `x` bold and `*x*` / `_x_` print `x` italic, the marker only at a word boundary (`*x*`, not `foo_bar_baz`). Fenced blocks, tables, links, images, HTML and every other construct print as stored; an escaped marker line (ADR 0023's leading space) and any indented line are left alone. When `markdown` is false, stored text prints line by line, indented two spaces, with no transformation.

**Control characters.** `stored_for_output` drops ESC and every C0 control except newline and tab whenever the text can reach a terminal or a styled output (`caps.width.is_some() || caps.color`), so a stored string cannot inject styling or move the cursor; the plain piped path passes the stored bytes through unchanged. On a terminal with `NO_COLOR` or `--color=never` the controls are still dropped (it is a terminal); a `--color=always` pipe drops them too.

**Dates** (`date.rs`). On a terminal `show` prints `YYYY-MM-DD` (UTC) through `rbd_core::parse_rfc3339_millis`; comments print a relative age (`just now` under 60 s, `Nm ago`, `Nh ago`, `Nd ago`, then `YYYY-MM-DD` from 30 days). An unparseable stamp prints verbatim. Piped, every stamp is the stored string.

**`show` as built** (`show.rs`). Header `{marker} {id} · {title}   [P{priority} · {STATE}{ · GATED}{ · BLOCKED}]`: `{marker}` is the derived glyph and a space where glyphs are on and empty when piped; `{STATE}` is the stored status uppercased; an `open` issue gets ` · GATED` when held by a pending gate, else ` · BLOCKED` when `blocked_by` is non-empty, in both modes. The id is accent, the status word and priority in their colours. Two meta lines joined with ` · `, absent parts left out: `Created by:`, `Claimed by:`, `Assignee:`, `Type:` then `Created:`, `Claimed:`, `Updated:`, `Closed:` (dates as above). Then `Close reason: …` for a single-line reason, `External: …` when set. Sections in blank-line separated order: `DESCRIPTION` (always, `  (none)` muted when empty), `DESIGN`, `NOTES`, `ACCEPTANCE CRITERIA` (only when non-whitespace), `CLOSE REASON` (multi-line reasons only, after `ACCEPTANCE CRITERIA` before `LABELS`), `LABELS: <sorted labels joined with ", ">` (one line, only when set), `METADATA` (`  {key}: {value}` in key order, only when set), then edge sections in the order `BLOCKED BY`, `BLOCKS`, `WAITS FOR`, `WAITED ON BY`, `PARENT`, `CHILDREN`, `RELATED`, `DISCOVERED FROM`, `DISCOVERED`, `GATES`, `GATED BY`, then `COMMENTS` with `--comments`. Section headings are bold on a styled output and plain uppercase piped. Body text is indented two spaces in both modes and the indent counts toward the wrap width. `ON` is a comment attachment, kept in `FullIssue.edges.on` for the JSON but **never an edge section**, and its ids are not read for targets. Edge rows are `  {marker} {id} {title}`: the target's stored status glyph, or the stored status word when piped; a gate has no title and prints `⊘` while pending and `✓` once passed, with the plain words `pending`/`passed`; an id nobody finds prints `?` on a terminal and `missing` when piped.

**Edge-target summaries** (`rbd_core::target_summaries`, `TargetKind`, `TargetSummary` in `crates/rbd-core/src/issues.rs`). `show_issue` returns edge targets as ids only and its JSON must not change, so `show`'s text mode makes one batch read for the deduplicated, sorted ids the printed edge sections read (`text::show::referenced_ids`): one parameterized query over `Issue` and `Gate` (`UNION ALL`) returning id → (kind, state, title). It is called only from `cmd_show` when `--json` is absent, inside the same `with_store_read` as `show_issue`; never a query per row, and never from `--json`, MCP or any other command. `FullIssue` and `show`'s JSON are unchanged.

**Comments** (`comments.rs`). Terminal, per comment (a blank line between comments): `{author} · {relative date}` then the two-space indented, wrapped, light-markdown text. Piped: today's `print_comment` byte for byte — `{created_at} {author}: {first line}` then each line of the text indented two spaces with blank lines empty. `show --comments` prints them under a `COMMENTS` heading; `rbd comment list` prints them with no heading.

**`list`, `ready`, `blocked`** (`list.rs`). Terminal row `{glyph} {id} [P{priority}] [{type}] @{assignee} [{labels}] - {title}` (assignee and labels only when set, labels space-separated inside the brackets); closed rows are dimmed and muted as a whole line; trimming drops labels, then assignee, then ellipsis-truncates the title to the display width; id, priority and type are never dropped and the row overflows rather than hiding them. Piped row, glyphs off so the state is a word: `{id} {state} p{priority} {type} @{assignee} [{labels}] {title}`, keeping today's field order with `@assignee` / `[labels]` added and the derived state word. `blocked` appends ` ({kind}: {id}, …)` to the row in both modes, reserving the reasons' width so trimming still fits the terminal. `ready --mol` keeps its `molecule: {id} — {title} · {n}/{total} ready` header above the rows in both modes. No footer, summary or legend.

**`memories`** (`memories.rs`). Terminal: the key in bold on its own line, then the text wrapped and indented two spaces, one blank line between memories. Piped: today's `{key}: {first line of the text, at most 80 characters}`.

**`doctor`** (`doctor.rs`). Terminal: one line per check in report order, `{mark} {check}: {message}{fixed}` with `✓`/`!`/`✗` in pass/warn/fail colour and ` (fixed)` as today, then a blank line and the summary line `summary: {n} ok, {n} warn, {n} error, {n} fixed` unchanged (unstyled). Piped: exactly today's `{status} {check}: {message} (fixed)` lines and the summary line, with no blank line.

**`stats`** (`stats.rs`). Terminal: headed blocks `ISSUES`, `FRONTIER`, `BY TYPE`, `GATES`, `COMMENTS`, `MEMORIES`, `WISPS` separated by a blank line, headings bold uppercase; inside a block every label is followed by spaces to the widest label in that block plus two, with the value after; a block with one bare value (`COMMENTS`, `MEMORIES`) prints it indented two spaces; empty `by_type` prints the heading and `  (none)`; `BY TYPE` is ordered count-descending then by name. Piped: today's `key: value` lines unchanged, `by_type` in the map's key order (and `by_type:` alone when empty).

**Spec amendments made during implementation** (recorded here; the design doc predates them):

- `ON` is a comment attachment, never an edge section: `show` skips it and its ids are not read for targets.
- The piped comment form is today's `print_comment` byte for byte (first line repeated indented, blank lines empty).
- `stats` terminal `BY TYPE` is ordered count-descending then by name; the piped form keeps the map's key order.
- The control-character drop covers **every** stored string on the styled path — title, status word, actors, type, assignee, close reason, external, labels, metadata, stamps, edge-target titles, comment author, memory keys and texts, doctor messages, list fields — through `stored_for_output`; the piped path passes stored bytes through unchanged.

**Builder calls (§9 of the design) as built:** wrap width uncapped; bd's dark palette with no light/dark detection; gated wins over blocked; ESC/C0 dropped only on the styled path and covering all stored strings; one batch read for edge targets; multi-line close reason → `CLOSE REASON` after `ACCEPTANCE CRITERIA` before `LABELS`; empty `by_type` shows `(none)` and the doctor summary line stays as today; piped `stats`/`doctor`/`memories`/comments keep today's exact lines and piped `list`/`ready`/`blocked` keep today's field order with `@assignee`/`[labels]` and the derived state word; piped `show` uses the new layout with full timestamps; a terminal with `NO_COLOR` or `--color=never` still wraps; the `show` header spells the stored status with ` · GATED`/` · BLOCKED` and a derived glyph, and edge rows show the target's stored status and spell a pending gate `pending`; body text is indented two spaces in both modes. All match the design doc.

**Dependencies.** Two new pure-Rust crates, both `MIT OR Apache-2.0`, added to the workspace and to `rbd-cli`:

- `unicode-width` (0.2, resolved 0.2.3) — display width of stored text and row fields, so wrapping and truncation count cells and never split a wide CJK or emoji character.
- `terminal_size` (0.4, resolved 0.4.4) — stdout width on Unix and Windows.

No crate for colour (a few SGR constants), terminal detection (`std::io::IsTerminal`), dates in core (`parse_rfc3339_millis` plus a `YYYY-MM-DD` formatter) or the Windows console probe (kernel32 FFI). `Cargo.lock` is committed; `crates/rbd-core/tests/no_c_dependency.rs` stays green; `THIRDPARTY-NOTICES.md` lists both crates (`mise run notices`, pinned by `crates/rbd-dist/tests/notices.rs`).

## Evidence

- Renderer unit tests (77 `#[test]` functions in `crates/rbd-cli/src/text/`): the capability decision table in `style.rs` (every combination of `is_terminal`, `--color`, `NO_COLOR=""` vs `NO_COLOR=1`, `TERM=dumb`, `CLICOLOR=0`, `CLICOLOR_FORCE`, `ansi_supported=false`, `--color=always` on a pipe giving colour and glyphs with `width = None` and `markdown = false`, `NO_COLOR` or `--color=never` on a terminal keeping `width = Some(w)` while clearing colour/glyphs/markdown, and `NO_COLOR` beating `CLICOLOR_FORCE`); the glyph table and derived-state rules in `glyph.rs`; the SGR codes and priority roles in `ansi.rs`; wrapping, wide characters, long words, indentation, paragraph breaks, SGR close/reopen across a break and truncation in `width.rs`; the markdown subset and `stored_for_output` in `markdown.rs`; the date thresholds and verbatim fallback in `date.rs`; row layouts, trimming order, closed dimming and blocked reasons in `list.rs`; the `show` layout, sections, edge rows, close-reason placement, comments, ON exclusion and control stripping in `show.rs`; the piped and terminal comment forms in `comments.rs`; terminal and piped forms in `memories.rs`, `doctor.rs` and `stats.rs`; `cli_tests::color_flag_parses_the_three_choices` in `main.rs`.
- `crates/rbd-core/tests/target_summaries.rs` (`reads_issue_and_gate_targets_in_one_call`): issues and gates returned together in one call, unknown ids left out, empty input no query.
- Plain-text snapshots in `crates/rbd-cli/tests/text_snapshots.rs`, produced through the built binary with stdout piped, `NO_COLOR`/`CLICOLOR*`/`TERM` removed and run-specific strings normalised (`<STORE>`, `<A>`…`<MOL>`, `@created_at@`): `tests/golden/text/show.txt`, `show_comments.txt`, `show_styled.txt`, `show_gate.txt`, `comment_list.txt`, `list.txt`, `list_styled.txt`, `ready.txt`, `ready_mol.txt`, `blocked.txt`, `memories.txt`, `doctor.txt`, `stats.txt`. `show_styled.txt` and `list_styled.txt` are `--color=always` on a pipe, so they pin the glyphs and SGR bytes (wrapping and markdown are covered by unit tests, since a test cannot make stdout a terminal). Regenerate with `RBD_BLESS_GOLDEN=1 cargo test -p rbd-cli --test text_snapshots` and review the diff.
- Existing text-output assertions that changed (owner's ruling: deliberate, listed here):

| Test file | Test | Assertion changed |
|---|---|---|
| `crates/rbd-cli/tests/comments.rs` | `show_carries_comments_only_with_the_flag_and_counts_them` | `show --comments` text now expects the `COMMENTS` heading line before the comment blocks (`\nCOMMENTS\n{created_at} ada: first comment…`). |
| `crates/rbd-cli/tests/deps.rs` | `ready_and_blocked_text_and_json` | Piped `blocked` text spells the derived state: `{b} blocked p2 task Beta (blocker: {a})` (was `open`). |
| `crates/rbd-cli/tests/mol_ready.rs` | `mol_text_prints_a_header_then_the_ready_steps` | Piped `ready --mol` rows now carry the `step:<key>` label: `{root}.1 open p2 task [step:a] A` (was `{root}.1 open p2 task A`). |

- Text-output assertions that did **not** change: `stats.rs`'s `EXPECTED_TEXT` (the piped stats lines), `doctor.rs`'s check-line assertions (including the `summary: 15 ok, 0 warn, 0 error, 0 fixed` line), the piped `stale` text in `stale.rs`, `scenarios.rs`'s `where` lines, `memories.rs`'s piped `memories` lines, and `comments.rs`'s piped `comment list` block. `issues.rs` has no text-mode `show` assertion (its `## design`/`## acceptance`/`## notes` literals are note-file bytes), and `listing.rs` asserts JSON only.
- Commands run for this change: `mise run lint`, `cargo nextest run -p rbd-dist` (the notices check), `cargo nextest run -p rbd-cli --test text_snapshots`, `cargo nextest run -p rbd-cli --bin rbd text::` (77 unit tests) and `cargo nextest run -p rbd-core --test target_summaries`; all green, and no existing test changed. The Windows shim has no standalone unit test; it is compiled by the Windows lint and test CI jobs.

## Consequences

- Later commands (`mol show`, `mol current`, `mol ready`, `gate list`, `wisp *`, `prime`, `dep list`, `stale`, `lint`, `sync`, `convert-from-bd`, `export`, `doctor conflicts`) keep today's text this pass and can move onto `crates/rbd-cli/src/text/` without redesign: they build `Style::detect(cli.color)` and render through the same modules. `where` and `init` stay as ADR 0004 pins them.
- Two new dependencies (`unicode-width 0.2`, `terminal_size 0.4`, both MIT OR Apache-2.0) enter the binary and `THIRDPARTY-NOTICES.md`; the no-C-dependency test guards the pin.
- Three existing text assertions changed deliberately (above); everything piped from the eight commands except `show` and `show --comments` is byte-compatible with before, and every datum a text form printed before is still printed in every mode.
- The styled path strips ESC and other C0 controls (except newline and tab) from stored strings, so a stored body or title cannot inject styling or move the cursor; the piped path is byte-for-byte stored text. The `target_summaries` read is an additive read-only core function; `show`'s JSON, `FullIssue`, the MCP server and all exit codes are unchanged.
- Known limits accepted with the design: dark palette only (no light/dark detection), no wrap-width cap, no pager, no tables or code highlighting or hyperlinks, and no Windows probe unit test.
- Documentation: this ADR; the text forms in `implementation-spec.md` (section 5) and `remaining-commands.md` (comments, memories, stats, doctor); `README.md` (`--color` and the global flags); `AGENTS.md` (the renderer module and the two crates). Tests: the renderer unit tests, the 13 snapshots under `tests/golden/text/` and `crates/rbd-core/tests/target_summaries.rs`.
