//! Width, wrapping and truncation (§1.5 of the text-output design).
//!
//! Cell widths come from `unicode-width`, so a CJK or emoji character counts
//! two columns and is never split. ANSI CSI sequences stay whole and count
//! zero columns, so styled text can be measured and wrapped as if it were
//! plain.

use unicode_width::UnicodeWidthChar;

/// One display unit of a string: either a whole ANSI CSI sequence, or a single
/// `char` with its Unicode display width.
struct Unit<'a> {
    text: &'a str,
    width: usize,
}

/// Split `text` into display units, keeping each ANSI CSI sequence whole.
fn units(text: &str) -> Vec<Unit<'_>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'[') {
            // A CSI sequence runs from `ESC [` to the first final byte in
            // 0x40..=0x7E; an unterminated one is not treated as a sequence.
            let mut j = i + 2;
            while j < bytes.len() && !(0x40..=0x7e).contains(&bytes[j]) {
                j += 1;
            }
            if j < bytes.len() {
                j += 1;
                out.push(Unit {
                    text: &text[i..j],
                    width: 0,
                });
                i = j;
                continue;
            }
        }
        let ch = text[i..].chars().next().expect("index lands on a char");
        let len = ch.len_utf8();
        out.push(Unit {
            text: &text[i..i + len],
            width: UnicodeWidthChar::width(ch).unwrap_or(0),
        });
        i += len;
    }
    out
}

/// The display width of `text` in terminal cells; ANSI CSI sequences count zero.
pub fn display_width(text: &str) -> usize {
    units(text).iter().map(|unit| unit.width).sum()
}

/// Wrap `text` to `width` display cells, indenting every non-empty line with
/// `indent` spaces (the indent counts toward `width`).
///
/// A source line's own leading spaces are kept, and every continuation of that
/// line is indented to them, so an indented line stays where it was put
/// (`indent + lead` spaces, which count toward the width too). Lines inside a
/// fenced block — the lines from one that starts with three backticks up to and
/// including the closing one — are never re-flowed: their runs of spaces stay
/// as stored, and a fenced line wider than the available width is broken by
/// whole characters rather than by words, its continuations keeping the block
/// indent and the line's own leading spaces. Elsewhere lines break at spaces,
/// runs of spaces collapse to one, a blank source line stays a blank line, and
/// a word wider than the block gets a line of its own and is broken by whole
/// characters.
/// ANSI SGR sequences count zero cells: a break inside a styled span closes it
/// with `\x1b[0m` at the end of that line and reopens the active codes (in
/// order, after the indent) at the start of the next one, so styling never
/// bleeds across the newline (§1.3).
pub fn wrap(text: &str, width: usize, indent: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let pad = " ".repeat(indent);
    let mut out: Vec<String> = Vec::new();
    // The SGR sequences open at the cursor, in the order they were opened.
    let mut active: Vec<String> = Vec::new();
    // Whether the cursor is inside a fenced block (§1.6: left as stored).
    let mut fenced = false;
    for line in text.split('\n') {
        if line.starts_with("```") {
            fenced = !fenced;
        }
        let line_units = units(line);
        // The line's own leading spaces: kept, counted, and the prefix of every
        // line this source line produces.
        let lead = line_units
            .iter()
            .take_while(|unit| unit.text == " ")
            .count();
        if lead == line_units.len() {
            // A blank line, or a line of spaces only.
            out.push(String::new());
            continue;
        }
        let content = &line_units[lead..];
        let prefix = format!("{pad}{}", " ".repeat(lead));
        let avail = width.saturating_sub(indent + lead).max(1);
        if fenced {
            // As stored: no re-flow, no collapsing runs of spaces; a line that
            // does not fit is broken by whole characters.
            let mut current = active.concat();
            let mut current_width = 0usize;
            let mut any = false;
            for unit in content {
                if any && current_width + unit.width > avail {
                    finish_line(&mut out, &prefix, std::mem::take(&mut current), &active);
                    current = active.concat();
                    current_width = 0;
                }
                append_unit(&mut current, &mut active, unit);
                current_width += unit.width;
                any = true;
            }
            finish_line(&mut out, &prefix, current, &active);
            continue;
        }
        // Word boundaries: the runs of non-space units.
        let mut words: Vec<(usize, usize)> = Vec::new();
        let mut start: Option<usize> = None;
        for (i, unit) in content.iter().enumerate() {
            if unit.text == " " {
                if let Some(s) = start.take() {
                    words.push((s, i));
                }
            } else if start.is_none() {
                start = Some(i);
            }
        }
        if let Some(s) = start {
            words.push((s, content.len()));
        }
        // `current` is the line being built, and `has_word` says whether a
        // word has landed on it yet (`current` may hold reopened codes only).
        let mut current = active.concat();
        let mut current_width = 0usize;
        let mut has_word = false;
        for &(s, e) in &words {
            let word = &content[s..e];
            let word_width: usize = word.iter().map(|unit| unit.width).sum();
            if has_word && current_width + 1 + word_width <= avail {
                current.push(' ');
                append_units(&mut current, &mut active, word);
                current_width += 1 + word_width;
                continue;
            }
            if has_word {
                finish_line(&mut out, &prefix, std::mem::take(&mut current), &active);
                current = active.concat();
            }
            if word_width <= avail {
                append_units(&mut current, &mut active, word);
                current_width = word_width;
                has_word = true;
            } else {
                // A word wider than the block: break it at `avail` cells, whole
                // characters only, closing and reopening any active style.
                let mut chunk = std::mem::take(&mut current);
                let mut chunk_width = 0usize;
                for unit in word {
                    if chunk_width + unit.width > avail && chunk_width > 0 {
                        finish_line(&mut out, &prefix, std::mem::take(&mut chunk), &active);
                        chunk = active.concat();
                        chunk_width = 0;
                    }
                    append_unit(&mut chunk, &mut active, unit);
                    chunk_width += unit.width;
                }
                current = chunk;
                current_width = chunk_width;
                has_word = true;
            }
        }
        if has_word {
            finish_line(&mut out, &prefix, current, &active);
        }
    }
    out
}

/// Close `content` into an output line: reset first when a style is still open,
/// so nothing leaks across the newline (§1.3).
fn finish_line(out: &mut Vec<String>, pad: &str, mut content: String, active: &[String]) {
    if !active.is_empty() {
        content.push_str("\x1b[0m");
    }
    out.push(format!("{pad}{content}"));
}

/// Append one unit to the line being built, tracking the SGR state after it.
fn append_unit(content: &mut String, active: &mut Vec<String>, unit: &Unit<'_>) {
    content.push_str(unit.text);
    if unit.text.starts_with('\x1b') {
        track_sgr(active, unit.text);
    }
}

/// Append a run of units to the line being built, tracking the SGR state.
fn append_units(content: &mut String, active: &mut Vec<String>, units: &[Unit<'_>]) {
    for unit in units {
        append_unit(content, active, unit);
    }
}

/// Update the active SGR sequences for one escape sequence.
///
/// A true reset (`ESC [ m`, or a parameter list that is all empty/`0`) clears
/// them; a compound sequence that starts with `0` (`0;1;...`) clears them and
/// makes the remaining parameters the new active code; any other SGR sequence
/// is added as is. A `0` inside a payload (`38;2;0;128;255`) is not a reset,
/// and non-SGR sequences are ignored.
fn track_sgr(active: &mut Vec<String>, sequence: &str) {
    let Some(params) = sequence
        .strip_prefix("\x1b[")
        .and_then(|s| s.strip_suffix('m'))
    else {
        return;
    };
    if params.is_empty() {
        active.clear();
        return;
    }
    let parts: Vec<&str> = params.split(';').collect();
    let is_zero = |part: &&str| part.is_empty() || *part == "0";
    if parts.iter().all(is_zero) {
        active.clear();
        return;
    }
    if is_zero(&parts[0]) {
        active.clear();
        active.push(format!("\x1b[{}m", parts[1..].join(";")));
        return;
    }
    active.push(sequence.to_string());
}

/// Cut `text` to at most `width` display cells, ending it with `…`; text that
/// already fits comes back unchanged.
///
/// Precondition: `text` is plain. The `…` is appended without closing an open
/// SGR span, so a styled string would leave its colour running past the
/// ellipsis; callers truncate the plain text first and style afterwards (as
/// `list.rs` does through its pieces).
pub fn truncate(text: &str, width: usize) -> String {
    if display_width(text) <= width {
        return text.to_string();
    }
    let budget = width.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0usize;
    for unit in units(text) {
        if used + unit.width > budget {
            break;
        }
        out.push_str(unit.text);
        used += unit.width;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_width_counts_cells() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("日本語"), 6);
        assert_eq!(display_width("\x1b[1mab\x1b[0m"), 2);
    }

    #[test]
    fn wrap_breaks_at_words_at_the_width_including_indent() {
        assert_eq!(wrap("one two three", 7, 0), ["one two", "three"]);
        assert_eq!(wrap("one two three", 9, 2), ["  one two", "  three"]);
    }

    #[test]
    fn wrap_keeps_paragraphs_and_breaks_long_words() {
        assert_eq!(wrap("a\n\nb", 80, 2), ["  a", "", "  b"]);
        assert_eq!(wrap("abcdefghij", 4, 0), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 80, 2), Vec::<String>::new());
    }

    #[test]
    fn wrap_keeps_a_lines_leading_indentation() {
        // The leading spaces stay, and the continuation aligns to them.
        assert_eq!(wrap("  - child one two", 12, 0), ["  - child", "  one two"]);
        // On top of the block indent, which still counts toward the width.
        assert_eq!(
            wrap("  - child one two", 14, 2),
            ["    - child", "    one two"]
        );
        // Runs of spaces in prose still collapse to one.
        assert_eq!(wrap("one    two", 80, 0), ["one two"]);
        // A line of spaces only is still a blank line.
        assert_eq!(wrap("   ", 80, 2), [""]);
    }

    #[test]
    fn wrap_leaves_a_fenced_block_as_stored() {
        let body = "before\n```\n    let x  =  1;\n```\nafter";
        assert_eq!(
            wrap(body, 80, 2),
            [
                "  before",
                "  ```",
                "      let x  =  1;",
                "  ```",
                "  after",
            ]
        );
    }

    #[test]
    fn wrap_hard_breaks_a_long_fenced_line_by_whole_characters() {
        // Indent 2 + lead 4 leaves 2 cells of a width-8 block: the code line is
        // broken by characters, and every continuation keeps both indents.
        assert_eq!(
            wrap("```\n    abcdefghij\n```", 8, 2),
            ["  ```", "      ab", "      cd", "      ef", "      gh", "      ij", "  ```",]
        );
        // Wide characters are not split by the hard break either: at width 6
        // the 4 remaining cells hold two of them.
        assert_eq!(
            wrap("```\n日本語\n```", 6, 2),
            ["  ```", "  日本", "  語", "  ```"]
        );
    }

    #[test]
    fn wrap_never_splits_a_wide_char() {
        assert_eq!(wrap("日本語", 4, 0), ["日本", "語"]);
    }

    #[test]
    fn wrap_keeps_escape_sequences_whole_and_uncounted() {
        let styled = "\x1b[1mone\x1b[0m two";
        assert_eq!(wrap(styled, 7, 0), ["\x1b[1mone\x1b[0m two"]);
    }

    #[test]
    fn wrap_closes_and_reopens_sgr_when_a_styled_span_breaks() {
        // A bold span longer than the width: each line ends with its own reset
        // and each continuation opens bold again.
        assert_eq!(
            wrap("\x1b[1mone two\x1b[0m", 5, 0),
            ["\x1b[1mone\x1b[0m", "\x1b[1mtwo\x1b[0m"]
        );
        // With an indent the reopened codes follow the pad.
        assert_eq!(
            wrap("\x1b[1mone two\x1b[0m", 5, 2),
            ["  \x1b[1mone\x1b[0m", "  \x1b[1mtwo\x1b[0m"]
        );
        // Two active codes are re-emitted in the order they were opened.
        assert_eq!(
            wrap("\x1b[1m\x1b[38;2;89;194;255mone two\x1b[0m", 5, 0),
            [
                "\x1b[1m\x1b[38;2;89;194;255mone\x1b[0m",
                "\x1b[1m\x1b[38;2;89;194;255mtwo\x1b[0m",
            ]
        );
        // A line that closed its own style gets no second reset.
        assert_eq!(
            wrap("\x1b[1mone\x1b[0m two", 5, 0),
            ["\x1b[1mone\x1b[0m", "two"]
        );
        // A long word inside a style is broken and closed the same way.
        assert_eq!(
            wrap("\x1b[1mabcdefghij\x1b[0m", 4, 0),
            [
                "\x1b[1mabcd\x1b[0m",
                "\x1b[1mefgh\x1b[0m",
                "\x1b[1mij\x1b[0m"
            ]
        );
        // Unstyled text gets no invented reset.
        assert_eq!(wrap("one two", 3, 0), ["one", "two"]);
    }

    #[test]
    fn a_zero_inside_a_colour_payload_is_not_a_reset() {
        // `38;2;0;128;255` carries a zero as its red channel: the bold span
        // stays open across the break.
        assert_eq!(
            wrap("\x1b[1m\x1b[38;2;0;128;255mone two\x1b[0m", 5, 0),
            [
                "\x1b[1m\x1b[38;2;0;128;255mone\x1b[0m",
                "\x1b[1m\x1b[38;2;0;128;255mtwo\x1b[0m",
            ]
        );
        // A compound sequence that starts with 0 is a reset plus new codes: the
        // line keeps the stored bytes, and only the colour is reopened.
        assert_eq!(
            wrap("\x1b[1m\x1b[0;38;2;0;128;255mone two\x1b[0m", 5, 0),
            [
                "\x1b[1m\x1b[0;38;2;0;128;255mone\x1b[0m",
                "\x1b[38;2;0;128;255mtwo\x1b[0m",
            ]
        );
    }

    #[test]
    fn truncate_adds_one_ellipsis() {
        assert_eq!(truncate("hello world", 8), "hello w…");
        assert_eq!(truncate("hi", 8), "hi");
        assert_eq!(truncate("日本語", 4), "日…");
    }
}
