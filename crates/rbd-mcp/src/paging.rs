//! Shared paging for `list`, `ready` and `blocked`: `limit` (default 50, max
//! 200) and an opaque base64 `cursor`, returning `{"items", "next_cursor"}`.
//! The cursor encodes an offset into the result list only and is not bound to
//! the filters: a cursor taken from a call without a filter pages the filtered
//! list at that same offset, so a client repeats its filters on every page.

use rbd_core::{Error, Result};
use serde_json::{json, Value};

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;

/// The standard base64 alphabet, no padding.
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode `next` (the next offset) as the standard-alphabet base64 of its
/// decimal ASCII digits, without padding.
pub fn encode_cursor(next: usize) -> String {
    let text = next.to_string();
    let mut out = String::new();
    for part in text.as_bytes().chunks(3) {
        let b0 = part[0];
        out.push(ALPHABET[(b0 >> 2) as usize] as char);
        let b1 = if part.len() > 1 { part[1] } else { 0 };
        out.push(ALPHABET[(((b0 & 0b11) << 4) | (b1 >> 4)) as usize] as char);
        if part.len() > 1 {
            let b2 = if part.len() > 2 { part[2] } else { 0 };
            out.push(ALPHABET[(((b1 & 0b1111) << 2) | (b2 >> 6)) as usize] as char);
            if part.len() > 2 {
                out.push(ALPHABET[(b2 & 0b111111) as usize] as char);
            }
        }
    }
    out
}

fn alphabet_value(byte: u8) -> Option<u32> {
    match byte {
        b'A'..=b'Z' => Some((byte - b'A') as u32),
        b'a'..=b'z' => Some((byte - b'a' + 26) as u32),
        b'0'..=b'9' => Some((byte - b'0' + 52) as u32),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decode a cursor produced by [`encode_cursor`]. Any character outside the
/// alphabet, an impossible length, or a value that is not decimal digits is a
/// `usage` error.
pub fn decode_cursor(cursor: &str) -> Result<usize> {
    let invalid = || Error::Usage(format!("invalid cursor {cursor:?}"));
    let bytes = cursor.as_bytes();
    if bytes.is_empty() || bytes.len() % 4 == 1 {
        return Err(invalid());
    }
    let mut decoded = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let v0 = alphabet_value(chunk[0]).ok_or_else(invalid)?;
        let v1 = alphabet_value(chunk[1]).ok_or_else(invalid)?;
        decoded.push(((v0 << 2) | (v1 >> 4)) as u8);
        if chunk.len() >= 3 {
            let v2 = alphabet_value(chunk[2]).ok_or_else(invalid)?;
            decoded.push((((v1 & 0x0f) << 4) | (v2 >> 2)) as u8);
            if chunk.len() == 4 {
                let v3 = alphabet_value(chunk[3]).ok_or_else(invalid)?;
                decoded.push((((v2 & 0x03) << 6) | v3) as u8);
            }
        }
    }
    let text = String::from_utf8(decoded).map_err(|_| invalid())?;
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    let value = text.parse::<usize>().map_err(|_| invalid())?;
    if encode_cursor(value) != cursor {
        return Err(invalid());
    }
    Ok(value)
}

/// Validate `limit` (default 50, max 200) and return it as the row count.
pub fn parse_limit(limit: Option<i64>) -> Result<usize> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT as i64);
    if !(1..=MAX_LIMIT as i64).contains(&limit) {
        return Err(Error::Usage(format!(
            "limit must be between 1 and {MAX_LIMIT}, got {limit}"
        )));
    }
    Ok(limit as usize)
}

/// Take one page from `items`: `{"items": [...], "next_cursor": <string|null>}`.
/// A cursor past the end gives empty items and a null cursor.
pub fn page<T: serde::Serialize>(
    items: Vec<T>,
    limit: Option<i64>,
    cursor: Option<&str>,
) -> Result<Value> {
    let limit = parse_limit(limit)?;
    let offset = match cursor {
        Some(cursor) => decode_cursor(cursor)?,
        None => 0,
    };
    let start = offset.min(items.len());
    let end = start.saturating_add(limit).min(items.len());
    let next_cursor = (end < items.len()).then(|| encode_cursor(end));
    let page = serde_json::to_value(&items[start..end])
        .map_err(|err| Error::Unexpected(format!("cannot serialize the page items: {err}")))?;
    Ok(json!({ "items": page, "next_cursor": next_cursor }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn page_validates_limit_and_cursor() {
        let items: Vec<usize> = (0..120).collect();

        let first = page(items.clone(), None, None).expect("first page");
        let first_items: Vec<usize> = (0..50).collect();
        assert_eq!(first["items"], json!(first_items));
        let cursor = first["next_cursor"].as_str().expect("next cursor");
        assert_eq!(decode_cursor(cursor).expect("decodes"), 50);

        for limit in [0, 201] {
            let err = page(items.clone(), Some(limit), None).unwrap_err();
            assert_eq!(err.code(), "usage");
        }
        for cursor in ["not base64!", "", "YQ", "====", "NTB", "MAB"] {
            let err = page(items.clone(), None, Some(cursor)).unwrap_err();
            assert_eq!(err.code(), "usage", "cursor {cursor:?}");
        }

        let encoded = encode_cursor(50);
        assert_eq!(encoded, "NTA");
        assert_eq!(decode_cursor(&encoded).expect("round trips"), 50);
        assert_eq!(decode_cursor(&encode_cursor(0)).expect("zero"), 0);
        assert_eq!(
            decode_cursor(&encode_cursor(123_456)).expect("big"),
            123_456
        );

        let last =
            page(items.clone(), Some(50), Some(encode_cursor(100).as_str())).expect("last page");
        assert_eq!(last["items"].as_array().expect("items").len(), 20);
        assert!(last["next_cursor"].is_null());

        let past =
            page(items.clone(), Some(10), Some(encode_cursor(500).as_str())).expect("past the end");
        assert_eq!(past["items"], json!([]));
        assert!(past["next_cursor"].is_null());
    }
}
