//! ADR 0023: body text carrying a section-marker heading is escaped with one
//! leading space on write. The escape table.

use rbd_core::escape_body_text;

/// The escape table: every line that relate reads as a body-section marker
/// gets one leading space, and nothing else changes. The rows after the
/// markers are the ones that must stay untouched: `## notebook` (the word is a
/// boundary), `### Acceptance` (not the exact ATX prefix), `##  notes` (empty
/// marker), `##acceptance` and `##\tnotes` (the prefix must be exactly `## `,
/// two chars and a space), ` ## notes` (already indented, so idempotent) and
/// `text ## notes` (not at the line start).
///
/// The last four rows pin relate's identity fold exactly: lowercase then NFC
/// compose. `## de\u{0301}sign` composes to `désign`, not `design`; `\u{0130}`
/// lowercases to `i` plus a combining dot above, which composes to nothing
/// precomposed, so `## DES\u{0130}GN` is not `design`; `\u{017F}` (long s)
/// stays itself, so `## note\u{017F}` is not `notes`; and a tab after the word
/// still ends it (relate splits the first word on `char::is_whitespace`).
const TABLE: &[(&str, &str)] = &[
    ("## Acceptance criteria", " ## Acceptance criteria"),
    ("## Acceptance", " ## Acceptance"),
    ("## acceptance", " ## acceptance"),
    ("## NOTES", " ## NOTES"),
    ("## Notes on the design", " ## Notes on the design"),
    ("## notes   ", " ## notes   "),
    ("## notes\tfoo", " ## notes\tfoo"),
    ("## notes\u{00A0}foo", " ## notes\u{00A0}foo"),
    ("## notes\u{3000}foo", " ## notes\u{3000}foo"),
    ("## description", " ## description"),
    ("## design", " ## design"),
    (
        "## Acceptance criteria\nbody",
        " ## Acceptance criteria\nbody",
    ),
    ("a\r\n## notes\r\nb", "a\r\n ## notes\r\nb"),
    ("## notes\r\n", " ## notes\r\n"),
    ("## notebook", "## notebook"),
    ("### Acceptance", "### Acceptance"),
    ("##  notes", "##  notes"),
    ("##acceptance", "##acceptance"),
    (" ## notes", " ## notes"),
    ("text ## notes", "text ## notes"),
    ("## de\u{0301}sign", "## de\u{0301}sign"),
    ("## DES\u{0130}GN", "## DES\u{0130}GN"),
    ("## note\u{017F}", "## note\u{017F}"),
    ("##\tnotes", "##\tnotes"),
    ("", ""),
];

#[test]
fn escape_table() {
    for (input, want) in TABLE {
        let got = escape_body_text(input);
        assert_eq!(got, *want, "input {input:?}");
        assert_eq!(escape_body_text(&got), got, "idempotent for {input:?}");
    }
}
