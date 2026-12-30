//! The typed error enum and the one place the CLI exit codes are mapped
//! (implementation spec, section 5).

use std::fmt;

use crate::envelope::ErrorBody;

/// Every failure rbd reports, with its exit code, short code string and
/// whether a retry can succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Unexpected failure: exit 1.
    Unexpected(String),
    /// Usage error: exit 2.
    Usage(String),
    /// A store, issue or gate was not found: exit 3.
    NotFound(String),
    /// A conflict (already claimed, disallowed status transition): exit 4.
    Conflict(String),
    /// The close guard refused (the issue has open `BLOCKS` blockers or a
    /// pending gate): exit 4, code `blocked`, with the refusal `details`
    /// (ADR 0016).
    Blocked(String),
    /// The `--unique-label` pour guard refused (an unfinished molecule carries
    /// the label): exit 4, code `molecule_exists`, with the refusal `details`
    /// (ADR 0018).
    MoleculeExists(String),
    /// The store lock could not be taken: exit 5.
    Busy(String),
    /// Validation failed (bad id, dangling edge, cycle, merge conflict
    /// needing a person): exit 6.
    Validation(String),
    /// A transport failure reaching the remote (ls-remote, fetch, push):
    /// exit 7, retryable.
    RemoteUnavailable(String),
    /// One of the kinds above carrying a machine-readable `details` object in
    /// the JSON failure envelope (ADR 0010). The exit code, code string,
    /// retryability and message are the wrapped error's; text mode prints
    /// only the message.
    Detailed {
        error: Box<Error>,
        details: serde_json::Value,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Attach the `details` object this failure carries in the JSON envelope
    /// (ADR 0010). Wrapping an already-detailed error keeps the new details.
    pub fn with_details(self, details: serde_json::Value) -> Error {
        Error::Detailed {
            error: Box::new(self),
            details,
        }
    }

    /// The `details` object of the JSON failure envelope, when this error
    /// carries one.
    pub fn details(&self) -> Option<&serde_json::Value> {
        match self {
            Error::Detailed { details, .. } => Some(details),
            _ => None,
        }
    }

    /// The process exit code for this error. This is the only mapping from an
    /// error to an exit code in the codebase.
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::Unexpected(_) => 1,
            Error::Usage(_) => 2,
            Error::NotFound(_) => 3,
            Error::Conflict(_) | Error::Blocked(_) | Error::MoleculeExists(_) => 4,
            Error::Busy(_) => 5,
            Error::Validation(_) => 6,
            Error::RemoteUnavailable(_) => 7,
            Error::Detailed { error, .. } => error.exit_code(),
        }
    }

    /// The short machine-readable code used in the JSON failure envelope.
    pub fn code(&self) -> &'static str {
        match self {
            Error::Unexpected(_) => "unexpected",
            Error::Usage(_) => "usage",
            Error::NotFound(_) => "not_found",
            Error::Conflict(_) => "conflict",
            Error::Blocked(_) => "blocked",
            Error::MoleculeExists(_) => "molecule_exists",
            Error::Busy(_) => "busy",
            Error::Validation(_) => "validation",
            Error::RemoteUnavailable(_) => "remote_unavailable",
            Error::Detailed { error, .. } => error.code(),
        }
    }

    /// True for `Busy` and `RemoteUnavailable`: those failures can succeed on a
    /// retry. Everything else is a deterministic refusal.
    pub fn retryable(&self) -> bool {
        match self {
            Error::Detailed { error, .. } => error.retryable(),
            other => matches!(other, Error::Busy(_) | Error::RemoteUnavailable(_)),
        }
    }

    /// The human-readable message.
    pub fn message(&self) -> &str {
        match self {
            Error::Unexpected(m)
            | Error::Usage(m)
            | Error::NotFound(m)
            | Error::Conflict(m)
            | Error::Blocked(m)
            | Error::MoleculeExists(m)
            | Error::Busy(m)
            | Error::Validation(m)
            | Error::RemoteUnavailable(m) => m,
            Error::Detailed { error, .. } => error.message(),
        }
    }

    /// The error body carried in the JSON failure envelope. `details` is
    /// present only on an error that carries one.
    pub fn body(&self) -> ErrorBody {
        ErrorBody {
            code: self.code(),
            message: self.message().to_string(),
            retryable: self.retryable(),
            details: self.details().cloned(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_follow_the_spec_table() {
        assert_eq!(Error::Unexpected(String::new()).exit_code(), 1);
        assert_eq!(Error::Usage(String::new()).exit_code(), 2);
        assert_eq!(Error::NotFound(String::new()).exit_code(), 3);
        assert_eq!(Error::Conflict(String::new()).exit_code(), 4);
        assert_eq!(Error::Blocked(String::new()).exit_code(), 4);
        assert_eq!(Error::MoleculeExists(String::new()).exit_code(), 4);
        assert_eq!(Error::Busy(String::new()).exit_code(), 5);
        assert_eq!(Error::Validation(String::new()).exit_code(), 6);
        assert_eq!(Error::RemoteUnavailable(String::new()).exit_code(), 7);
    }

    #[test]
    fn only_busy_and_remote_unavailable_are_retryable() {
        assert!(Error::Busy(String::new()).retryable());
        assert!(Error::RemoteUnavailable(String::new()).retryable());
        for err in [
            Error::Unexpected(String::new()),
            Error::Usage(String::new()),
            Error::NotFound(String::new()),
            Error::Conflict(String::new()),
            Error::Blocked(String::new()),
            Error::MoleculeExists(String::new()),
            Error::Validation(String::new()),
        ] {
            assert!(!err.retryable(), "{err:?} must not be retryable");
        }
    }

    #[test]
    fn codes_are_short_and_distinct() {
        let errors = [
            Error::Unexpected(String::new()),
            Error::Usage(String::new()),
            Error::NotFound(String::new()),
            Error::Conflict(String::new()),
            Error::Blocked(String::new()),
            Error::MoleculeExists(String::new()),
            Error::Busy(String::new()),
            Error::Validation(String::new()),
            Error::RemoteUnavailable(String::new()),
        ];
        let codes: Vec<&str> = errors.iter().map(Error::code).collect();
        assert_eq!(
            codes,
            [
                "unexpected",
                "usage",
                "not_found",
                "conflict",
                "blocked",
                "molecule_exists",
                "busy",
                "validation",
                "remote_unavailable"
            ]
        );
    }

    #[test]
    fn details_keep_the_wrapped_kinds_code_exit_and_message() {
        let plain = Error::Conflict("already claimed".into());
        let detailed = plain
            .clone()
            .with_details(serde_json::json!({"claimed_by": "ada"}));
        assert_eq!(detailed.exit_code(), 4);
        assert_eq!(detailed.code(), "conflict");
        assert!(!detailed.retryable());
        assert_eq!(detailed.message(), "already claimed");
        assert_eq!(detailed.to_string(), "already claimed");
        assert_eq!(
            detailed.details(),
            Some(&serde_json::json!({"claimed_by": "ada"}))
        );
        assert_eq!(
            plain.details(),
            None,
            "an undetailed error carries no details"
        );

        let busy = Error::Busy("timeout".into()).with_details(serde_json::json!({}));
        assert_eq!(busy.exit_code(), 5);
        assert!(busy.retryable());
    }
}
