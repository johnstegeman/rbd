//! The one mapping from `rbd-core` results and errors to MCP tool results
//! (contract section 10): success is the CLI's `data` as `structuredContent`
//! plus one compact-JSON text item; failure is the error's `body()` the same
//! way.

use rbd_core::Error;
use rmcp::model::CallToolResult;
use serde_json::{json, Value};

/// The message a panicking or cancelled write handler answers with: the
/// write may have landed, so the caller must read the issue before retrying.
pub const OUTCOME_UNKNOWN: &str = "outcome unknown: read the issue before retrying";

/// MCP requires `structuredContent` to be an object; an array, `null`, number
/// or string is wrapped as `{"value": <data>}` so nothing is lost on older
/// peers. Objects pass through unchanged.
pub fn structured(value: Value) -> Value {
    match value {
        Value::Object(_) => value,
        other => json!({ "value": other }),
    }
}

/// A successful result from an already-built JSON value.
pub fn ok_value(value: Value) -> CallToolResult {
    CallToolResult::structured(structured(value))
}

/// A failure result carrying the core error's `body()` object.
pub fn error(err: &Error) -> CallToolResult {
    let body = serde_json::to_value(err.body()).expect("an error body serializes");
    CallToolResult::structured_error(body)
}

/// A write handler panicked or was cancelled after starting: outcome unknown.
pub fn outcome_unknown() -> CallToolResult {
    error(&Error::Unexpected(OUTCOME_UNKNOWN.to_string()))
}

/// A read handler panicked or was cancelled: `unexpected` with the first line
/// of the panic payload (or of the join error text when there is no payload).
pub fn panic_unexpected(join: &tokio::task::JoinError) -> CallToolResult {
    let text = join.to_string();
    let message = panic_message(&text).unwrap_or_else(|| {
        text.lines()
            .next()
            .unwrap_or("the tool handler did not finish")
            .to_string()
    });
    error(&Error::Unexpected(message))
}

/// Tokio renders a panic payload as `task N panicked with message "<debug>"`.
/// Strip that wrapper, unescape the Debug string and take its first line; an
/// empty first line (an empty payload or one that starts with a newline) falls
/// back to the Display's first line.
fn panic_message(display: &str) -> Option<String> {
    let display_first_line = || display.lines().next().unwrap_or("").to_string();
    let (_, quoted) = display.split_once(" panicked with message ")?;
    let inner = quoted.strip_prefix('"')?.strip_suffix('"')?;
    let payload = unescape_debug_str(inner)?;
    let first = payload.lines().next().unwrap_or("");
    if first.is_empty() {
        return Some(display_first_line());
    }
    Some(first.to_string())
}

/// Undo the escaping Rust's `{:?}` applies to a string payload.
fn unescape_debug_str(input: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            '\'' => out.push('\''),
            'u' => {
                if chars.next()? != '{' {
                    return None;
                }
                let mut hex = String::new();
                loop {
                    let c = chars.next()?;
                    if c == '}' {
                        break;
                    }
                    hex.push(c);
                }
                let code = u32::from_str_radix(&hex, 16).ok()?;
                out.push(char::from_u32(code)?);
            }
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_object_results_are_wrapped_as_value() {
        let wrapped = ok_value(json!([1]));
        assert_eq!(wrapped.is_error, Some(false));
        assert_eq!(wrapped.structured_content, Some(json!({"value": [1]})));
        let text = wrapped.content[0]
            .as_text()
            .expect("one text item")
            .text
            .clone();
        assert_eq!(
            serde_json::from_str::<Value>(&text).expect("text is JSON"),
            json!({"value": [1]})
        );

        for value in [json!(null), json!(7), json!("x")] {
            assert_eq!(structured(value.clone()), json!({"value": value}));
        }

        assert_eq!(structured(json!({"a": 1})), json!({"a": 1}));
        assert_eq!(
            ok_value(json!({"a": 1})).structured_content,
            Some(json!({"a": 1}))
        );
    }

    #[test]
    fn error_body_maps_code_message_retryable() {
        let result = error(&Error::NotFound("issue rbd-nope not found".to_string()));
        assert_eq!(result.is_error, Some(true));
        let body = result.structured_content.clone().expect("error body");
        assert_eq!(body["code"], json!("not_found"));
        assert_eq!(body["message"], json!("issue rbd-nope not found"));
        assert_eq!(body["retryable"], json!(false));
        assert!(body.get("details").is_none());
        let text = result.content[0]
            .as_text()
            .expect("one text item")
            .text
            .clone();
        assert_eq!(text, body.to_string());

        let unknown = outcome_unknown();
        assert_eq!(unknown.is_error, Some(true));
        let body = unknown.structured_content.clone().expect("error body");
        assert_eq!(body["code"], json!("unexpected"));
        assert_eq!(body["message"], json!(OUTCOME_UNKNOWN));
        assert_eq!(body["retryable"], json!(false));
    }
    #[test]
    fn panic_unexpected_uses_the_panic_payload_first_line() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let join = runtime.block_on(async {
            tokio::spawn(async { panic!("first line\nsecond line") })
                .await
                .expect_err("task panicked")
        });
        let result = panic_unexpected(&join);
        assert_eq!(result.is_error, Some(true));
        let body = result.structured_content.clone().expect("error body");
        assert_eq!(body["code"], json!("unexpected"));
        assert_eq!(body["message"], json!("first line"));
        assert_eq!(body["retryable"], json!(false));
    }

    #[test]
    fn panic_message_falls_back_to_the_display_first_line_when_the_payload_first_line_is_empty() {
        let newline_payload = r#"task 7 panicked with message "\nsecond line""#;
        assert_eq!(
            panic_message(newline_payload).as_deref(),
            Some(newline_payload)
        );
        let empty_payload = r#"task 7 panicked with message """#;
        assert_eq!(panic_message(empty_payload).as_deref(), Some(empty_payload));
    }
}
