//! The JSON output envelope (implementation spec, section 5):
//!
//! Success: `{"ok": true, "data": ...}`
//! Failure: `{"ok": false, "error": {"code": "...", "message": "...", "retryable": false}}`
//!
//! `retryable` is true for busy and remote_unavailable.

use std::path::{Path, PathBuf};

use serde::{Serialize, Serializer};

use crate::error::Error;

/// Serialize a path with its lossy UTF-8 form, so a non-UTF-8 path becomes a
/// replacement-character string instead of a serde error that would make
/// [`Envelope::to_json`] panic. A valid UTF-8 path serializes exactly as
/// `Path` does.
pub fn serialize_path<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&path.to_string_lossy())
}

/// [`serialize_path`] for an optional path: `null` stays `null`.
pub fn serialize_optional_path<S: Serializer>(
    path: &Option<PathBuf>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match path {
        Some(path) => serializer.serialize_some(&path.to_string_lossy()),
        None => serializer.serialize_none(),
    }
}

/// A success envelope.
#[derive(Debug, Clone, Serialize)]
pub struct Success<T: Serialize> {
    pub ok: bool,
    pub data: T,
}

/// The error body of a failure envelope (spec section 5, ADR 0010).
/// `details` is omitted from the JSON when the error carries none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorBody {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// A failure envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failure {
    pub ok: bool,
    pub error: ErrorBody,
}

/// Either shape of the JSON envelope.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Envelope<T: Serialize> {
    Success(Success<T>),
    Failure(Failure),
}

impl<T: Serialize> Envelope<T> {
    /// A success envelope carrying `data`.
    pub fn success(data: T) -> Self {
        Envelope::Success(Success { ok: true, data })
    }
}

impl Envelope<serde_json::Value> {
    /// A failure envelope for `err`.
    pub fn failure(err: &Error) -> Self {
        Envelope::Failure(Failure {
            ok: false,
            error: err.body(),
        })
    }
}

impl<T: Serialize> Envelope<T> {
    /// Serialize the envelope to a single line of JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("envelope serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn success_envelope_shape() {
        let envelope = Envelope::success(json!({"id": "rbd-a1b2"}));
        assert_eq!(
            envelope.to_json(),
            r#"{"ok":true,"data":{"id":"rbd-a1b2"}}"#
        );
    }

    #[test]
    fn failure_envelope_shape() {
        let envelope = Envelope::failure(&Error::Conflict("already claimed".into()));
        let value: serde_json::Value =
            serde_json::from_str(&envelope.to_json()).expect("valid JSON");
        assert_eq!(
            value,
            json!({
                "ok": false,
                "error": {
                    "code": "conflict",
                    "message": "already claimed",
                    "retryable": false
                }
            })
        );
    }

    #[test]
    fn a_details_free_failure_serializes_exactly_as_before() {
        // ADR 0010: existing errors keep their exact bytes; no `details` key.
        let envelope = Envelope::failure(&Error::Validation("bad id".into()));
        assert_eq!(
            envelope.to_json(),
            r#"{"ok":false,"error":{"code":"validation","message":"bad id","retryable":false}}"#
        );
        assert!(!envelope.to_json().contains("details"));
    }

    #[test]
    fn a_failure_with_details_carries_them_inside_error() {
        let err = Error::Conflict("issue rbd-a1b2 is claimed by ada".into())
            .with_details(json!({"claimed_by": "ada", "claimed_at": "2026-12-22T17:52:01.123Z"}));
        let envelope = Envelope::failure(&err);
        let value: serde_json::Value =
            serde_json::from_str(&envelope.to_json()).expect("valid JSON");
        assert_eq!(
            value,
            json!({
                "ok": false,
                "error": {
                    "code": "conflict",
                    "message": "issue rbd-a1b2 is claimed by ada",
                    "retryable": false,
                    "details": {"claimed_by": "ada", "claimed_at": "2026-12-22T17:52:01.123Z"}
                }
            })
        );
    }

    #[test]
    fn busy_failure_is_retryable() {
        let envelope = Envelope::failure(&Error::Busy("store locked".into()));
        let value: serde_json::Value =
            serde_json::from_str(&envelope.to_json()).expect("valid JSON");
        assert_eq!(value["error"]["code"], "busy");
        assert_eq!(value["error"]["retryable"], true);
    }

    #[test]
    fn remote_unavailable_failure_is_retryable() {
        let envelope = Envelope::failure(&Error::RemoteUnavailable("ls-remote failed".into()));
        let value: serde_json::Value =
            serde_json::from_str(&envelope.to_json()).expect("valid JSON");
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"]["code"], "remote_unavailable");
        assert_eq!(value["error"]["message"], "ls-remote failed");
        assert_eq!(value["error"]["retryable"], true);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_serialize_lossily_instead_of_panicking() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        use std::path::PathBuf;

        use crate::resolve::{Kind, ResolvedBy, WhereOutput};

        let bad = PathBuf::from(OsStr::from_bytes(b"/tmp/bad\xffstore"));
        let output = WhereOutput {
            store: bad.clone(),
            data: bad.join("data"),
            prefix: "rbd".to_string(),
            kind: Kind::Primary,
            resolved_by: ResolvedBy::WalkUp,
            redirected_from: Some(bad.clone()),
            cwd: bad.clone(),
        };
        let json = Envelope::success(output).to_json();
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(
            value["data"]["store"], "/tmp/bad\u{fffd}store",
            "a non-UTF-8 path is shown lossily, not fatal"
        );
        assert_eq!(value["data"]["data"], "/tmp/bad\u{fffd}store/data");
        assert_eq!(value["data"]["redirected_from"], "/tmp/bad\u{fffd}store");

        // A `None` path still serializes as JSON null.
        let none = WhereOutput {
            store: PathBuf::from("/tmp/store"),
            data: PathBuf::from("/tmp/store/data"),
            prefix: "rbd".to_string(),
            kind: Kind::Primary,
            resolved_by: ResolvedBy::Explicit,
            redirected_from: None,
            cwd: PathBuf::from("/tmp"),
        };
        let value: serde_json::Value =
            serde_json::from_str(&Envelope::success(none.clone()).to_json()).expect("valid JSON");
        assert_eq!(value["data"]["store"], "/tmp/store");
        assert_eq!(value["data"]["redirected_from"], serde_json::Value::Null);
    }
}
