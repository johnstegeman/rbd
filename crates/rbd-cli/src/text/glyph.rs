//! Glyph table and derived status (§1.4 of the text-output design).

use super::ansi::Role;

/// The display state of a digest, stored or derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Open,
    InProgress,
    Blocked,
    Closed,
    Deferred,
    Gated,
}

/// The derived state of a digest from its stored status and `blocked_by` ids.
pub fn state_of_digest(status: &str, blocked_by: &[String]) -> State {
    match status {
        "closed" => State::Closed,
        "in_progress" => State::InProgress,
        "deferred" => State::Deferred,
        "blocked" => State::Blocked,
        "open" => {
            let gated = blocked_by.iter().any(|id| {
                matches!(
                    rbd_core::parse_id(id).map(|shape| shape.kind),
                    Ok(rbd_core::IdKind::Gate)
                )
            });
            if gated {
                State::Gated
            } else if !blocked_by.is_empty() {
                State::Blocked
            } else {
                State::Open
            }
        }
        _ => State::Open,
    }
}

/// The state's glyph.
pub fn glyph(state: State) -> &'static str {
    match state {
        State::Open => "○",
        State::InProgress => "◐",
        State::Blocked => "●",
        State::Closed => "✓",
        State::Deferred => "❄",
        State::Gated => "⊘",
    }
}

/// The state's plain word, used when glyphs are off.
pub fn plain_word(state: State) -> &'static str {
    match state {
        State::Open => "open",
        State::InProgress => "in_progress",
        State::Blocked => "blocked",
        State::Closed => "closed",
        State::Deferred => "deferred",
        State::Gated => "gated",
    }
}

/// The state's palette role, if it has one.
pub fn role_of(state: State) -> Option<Role> {
    match state {
        State::Open => None,
        State::InProgress => Some(Role::Warn),
        State::Blocked => Some(Role::Fail),
        State::Closed => Some(Role::Pass),
        State::Deferred => Some(Role::Muted),
        State::Gated => Some(Role::Accent),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_table_matches_bd() {
        let table = [
            (State::Open, "○", "open", None),
            (State::InProgress, "◐", "in_progress", Some(Role::Warn)),
            (State::Blocked, "●", "blocked", Some(Role::Fail)),
            (State::Closed, "✓", "closed", Some(Role::Pass)),
            (State::Deferred, "❄", "deferred", Some(Role::Muted)),
            (State::Gated, "⊘", "gated", Some(Role::Accent)),
        ];
        for (state, g, word, role) in table {
            assert_eq!(glyph(state), g);
            assert_eq!(plain_word(state), word);
            assert_eq!(role_of(state), role);
        }
    }

    #[test]
    fn derived_state_rules() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(state_of_digest("open", &ids(&[])), State::Open);
        assert_eq!(state_of_digest("open", &ids(&["rbd-aa11"])), State::Blocked);
        assert_eq!(
            state_of_digest("open", &ids(&["gate-12345678"])),
            State::Gated
        );
        assert_eq!(
            state_of_digest("open", &ids(&["gate-12345678", "rbd-aa11"])),
            State::Gated
        );
        assert_eq!(
            state_of_digest("in_progress", &ids(&["rbd-aa11"])),
            State::InProgress
        );
        assert_eq!(state_of_digest("deferred", &ids(&[])), State::Deferred);
        assert_eq!(
            state_of_digest("closed", &ids(&["gate-12345678"])),
            State::Closed
        );
        assert_eq!(state_of_digest("blocked", &ids(&[])), State::Blocked);
        assert_eq!(
            state_of_digest("open", &ids(&["rbd-x-w-aa11"])),
            State::Blocked
        );
        assert_eq!(state_of_digest("something-else", &ids(&[])), State::Open);
    }
}
