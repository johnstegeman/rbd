//! The `memories` renderer (§4 of the text-output design).
//!
//! A terminal prints the key in bold on its own line above the wrapped,
//! two-space indented text, with one blank line between memories. A pipe keeps
//! today's `{key}: {first line, at most 80 characters}` line unchanged.

use rbd_core::Memory;

use super::ansi::{paint, Role};
use super::markdown::stored_for_output;
use super::style::Capabilities;
use super::width::wrap;

/// One or more memories as their lines; a terminal is `caps.width.is_some()`
/// (§1.1 rule 4), so a terminal with `NO_COLOR` still wraps.
pub fn render(items: &[Memory], caps: &Capabilities) -> Vec<String> {
    let mut lines = Vec::new();
    for (index, memory) in items.iter().enumerate() {
        // Stored strings: dropped of ESC and other C0 controls on the styled
        // path, verbatim when piped (§1.6).
        let key = stored_for_output(&memory.key, caps);
        let text = stored_for_output(&memory.text, caps);
        match caps.width {
            Some(width) => {
                if index > 0 {
                    lines.push(String::new());
                }
                lines.push(paint(caps.color, Role::Bold, &key));
                lines.extend(wrap(&text, width, 2));
            }
            None => lines.push(format!("{key}: {}", first_line(&text, 80))),
        }
    }
    lines
}

/// The first line of `text`, at most `limit` characters. Shared with the
/// plain-text `print_gate` line in `main.rs`.
pub(crate) fn first_line(text: &str, limit: usize) -> String {
    text.lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term() -> Capabilities {
        Capabilities {
            color: true,
            glyphs: true,
            width: Some(80),
            markdown: true,
        }
    }
    fn pipe() -> Capabilities {
        Capabilities {
            color: false,
            glyphs: false,
            width: None,
            markdown: false,
        }
    }
    fn memory(key: &str, text: &str) -> Memory {
        Memory {
            key: key.into(),
            text: text.into(),
            updated_at: "2026-12-31T09:15:00.000Z".into(),
        }
    }

    #[test]
    fn terminal_prints_bold_key_then_indented_text() {
        let items = [memory("fix", "a long memory text")];
        assert_eq!(
            render(&items, &term()),
            ["\x1b[1mfix\x1b[0m", "  a long memory text"]
        );
        assert_eq!(render(&items, &pipe()), ["fix: a long memory text"]);
    }

    #[test]
    fn terminal_wraps_the_text_and_puts_a_blank_line_between_memories() {
        let items = [
            memory("one", "word ".repeat(30).trim_end()),
            memory("two", "second memory"),
        ];
        let lines = render(&items, &term());
        assert_eq!(lines[0], "\x1b[1mone\x1b[0m");
        assert_eq!(lines[lines.len() - 2], "\x1b[1mtwo\x1b[0m");
        assert_eq!(lines[lines.len() - 1], "  second memory");
        // The long text wrapped into several indented lines, then a blank line.
        assert!(lines.contains(&String::new()), "{lines:?}");
        for line in &lines[1..lines.len() - 2] {
            assert!(line.is_empty() || line.starts_with("  "), "{line:?}");
            assert!(crate::text::width::display_width(line) <= 80, "{line:?}");
        }
    }

    #[test]
    fn piped_prints_the_first_line_at_most_80_characters() {
        let long = format!("{}\nsecond line", "a".repeat(100));
        let items = [memory("long", &long)];
        assert_eq!(
            render(&items, &pipe()),
            [format!("long: {}", "a".repeat(80))]
        );
        let items = [memory("multi", "first line\nsecond line")];
        assert_eq!(render(&items, &pipe()), ["multi: first line"]);
    }

    #[test]
    fn stored_controls_are_dropped_when_styled_and_kept_when_piped() {
        let items = [memory("k", "a\x1b[31mb")];
        assert_eq!(render(&items, &term()), ["\x1b[1mk\x1b[0m", "  a[31mb"]);
        assert_eq!(render(&items, &pipe()), ["k: a\x1b[31mb"]);
    }
}
