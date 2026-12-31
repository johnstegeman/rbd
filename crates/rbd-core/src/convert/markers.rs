//! Neutralising body-section marker lines in converted text (design spec
//! section "Body-section marker lines"; `docs/design/convert-from-bd.md`
//! section 4).
//!
//! relate's markdown codec stores a note's body in its four body properties
//! (`crate::store::BODY_PROPERTY_NAMES`): `description` renders bare and each later
//! one under a `## <name>` heading. A value carrying such a heading line for
//! any of the four names is refused when the note is written (another
//! property's section would silently absorb the text; a duplicate section
//! fails the open), so a bd body text with one cannot be written as it stands.
//! The conversion therefore prefixes every such line with one space, which the
//! codec reads as prose; the text is otherwise kept byte for byte.

use crate::store::BODY_PROPERTY_NAMES;

/// True when `line` is a marker heading the markdown codec recognizes as a
/// body-section boundary for one of the four body property names.
///
/// The predicate is the codec's own recognition (`relate-markdown`'s
/// `marker_heading`): after `trim_end` the line starts with the exact prefix
/// `## ` (no leading indent), and the text up to the first whitespace (or the
/// whole rest) is the marker, compared case-insensitively with each body
/// property name. `## Acceptance criteria` matches `acceptance` and the
/// trailing words stay; `## NOTES` matches `notes`; `### Acceptance`,
/// `## notebook` and `##  notes` (empty marker) do not.
pub fn is_marker_line(line: &str) -> bool {
    let Some(heading) = line.trim_end().strip_prefix("## ") else {
        return false;
    };
    let marker = match heading.split_once(char::is_whitespace) {
        Some((marker, _)) => marker,
        None => heading,
    };
    let marker = marker.to_lowercase();
    BODY_PROPERTY_NAMES.iter().any(|name| *name == marker)
}

/// Prefix every marker line of `text` with one space, returning the new text
/// and how many lines were changed. Every other byte is kept as it is,
/// including `\r\n` line endings; the split is `split_inclusive('\n')`, so a
/// trailing newline ends the last line and does not start an empty one.
pub fn escape_marker_lines(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut escaped = 0;
    for line in text.split_inclusive('\n') {
        if is_marker_line(line) {
            out.push(' ');
            escaped += 1;
        }
        out.push_str(line);
    }
    (out, escaped)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn escape_marker_lines_adds_one_space_and_counts() {
        let text = "body\n## Acceptance criteria\nmore\n## NOTES\n";
        let (out, n) = escape_marker_lines(text);
        assert_eq!(out, "body\n ## Acceptance criteria\nmore\n ## NOTES\n");
        assert_eq!(n, 2);
        let (same, zero) = escape_marker_lines("plain body\r\n## notebook\r\n");
        assert_eq!(same, "plain body\r\n## notebook\r\n");
        assert_eq!(zero, 0);
        // A matching line keeps its `\r\n` ending, and a text that is one
        // marker line alone (no trailing newline) is escaped too.
        assert_eq!(
            escape_marker_lines("a\r\n## notes\r\nb"),
            ("a\r\n ## notes\r\nb".to_string(), 1)
        );
        assert_eq!(
            escape_marker_lines("## NOTES "),
            (" ## NOTES ".to_string(), 1)
        );
        assert_eq!(escape_marker_lines(""), (String::new(), 0));
    }
}
