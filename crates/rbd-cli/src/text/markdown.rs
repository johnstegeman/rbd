//! Light markdown rendering and control-character stripping (§1.6 of the
//! text-output design).
//!
//! Only the terminal path renders markdown, and only markers at column 0 (or
//! at a word boundary, for the inline ones) are transformed; everything else
//! prints as stored.

use super::ansi::{paint, Role};
use super::style::Capabilities;

/// The logical lines of stored text. With `markdown: false` the stored text is
/// returned verbatim; with `markdown: true` the §1.6 subset is applied:
/// column-0 `- ` / `* ` bullets become `• `, column-0 `#`..`######` headings
/// drop the hashes and print bold, `` `x` `` prints dimmed, and `**x**` /
/// `*x*` / `_x_` print bold / italic at word boundaries only. Fenced blocks,
/// indented lines and escaped markers stay as stored. Styled spans carry SGR
/// when `color`.
pub fn render(text: &str, markdown: bool, color: bool) -> Vec<String> {
    if !markdown {
        return text.lines().map(str::to_string).collect();
    }
    let mut lines = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.starts_with("```") {
            fenced = !fenced;
            lines.push(line.to_string());
        } else if fenced {
            lines.push(line.to_string());
        } else if let Some(rest) = heading(line) {
            lines.push(paint(color, Role::Bold, &inline(rest, color)));
        } else if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            lines.push(format!("• {}", inline(rest, color)));
        } else {
            lines.push(inline(line, color));
        }
    }
    lines
}

/// Drop ESC and every C0 control except newline and tab, so stored text cannot
/// inject styling or move the cursor on a terminal.
pub fn strip_controls(text: &str) -> String {
    text.chars()
        .filter(|&c| !(c.is_control() && c != '\n' && c != '\t'))
        .collect()
}
/// The stored text as a renderer prints it: dropped of ESC and other C0
/// controls when it can reach a terminal or a styled output (§1.6), and the
/// stored bytes untouched on the plain piped path. A terminal is
/// `caps.width.is_some()` (§1.1 rule 4), so a `NO_COLOR` terminal still has
/// the controls dropped and a pipe never does.
pub fn stored_for_output(text: &str, caps: &Capabilities) -> String {
    if caps.width.is_some() || caps.color {
        strip_controls(text)
    } else {
        text.to_string()
    }
}
/// The remainder of a column-0 `#`..`######` + space heading line.
fn heading(line: &str) -> Option<&str> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        Some(&line[hashes + 1..])
    } else {
        None
    }
}

/// Render the inline constructs of one line: `` `x` `` dimmed, `**x**` bold,
/// `*x*` and `_x_` italic when their markers sit at a word boundary.
fn inline(text: &str, color: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '`' {
            if let Some(end) = (i + 1..chars.len()).find(|&j| chars[j] == '`') {
                let inner: String = chars[i + 1..end].iter().collect();
                out.push_str(&paint(color, Role::Dim, &inner));
                i = end + 1;
                continue;
            }
        }
        if let Some((inner, next, role)) = styled_span(&chars, i) {
            out.push_str(&paint(color, role, &inner));
            i = next;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// A word-boundary marker starting at `i`: `**x**` (bold) or `*x*` / `_x_`
/// (italic). Returns the inner text, the index just past the closing marker
/// and the role.
fn styled_span(chars: &[char], i: usize) -> Option<(String, usize, Role)> {
    let marker = chars[i];
    if marker != '*' && marker != '_' {
        return None;
    }
    if !at_word_boundary_before(chars, i) {
        return None;
    }
    if marker == '*' && chars.get(i + 1) == Some(&'*') {
        let mut j = i + 2;
        while j + 1 < chars.len() {
            if chars[j] == '*' && chars[j + 1] == '*' && at_word_boundary_after(chars, j + 2) {
                if j == i + 2 {
                    return None;
                }
                let inner: String = chars[i + 2..j].iter().collect();
                return Some((inner, j + 2, Role::Bold));
            }
            j += 1;
        }
        return None;
    }
    let j = (i + 1..chars.len()).find(|&j| chars[j] == marker)?;
    if j == i + 1 || !at_word_boundary_after(chars, j + 1) {
        return None;
    }
    let inner: String = chars[i + 1..j].iter().collect();
    Some((inner, j + 1, Role::Italic))
}

/// At the start of the line or after a non-alphanumeric character.
fn at_word_boundary_before(chars: &[char], i: usize) -> bool {
    i == 0 || !chars[i - 1].is_alphanumeric()
}

/// At the end of the line or before a non-alphanumeric character.
fn at_word_boundary_after(chars: &[char], i: usize) -> bool {
    i >= chars.len() || !chars[i].is_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piped_text_is_verbatim() {
        assert_eq!(render("- a\n# h\n`x`", false, false), ["- a", "# h", "`x`"]);
        assert_eq!(render(" - escaped", false, true), [" - escaped"]);
    }
    #[test]
    fn bullets_and_headings_at_column_zero() {
        assert_eq!(render("- a\n* b", true, false), ["• a", "• b"]);
        assert_eq!(render("## Title", true, false), ["Title"]);
        assert_eq!(render("## Title", true, true), ["\x1b[1mTitle\x1b[0m"]);
        assert_eq!(
            render(" - not a bullet\n  - nor this", true, false),
            [" - not a bullet", "  - nor this"]
        );
    }
    #[test]
    fn inline_code_bold_and_italic() {
        assert_eq!(render("run `cargo` now", true, false), ["run cargo now"]);
        assert_eq!(
            render("run `cargo` now", true, true),
            ["run \x1b[2mcargo\x1b[0m now"]
        );
        assert_eq!(
            render("**b** and *i* and _j_", true, false),
            ["b and i and j"]
        );
        assert_eq!(render("foo_bar_baz", true, true), ["foo_bar_baz"]);
        assert_eq!(render("**b**", true, true), ["\x1b[1mb\x1b[0m"]);
        assert_eq!(render("*i*", true, true), ["\x1b[3mi\x1b[0m"]);
    }
    #[test]
    fn fenced_blocks_are_untouched() {
        let body = "```\n- not a bullet\n# not a heading\n```";
        assert_eq!(
            render(body, true, true),
            ["```", "- not a bullet", "# not a heading", "```"]
        );
    }
    #[test]
    fn control_characters_are_stripped() {
        assert_eq!(strip_controls("a\x1b[31mb\x07c\td\ne"), "a[31mbc\td\ne");
    }

    #[test]
    fn stored_for_output_drops_controls_only_where_they_could_reach_a_terminal() {
        let piped = Capabilities {
            color: false,
            glyphs: false,
            width: None,
            markdown: false,
        };
        let terminal = Capabilities {
            color: false,
            glyphs: false,
            width: Some(80),
            markdown: false,
        };
        let forced = Capabilities {
            color: true,
            glyphs: true,
            width: None,
            markdown: false,
        };
        assert_eq!(stored_for_output("a\x1b[31mb", &piped), "a\x1b[31mb");
        assert_eq!(stored_for_output("a\x1b[31mb", &terminal), "a[31mb");
        assert_eq!(stored_for_output("a\x1b[31mb", &forced), "a[31mb");
    }
}
