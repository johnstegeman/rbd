//! Escaping body-section marker lines before a write (ADR 0023).
//!
//! relate's markdown codec stores a note's body in its four body properties
//! (`crate::store::BODY_PROPERTY_NAMES`): `description` renders bare and each
//! later one under a `## <name>` heading. A value that itself carries such a
//! heading line for any of the four names is refused when the note is written
//! (another property's section would silently absorb the text, or a duplicate
//! section fails the open), which makes ordinary user text — a description
//! starting with `## Acceptance criteria` — fail to save.
//!
//! The writer therefore prefixes every marker line with one space before the
//! write; the codec reads the indented line as prose, the text is kept and
//! still renders as the same markdown heading. The escape is one-way (no
//! reader undoes it) and idempotent (a line that already has a leading space
//! is not a marker). [`escape_body_text`] is the single function every write
//! of a body property goes through; there is no second marker predicate.

use unicode_normalization::UnicodeNormalization;

use crate::store::BODY_PROPERTY_NAMES;

/// Prefix every marker line of `text` with one space, returning the new text.
///
/// Every other byte is kept as it is, `\r\n` line endings included, and a
/// text with no trailing newline keeps it missing: the walk is
/// `split_inclusive('\n')`, so each line carries its own ending. Idempotent:
/// an escaped line starts with a space and is no longer a marker.
///
/// ADR 0023: the recognition is relate-markdown 1.7.0's
/// `src/body.rs::marker_heading` exactly — see [`is_marker_line`].
pub fn escape_body_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if is_marker_line(line) {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

/// True when `line` is a heading relate's markdown codec reads as a
/// body-section boundary for one of the four body property names.
///
/// The predicate is relate 1.7.0's `marker_heading` line for line, because
/// that check is private: after `trim_end` the line must start with the exact
/// prefix `## ` (no leading indent, a tab is not the space), the marker word
/// is the text up to the first `char::is_whitespace` (so a tab, NBSP or
/// U+3000 after the word still ends it), and the word is compared through the
/// vault's identity fold — Unicode lowercase, then NFC compose — with each
/// body property name. The word is a boundary: `## notebook` never matches
/// `notes`, `##  notes` has an empty marker, and `## DESİGN` folds to `i` plus
/// a combining dot above rather than `design`.
fn is_marker_line(line: &str) -> bool {
    let Some(heading) = line.trim_end().strip_prefix("## ") else {
        return false;
    };
    let marker = heading
        .split_once(char::is_whitespace)
        .map_or(heading, |(m, _)| m);
    let folded: String = marker.to_lowercase().nfc().collect();
    BODY_PROPERTY_NAMES.iter().any(|name| *name == folded)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The predicate table, kept beside the predicate it pins: every row is a
    /// line relate 1.7.0's markdown codec reads as a body-section boundary or
    /// does not. `tests/body_markers.rs` then proves the same rows against a
    /// real store.
    #[test]
    fn marker_line_recognition_matches_the_codec() {
        for line in [
            "## Acceptance criteria",
            "## Acceptance",
            "## acceptance",
            "## NOTES",
            "## Notes Title of the notes",
            "## notes   ",
            "## description",
            "## design",
        ] {
            assert!(is_marker_line(line), "{line:?} should be a marker line");
        }
        for line in [
            "### Acceptance",
            "## notebook",
            " ## acceptance",
            "##acceptance",
            "##  notes",
            "##",
            "## ",
            "text ## notes",
            // The four fold/prefix rows `tests/body_markers.rs` pins too: the
            // identity fold is lowercase then NFC compose, so a combining
            // acute, a dotted capital I and a long s never fold to a name, and
            // the prefix must be exactly `## ` (a tab is not the space).
            "## de\u{0301}sign",
            "## DES\u{0130}GN",
            "## note\u{017F}",
            "##\tnotes",
        ] {
            assert!(
                !is_marker_line(line),
                "{line:?} should not be a marker line"
            );
        }
        // The predicate is `trim_end`-based, as the codec's is: a line read
        // with its newline still attached is the same marker.
        assert!(is_marker_line("## notes\n"));
        assert!(is_marker_line("## notes\r\n"));
    }
}
