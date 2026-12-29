//! Issue and gate metadata (`docs/superpowers/specs/2026-12-29-issue-write-path-design.md`):
//! a flat string map on an `Issue` or a `Gate` node, stored one property per
//! key named `meta.<key>`. Keys match `^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*$`
//! and are at most 128 bytes; values are UTF-8 strings of at most 1,024 bytes;
//! a node holds at most 256 keys. A key that fails the regex, an oversized
//! key or value, and the 256-key limit are validation errors (exit 6); setting
//! and removing the same key in one call is a usage error (exit 2).
//!
//! No key ever enters Cypher text: writes go through a `Value::Map` parameter
//! (`SET n += $props`, a removed key mapped to `Value::Null`) and reads pick
//! the `meta.` prefix out of `properties(n)`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use relate::{Value, ValueMap};

use crate::error::{Error, Result};

/// The most metadata keys one node may hold.
pub const MAX_KEYS: usize = 256;

/// The longest metadata key, in bytes.
pub const MAX_KEY_BYTES: usize = 128;

/// The longest metadata value, in UTF-8 bytes.
pub const MAX_VALUE_BYTES: usize = 1024;

/// The property-name prefix every metadata entry carries.
const PREFIX: &str = "meta.";

/// Validate one metadata key: the dotted segment regex and the 128-byte
/// limit, both `Error::Validation` (exit 6).
pub fn validate_key(key: &str) -> Result<()> {
    if key.len() > MAX_KEY_BYTES {
        return Err(Error::Validation(format!(
            "metadata key is {} bytes; the limit is {MAX_KEY_BYTES}",
            key.len()
        )));
    }
    if !valid_key(key) {
        return Err(Error::Validation(format!(
            "invalid metadata key {key:?}: expected [A-Za-z0-9_-]+ separated by dots"
        )));
    }
    Ok(())
}

/// True for `^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*$`: dot-separated non-empty
/// segments of ASCII letters, digits, `_` and `-`.
fn valid_key(key: &str) -> bool {
    let mut segment = 0usize;
    for ch in key.chars() {
        if ch == '.' {
            if segment == 0 {
                return false;
            }
            segment = 0;
        } else if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            segment += 1;
        } else {
            return false;
        }
    }
    segment > 0
}

/// Validate one metadata value: at most 1,024 UTF-8 bytes,
/// `Error::Validation` (exit 6). The limit counts bytes, not characters.
pub fn validate_value(value: &str) -> Result<()> {
    if value.len() > MAX_VALUE_BYTES {
        return Err(Error::Validation(format!(
            "metadata value is {} bytes; the limit is {MAX_VALUE_BYTES}",
            value.len()
        )));
    }
    Ok(())
}

/// Validate a call's set and remove lists without touching a node: every key
/// and value passes its own check (exit 6), and no key appears in both lists
/// (`Error::Usage`, exit 2). `apply` calls this too, and callers that must
/// report a bad request before resolving an id call it first.
pub(crate) fn validate_request(set: &[(String, String)], remove: &[String]) -> Result<()> {
    let set_keys: BTreeSet<&str> = set.iter().map(|(key, _)| key.as_str()).collect();
    for key in remove {
        if set_keys.contains(key.as_str()) {
            return Err(Error::Usage(format!(
                "metadata key {key:?} is both set and removed in one call"
            )));
        }
    }
    for (key, value) in set {
        validate_key(key)?;
        validate_value(value)?;
    }
    for key in remove {
        validate_key(key)?;
    }
    Ok(())
}

/// Apply a call's set and remove lists to the node's current map and enforce
/// the limits.
///
/// A set is refused (`Error::Validation`, exit 6) only when the result would
/// hold more than [`MAX_KEYS`] keys **and** the result holds more keys than
/// the current map: removing a key and adding one, and overwriting an
/// existing key, are allowed on a node a merge pushed over the limit.
pub fn apply(
    current: &BTreeMap<String, String>,
    set: &[(String, String)],
    remove: &[String],
) -> Result<BTreeMap<String, String>> {
    validate_request(set, remove)?;
    let mut next = current.clone();
    for key in remove {
        next.remove(key);
    }
    for (key, value) in set {
        next.insert(key.clone(), value.clone());
    }
    if next.len() > MAX_KEYS && next.len() > current.len() {
        return Err(Error::Validation(format!(
            "metadata holds {} keys; the limit is {MAX_KEYS}",
            next.len()
        )));
    }
    Ok(next)
}

/// The `meta.<key>` properties of a node's `properties(n)` map as a flat
/// string map. A key whose property value is not a string, and `meta.` with
/// an empty suffix, are skipped.
pub fn from_properties(props: &Value) -> BTreeMap<String, String> {
    let mut metadata = BTreeMap::new();
    let Value::Map(map) = props else {
        return metadata;
    };
    for (key, value) in map.iter() {
        let Some(key) = key.strip_prefix(PREFIX) else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        if let Value::String(text) = value {
            metadata.insert(key.to_string(), text.to_string());
        }
    }
    metadata
}

/// The `SET n += $props` map that moves a node from `current` to `desired`:
/// every added or changed key as `meta.<key>` → its string value, and every
/// key `desired` no longer holds as `meta.<key>` → `Null` (relate removes the
/// property on null).
pub(crate) fn diff_props(
    current: &BTreeMap<String, String>,
    desired: &BTreeMap<String, String>,
) -> ValueMap {
    let mut props = ValueMap::new();
    for key in current.keys() {
        if !desired.contains_key(key) {
            props.insert(prop_name(key), Value::Null);
        }
    }
    for (key, value) in desired {
        if current.get(key) != Some(value) {
            props.insert(prop_name(key), Value::String(Arc::from(value.as_str())));
        }
    }
    props
}

/// The property name a metadata key is stored under.
fn prop_name(key: &str) -> String {
    format!("{PREFIX}{key}")
}
