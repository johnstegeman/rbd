//! The `doctor` renderer (§4 of the text-output design).
//!
//! One line per check in report order, then the summary line. A styled output
//! carries the ruler's marks (`✓` pass, `!` warn, `✗` problem) in their
//! colours and a blank line before the summary; a pipe keeps today's plain
//! status words and summary line byte for byte.

use rbd_core::{CheckStatus, DoctorReport};

use super::ansi::{paint, Role};
use super::markdown::stored_for_output;
use super::style::Capabilities;

/// The check lines and the summary line.
pub fn render(report: &DoctorReport, caps: &Capabilities) -> Vec<String> {
    let mut lines = Vec::with_capacity(report.checks.len() + 2);
    for check in &report.checks {
        let name = stored_for_output(&check.check, caps);
        let message = stored_for_output(&check.message, caps);
        let fixed = if check.fixed { " (fixed)" } else { "" };
        let head = if caps.glyphs {
            let (mark, role) = match check.status {
                CheckStatus::Ok => ("✓", Role::Pass),
                CheckStatus::Warn => ("!", Role::Warn),
                CheckStatus::Error => ("✗", Role::Fail),
            };
            paint(caps.color, role, mark)
        } else {
            check.status.as_str().to_string()
        };
        lines.push(format!("{head} {name}: {message}{fixed}"));
    }
    if caps.width.is_some() {
        lines.push(String::new());
    }
    let summary = &report.summary;
    lines.push(format!(
        "summary: {} ok, {} warn, {} error, {} fixed",
        summary.ok, summary.warn, summary.error, summary.fixed
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbd_core::{Check, CheckStatus, DoctorSummary};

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
    fn report_with(check: Check) -> DoctorReport {
        let (ok, warn, error) = match check.status {
            CheckStatus::Ok => (1, 0, 0),
            CheckStatus::Warn => (0, 1, 0),
            CheckStatus::Error => (0, 0, 1),
        };
        let fixed = usize::from(check.fixed);
        DoctorReport {
            checks: vec![check],
            summary: DoctorSummary {
                ok,
                warn,
                error,
                fixed,
            },
        }
    }
    fn check(status: CheckStatus, message: &str) -> Check {
        Check {
            check: "layout".into(),
            status,
            message: message.into(),
            fixable: false,
            fixed: false,
        }
    }

    #[test]
    fn terminal_marks_and_piped_words() {
        let report = report_with(check(CheckStatus::Ok, "fine"));
        assert_eq!(
            render(&report, &term()),
            [
                "\x1b[38;2;194;217;76m✓\x1b[0m layout: fine",
                "",
                "summary: 1 ok, 0 warn, 0 error, 0 fixed"
            ]
        );
        assert_eq!(
            render(&report, &pipe()),
            ["ok layout: fine", "summary: 1 ok, 0 warn, 0 error, 0 fixed"]
        );
    }

    #[test]
    fn warn_and_error_marks_carry_their_colours() {
        let warn = report_with(check(CheckStatus::Warn, "look"));
        assert_eq!(
            render(&warn, &term())[0],
            "\x1b[38;2;255;180;84m!\x1b[0m layout: look"
        );
        assert_eq!(render(&warn, &pipe())[0], "warn layout: look");
        let error = report_with(check(CheckStatus::Error, "broken"));
        assert_eq!(
            render(&error, &term())[0],
            "\x1b[38;2;240;113;120m✗\x1b[0m layout: broken"
        );
        assert_eq!(render(&error, &pipe())[0], "error layout: broken");
    }

    #[test]
    fn a_fixed_check_appends_fixed_in_both_modes() {
        let mut c = check(CheckStatus::Ok, "repaired");
        c.fixed = true;
        let report = report_with(c);
        assert_eq!(
            render(&report, &term())[0],
            "\x1b[38;2;194;217;76m✓\x1b[0m layout: repaired (fixed)"
        );
        assert_eq!(render(&report, &pipe())[0], "ok layout: repaired (fixed)");
        assert_eq!(
            render(&report, &pipe())[1],
            "summary: 1 ok, 0 warn, 0 error, 1 fixed"
        );
    }

    #[test]
    fn stored_controls_are_dropped_when_styled_and_kept_when_piped() {
        let report = report_with(check(CheckStatus::Ok, "a\x1b[31mb"));
        assert_eq!(
            render(&report, &term())[0],
            "\x1b[38;2;194;217;76m✓\x1b[0m layout: a[31mb"
        );
        assert_eq!(render(&report, &pipe())[0], "ok layout: a\x1b[31mb");
    }
}
