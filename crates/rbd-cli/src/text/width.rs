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
/// Lines break at spaces; a blank source line stays a blank line; a word wider
/// than the block gets a line of its own and is broken by whole characters.
pub fn wrap(text: &str, width: usize, indent: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let avail = width.saturating_sub(indent).max(1);
    let pad = " ".repeat(indent);
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        if line.is_empty() {
            out.push(String::new());
            continue;
        }
        let line_units = units(line);
        // Word boundaries: the runs of non-space units.
        let mut words: Vec<(usize, usize)> = Vec::new();
        let mut start: Option<usize> = None;
        for (i, unit) in line_units.iter().enumerate() {
            if unit.text == " " {
                if let Some(s) = start.take() {
                    words.push((s, i));
                }
            } else if start.is_none() {
                start = Some(i);
            }
        }
        if let Some(s) = start {
            words.push((s, line_units.len()));
        }
        if words.is_empty() {
            // A line of spaces only is a blank line.
            out.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut current_width = 0usize;
        for &(s, e) in &words {
            let word = &line_units[s..e];
            let word_width: usize = word.iter().map(|unit| unit.width).sum();
            if !current.is_empty() && current_width + 1 + word_width <= avail {
                current.push(' ');
                current.push_str(&render(word));
                current_width += 1 + word_width;
                continue;
            }
            if !current.is_empty() {
                out.push(format!("{pad}{current}"));
                current.clear();
            }
            if word_width <= avail {
                current = render(word);
                current_width = word_width;
            } else {
                // A word wider than the block: break it at `avail` cells, whole
                // characters only.
                let mut chunk = String::new();
                let mut chunk_width = 0usize;
                for unit in word {
                    if chunk_width + unit.width > avail && !chunk.is_empty() {
                        out.push(format!("{pad}{chunk}"));
                        chunk.clear();
                        chunk_width = 0;
                    }
                    chunk.push_str(unit.text);
                    chunk_width += unit.width;
                }
                current = chunk;
                current_width = chunk_width;
            }
        }
        if !current.is_empty() {
            out.push(format!("{pad}{current}"));
        }
    }
    out
}

/// Cut `text` to at most `width` display cells, ending it with `…`; text that
/// already fits comes back unchanged.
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

fn render(word: &[Unit<'_>]) -> String {
    word.iter().map(|unit| unit.text).collect()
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
    fn wrap_never_splits_a_wide_char() {
        assert_eq!(wrap("日本語", 4, 0), ["日本", "語"]);
    }

    #[test]
    fn wrap_keeps_escape_sequences_whole_and_uncounted() {
        let styled = "\x1b[1mone\x1b[0m two";
        assert_eq!(wrap(styled, 7, 0), ["\x1b[1mone\x1b[0m two"]);
    }

    #[test]
    fn truncate_adds_one_ellipsis() {
        assert_eq!(truncate("hello world", 8), "hello w…");
        assert_eq!(truncate("hi", 8), "hi");
        assert_eq!(truncate("日本語", 4), "日…");
    }
}
