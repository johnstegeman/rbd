//! The comment block renderer (§2.3 of the text-output design).
//!
//! Shared by `show --comments` and `rbd comment list`: a terminal prints the
//! author and a relative age above the indented, wrapped, light-markdown text;
//! a pipe keeps today's `{created_at} {author}: {first line}` shape verbatim.
use rbd_core::Comment;

use super::date::relative;
use super::markdown::{render as render_markdown, stored_for_output};
use super::style::Capabilities;
use super::width::wrap;

/// One comment as its lines: a terminal prints `{author} · {relative age}`
/// above the indented, wrapped, light-markdown text; a pipe keeps today's
/// `{created_at} {author}: {first line}` shape verbatim (§2.3).
///
/// A terminal is `caps.width.is_some()` (§1.1 rule 4), so a terminal with
/// `NO_COLOR` still prints the relative date and wraps, and a pipe never does.
pub fn render(comment: &Comment, now_ms: u128, caps: &Capabilities) -> Vec<String> {
    // Stored bytes go through unchanged only on the plain piped path; the
    // terminal and styled paths drop ESC and other C0 controls (§1.6).
    let source = stored_for_output(&comment.text, caps);
    // The author and the stamp are stored strings too (§1.6).
    let author = stored_for_output(&comment.author, caps);
    let stamp = stored_for_output(&comment.created_at, caps);
    let Some(width) = caps.width else {
        // Piped: today's `print_comment` shape, byte for byte.
        let mut lines = Vec::new();
        let first = source.lines().next().unwrap_or("");
        lines.push(format!("{} {}: {}", stamp, author, first));
        for line in source.lines() {
            if line.is_empty() {
                lines.push(String::new());
            } else {
                lines.push(format!("  {line}"));
            }
        }
        return lines;
    };
    let mut lines = vec![format!("{author} · {}", relative(&stamp, now_ms))];
    let text = render_markdown(&source, caps.markdown, caps.color).join("\n");
    lines.extend(wrap(&text, width, 2));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(text: &str) -> Comment {
        Comment {
            id: "cmt-11111111".to_string(),
            issue: "rbd-a1b2".to_string(),
            author: "ada".to_string(),
            created_at: "2026-12-31T09:15:00.000Z".to_string(),
            text: text.to_string(),
        }
    }

    fn plain() -> Capabilities {
        Capabilities {
            color: false,
            glyphs: false,
            width: None,
            markdown: false,
        }
    }

    fn terminal(width: usize) -> Capabilities {
        Capabilities {
            color: false,
            glyphs: true,
            width: Some(width),
            markdown: true,
        }
    }

    fn at(stamp: &str) -> u128 {
        rbd_core::parse_rfc3339_millis(stamp).expect("a valid stamp")
    }

    #[test]
    fn piped_keeps_todays_shape() {
        let lines = render(&comment("first line\nsecond line"), 0, &plain());
        assert_eq!(
            lines,
            [
                "2026-12-31T09:15:00.000Z ada: first line",
                "  first line",
                "  second line",
            ]
        );
    }

    #[test]
    fn piped_blank_lines_stay_empty() {
        let lines = render(&comment("first\n\nthird"), 0, &plain());
        assert_eq!(
            lines,
            [
                "2026-12-31T09:15:00.000Z ada: first",
                "  first",
                "",
                "  third",
            ]
        );
    }

    #[test]
    fn terminal_prints_author_and_relative_age_above_the_text() {
        let now = at("2026-12-31T09:15:00.000Z") + 3 * 86_400_000;
        let lines = render(&comment("first line\nsecond line"), now, &terminal(80));
        assert_eq!(lines, ["ada · 3d ago", "  first line", "  second line"]);
    }

    #[test]
    fn terminal_renders_markdown_and_wraps_the_indented_text() {
        let now = at("2026-12-31T09:15:00.000Z");
        let lines = render(&comment("- a bullet\n## Heading"), now, &terminal(80));
        assert_eq!(lines, ["ada · just now", "  • a bullet", "  Heading"]);

        let mut styled = terminal(80);
        styled.color = true;
        let lines = render(&comment("run `cargo` now"), now, &styled);
        assert_eq!(lines, ["ada · just now", "  run \x1b[2mcargo\x1b[0m now",]);

        let lines = render(&comment("one two three four five six"), now, &terminal(12));
        assert_eq!(
            lines,
            ["ada · just now", "  one two", "  three four", "  five six"]
        );
    }

    #[test]
    fn terminal_keeps_a_fenced_block_as_stored_in_a_comment() {
        let now = at("2026-12-31T09:15:00.000Z");
        let text = "```\n    code  here\n```\n  - nested";
        let lines = render(&comment(text), now, &terminal(30));
        assert_eq!(
            lines,
            [
                "ada · just now",
                "  ```",
                "      code  here",
                "  ```",
                "    - nested",
            ]
        );
    }

    #[test]
    fn piped_text_is_verbatim_and_terminal_text_drops_controls() {
        let noisy = "a\x1b[31mb";
        let piped = render(&comment(noisy), 0, &plain());
        assert_eq!(
            piped,
            ["2026-12-31T09:15:00.000Z ada: a\x1b[31mb", "  a\x1b[31mb"]
        );
        let mut caps = terminal(80);
        caps.markdown = false;
        let lines = render(&comment(noisy), 0, &caps);
        assert_eq!(lines, ["ada · just now", "  a[31mb"]);
    }

    #[test]
    fn an_unparseable_stamp_prints_verbatim() {
        let mut bad = comment("text");
        bad.created_at = "garbage".to_string();
        let lines = render(&bad, 0, &terminal(80));
        assert_eq!(lines, ["ada · garbage", "  text"]);
    }

    #[test]
    fn a_stored_author_drops_controls_on_the_styled_path_and_stays_verbatim_when_piped() {
        let mut noisy = comment("text");
        noisy.author = "ada\x1b[31m".to_string();
        assert_eq!(
            render(&noisy, 0, &plain()),
            ["2026-12-31T09:15:00.000Z ada\x1b[31m: text", "  text"],
            "piped keeps the stored bytes"
        );
        let mut caps = terminal(80);
        caps.markdown = false;
        assert_eq!(
            render(&noisy, 0, &caps),
            ["ada[31m · just now", "  text"],
            "the terminal path drops the escape"
        );
    }
}
