//! SGR palette and painting (§1.3 of the text-output design).

/// The SGR reset every styled line ends with, so styling never leaks.
pub const RESET: &str = "\x1b[0m";

/// A styling role in the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Bold,
    Dim,
    Italic,
    Pass,
    Warn,
    Fail,
    Muted,
    Accent,
    P0,
    P1,
    P2,
}

/// The SGR sequence that opens `role`.
pub fn code(role: Role) -> &'static str {
    match role {
        Role::Bold => "\x1b[1m",
        Role::Dim => "\x1b[2m",
        Role::Italic => "\x1b[3m",
        Role::Pass => "\x1b[38;2;194;217;76m",
        Role::Warn => "\x1b[38;2;255;180;84m",
        Role::Fail => "\x1b[38;2;240;113;120m",
        Role::Muted => "\x1b[38;2;108;118;128m",
        Role::Accent => "\x1b[38;2;89;194;255m",
        Role::P0 => "\x1b[1;38;2;240;113;120m",
        Role::P1 => "\x1b[38;2;255;143;64m",
        Role::P2 => "\x1b[38;2;230;180;80m",
    }
}

/// The palette role of a priority: P0, P1 and P2 have one, P3 and P4 none.
pub fn priority_role(priority: i64) -> Option<Role> {
    match priority {
        0 => Some(Role::P0),
        1 => Some(Role::P1),
        2 => Some(Role::P2),
        _ => None,
    }
}

/// Wrap `text` in `role`'s SGR and a reset when `enabled`; plain `text` otherwise.
pub fn paint(enabled: bool, role: Role, text: &str) -> String {
    if enabled {
        format!("{}{}{RESET}", code(role), text)
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_the_documented_sgr() {
        assert_eq!(code(Role::Bold), "\x1b[1m");
        assert_eq!(code(Role::Dim), "\x1b[2m");
        assert_eq!(code(Role::Italic), "\x1b[3m");
        assert_eq!(code(Role::Pass), "\x1b[38;2;194;217;76m");
        assert_eq!(code(Role::Warn), "\x1b[38;2;255;180;84m");
        assert_eq!(code(Role::Fail), "\x1b[38;2;240;113;120m");
        assert_eq!(code(Role::Muted), "\x1b[38;2;108;118;128m");
        assert_eq!(code(Role::Accent), "\x1b[38;2;89;194;255m");
        assert_eq!(code(Role::P0), "\x1b[1;38;2;240;113;120m");
        assert_eq!(code(Role::P1), "\x1b[38;2;255;143;64m");
        assert_eq!(code(Role::P2), "\x1b[38;2;230;180;80m");
    }

    #[test]
    fn paint_is_noop_when_disabled() {
        assert_eq!(paint(true, Role::Bold, "hi"), "\x1b[1mhi\x1b[0m");
        assert_eq!(paint(false, Role::Bold, "hi"), "hi");
        assert_eq!(RESET, "\x1b[0m");
    }

    #[test]
    fn priority_roles_cover_p0_to_p2_only() {
        assert_eq!(priority_role(0), Some(Role::P0));
        assert_eq!(priority_role(1), Some(Role::P1));
        assert_eq!(priority_role(2), Some(Role::P2));
        assert_eq!(priority_role(3), None);
        assert_eq!(priority_role(4), None);
    }
}
