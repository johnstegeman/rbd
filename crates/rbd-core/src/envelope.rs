//! The JSON output envelope (implementation spec, section 5):
//!
//! Success: `{"ok": true, "data": ...}`
//! Failure: `{"ok": false, "error": {"code": "...", "message": "...", "retryable": false}}`
//!
//! `retryable` is true for busy and remote_unavailable.

use serde::Serialize;

use crate::error::Error;

/// A success envelope.
#[derive(Debug, Clone, Serialize)]
pub struct Success<T: Serialize> {
    pub ok: bool,
    pub data: T,
}

/// The error body of a failure envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorBody {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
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
}
