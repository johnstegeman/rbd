//! Style capability decisions (§1.1 of the text-output design).
//!
//! `decide` is a pure function over injected inputs so the table can be
//! unit-tested without a terminal or process environment; `Style::detect` is
//! the thin wrapper that gathers those inputs from the environment.

use std::io::IsTerminal;

/// The `--color` flag value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}

/// The inputs to [`decide`], gathered once from the process environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyleInputs {
    pub is_terminal: bool,
    pub flag: ColorChoice,
    pub no_color: bool,
    pub term_dumb: bool,
    pub clicolor_zero: bool,
    pub clicolor_force: bool,
    pub ansi_supported: bool,
}

/// What the text output may emit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub color: bool,
    pub glyphs: bool,
    pub width: Option<usize>,
    pub markdown: bool,
}

/// Decide the capabilities from the inputs and the reported terminal width.
pub fn decide(inputs: &StyleInputs, width: Option<usize>) -> Capabilities {
    let width = if inputs.is_terminal {
        Some(width_or_fallback(width.map(|w| w as u16)))
    } else {
        None
    };
    let styled = match inputs.flag {
        ColorChoice::Never => false,
        ColorChoice::Always => true,
        ColorChoice::Auto => {
            (inputs.is_terminal
                && !inputs.no_color
                && !inputs.term_dumb
                && !inputs.clicolor_zero
                && inputs.ansi_supported)
                || (inputs.clicolor_force && !inputs.no_color && inputs.ansi_supported)
        }
    };
    Capabilities {
        color: styled,
        glyphs: styled,
        width,
        markdown: styled && inputs.is_terminal,
    }
}

/// Turn a reported terminal width into a usable column count, falling back to
/// 80 when it is absent or zero.
pub fn width_or_fallback(size: Option<u16>) -> usize {
    size.filter(|w| *w > 0).map(usize::from).unwrap_or(80)
}

/// Whether an environment variable counts as set: present and non-empty.
pub fn flag_from_env(value: Option<&str>) -> bool {
    value.map(|v| !v.is_empty()).unwrap_or(false)
}

/// The width reported for stdout, falling back to 80 when unknown.
pub fn terminal_width() -> usize {
    width_or_fallback(terminal_size::terminal_size().map(|(width, _)| width.0))
}

/// The decided capabilities plus any Windows console guard that must outlive
/// them.
pub struct Style {
    pub caps: Capabilities,
    /// The Windows console guard, held only for its `Drop` (it restores the
    /// console mode on exit); nothing reads it.
    #[allow(dead_code)]
    console: Option<crate::text::console::ConsoleGuard>,
}

impl Style {
    /// Gather the environment inputs, decide, and run the console probe when
    /// styling is possible.
    pub fn detect(flag: ColorChoice) -> Style {
        let is_terminal = std::io::stdout().is_terminal();
        let no_color = flag_from_env(std::env::var("NO_COLOR").ok().as_deref());
        let term_dumb = std::env::var("TERM")
            .map(|term| term.eq_ignore_ascii_case("dumb"))
            .unwrap_or(false);
        let clicolor_zero = std::env::var("CLICOLOR")
            .map(|value| value == "0")
            .unwrap_or(false);
        let clicolor_force = flag_from_env(std::env::var("CLICOLOR_FORCE").ok().as_deref());
        let inputs = StyleInputs {
            is_terminal,
            flag,
            no_color,
            term_dumb,
            clicolor_zero,
            clicolor_force,
            ansi_supported: true,
        };
        let width = if is_terminal {
            Some(terminal_width())
        } else {
            None
        };
        let caps = decide(&inputs, width);
        // Probe only when the automatic decision turned styling on:
        // `--color=never` and a plain `auto` need no console, and
        // `--color=always` is the override — `decide` returns styled = true
        // for it whatever the console supports, so the console is left as
        // found.
        if !caps.color || flag == ColorChoice::Always {
            return Style {
                caps,
                console: None,
            };
        }
        let (ansi_supported, console) = crate::text::console::probe_ansi();
        if ansi_supported {
            Style { caps, console }
        } else {
            let inputs = StyleInputs {
                ansi_supported: false,
                ..inputs
            };
            Style {
                caps: decide(&inputs, width),
                console: None,
            }
        }
    }

    /// The all-off style: no colour, no glyphs, no wrapping, no markdown.
    #[cfg(test)]
    pub fn plain() -> Style {
        Style {
            caps: Capabilities {
                color: false,
                glyphs: false,
                width: None,
                markdown: false,
            },
            console: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> StyleInputs {
        StyleInputs {
            is_terminal: true,
            flag: ColorChoice::Auto,
            no_color: false,
            term_dumb: false,
            clicolor_zero: false,
            clicolor_force: false,
            ansi_supported: true,
        }
    }
    fn caps(color: bool, width: Option<usize>) -> Capabilities {
        Capabilities {
            color,
            glyphs: color,
            width,
            markdown: color,
        }
    }

    #[test]
    fn terminal_auto_styles_and_wraps() {
        assert_eq!(decide(&inputs(), Some(120)), caps(true, Some(120)));
    }
    #[test]
    fn unknown_width_falls_back_to_80() {
        assert_eq!(decide(&inputs(), None), caps(true, Some(80)));
        assert_eq!(decide(&inputs(), Some(0)), caps(true, Some(80)));
    }
    #[test]
    fn pipe_is_plain_and_unwrapped() {
        let piped = StyleInputs {
            is_terminal: false,
            ..inputs()
        };
        assert_eq!(decide(&piped, Some(120)), caps(false, None));
    }
    #[test]
    fn no_color_on_a_terminal_still_wraps() {
        let plain = StyleInputs {
            no_color: true,
            ..inputs()
        };
        assert_eq!(decide(&plain, Some(120)), caps(false, Some(120)));
    }
    #[test]
    fn never_flag_on_a_terminal_still_wraps() {
        let plain = StyleInputs {
            flag: ColorChoice::Never,
            ..inputs()
        };
        assert_eq!(decide(&plain, Some(120)), caps(false, Some(120)));
    }
    #[test]
    fn always_on_a_pipe_colours_but_does_not_wrap_or_render_markdown() {
        let piped = StyleInputs {
            is_terminal: false,
            flag: ColorChoice::Always,
            ..inputs()
        };
        assert_eq!(
            decide(&piped, Some(120)),
            Capabilities {
                color: true,
                glyphs: true,
                width: None,
                markdown: false
            }
        );
    }
    #[test]
    fn always_on_a_terminal_wins_over_no_color() {
        let both = StyleInputs {
            flag: ColorChoice::Always,
            no_color: true,
            ..inputs()
        };
        assert_eq!(decide(&both, Some(120)), caps(true, Some(120)));
    }
    #[test]
    fn always_overrides_an_unsupported_console() {
        let no_console = StyleInputs {
            flag: ColorChoice::Always,
            ansi_supported: false,
            ..inputs()
        };
        assert_eq!(decide(&no_console, Some(120)), caps(true, Some(120)));
    }
    #[test]
    fn no_color_beats_clicolor_force() {
        let both = StyleInputs {
            no_color: true,
            clicolor_force: true,
            ..inputs()
        };
        assert_eq!(decide(&both, Some(120)), caps(false, Some(120)));
    }
    #[test]
    fn clicolor_force_colours_a_pipe() {
        let piped = StyleInputs {
            is_terminal: false,
            clicolor_force: true,
            ..inputs()
        };
        assert_eq!(
            decide(&piped, None),
            Capabilities {
                color: true,
                glyphs: true,
                width: None,
                markdown: false
            }
        );
    }
    #[test]
    fn dumb_terminal_zero_clicolor_and_no_ansi_are_plain() {
        assert_eq!(
            decide(
                &StyleInputs {
                    term_dumb: true,
                    ..inputs()
                },
                Some(120)
            ),
            caps(false, Some(120))
        );
        assert_eq!(
            decide(
                &StyleInputs {
                    clicolor_zero: true,
                    ..inputs()
                },
                Some(120)
            ),
            caps(false, Some(120))
        );
        assert_eq!(
            decide(
                &StyleInputs {
                    ansi_supported: false,
                    ..inputs()
                },
                Some(120)
            ),
            caps(false, Some(120))
        );
        assert_eq!(
            decide(
                &StyleInputs {
                    is_terminal: false,
                    ansi_supported: false,
                    ..inputs()
                },
                None
            ),
            caps(false, None)
        );
    }
    #[test]
    fn empty_env_value_counts_as_unset() {
        assert!(!flag_from_env(Some("")));
        assert!(flag_from_env(Some("1")));
        assert!(!flag_from_env(None));
    }
    #[test]
    fn width_fallback_is_80() {
        assert_eq!(width_or_fallback(Some(120)), 120);
        assert_eq!(width_or_fallback(Some(0)), 80);
        assert_eq!(width_or_fallback(None), 80);
    }
    #[test]
    fn plain_style_is_all_off() {
        assert_eq!(Style::plain().caps, caps(false, None));
    }
}
