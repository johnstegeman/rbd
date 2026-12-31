//! bd issue metadata and `source_formula` (`convert-from-bd` design,
//! "Metadata"): the flat string map of ADR 0016 from bd's JSON object.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::metadata::{validate_key, validate_value, MAX_KEYS};

/// The key a `source_formula` sets, replacing a bd metadata entry of the
/// same name.
const FORMULA_KEY: &str = "mol.formula";

/// The flat string map of one bd record's `metadata` object, with
/// `source_formula` set as `mol.formula`.
///
/// Nested objects are flattened with `.` joining the keys, recursively, keys
/// sorted at every level; strings stay verbatim and numbers, booleans and
/// arrays render as compact JSON. `null` and an empty object produce no key.
/// A non-object `metadata` value is treated as absent. Entries failing
/// [`validate_key`] or [`validate_value`], duplicate flattened keys (first in
/// sorted order kept) and entries past [`MAX_KEYS`] are dropped and counted
/// by key name in `dropped`. The duplicate check runs after validation, so an
/// entry that fails it does not shadow a later valid entry of the same name.
/// A valid `source_formula` replaces an existing
/// `mol.formula` or fills an empty slot; when its value fails validation or
/// the map is full without `mol.formula`, it is dropped and counted as
/// `mol.formula`, keeping any metadata entry it would have replaced.
pub fn convert_metadata(
    metadata: Option<&Value>,
    source_formula: Option<&str>,
    dropped: &mut BTreeMap<String, usize>,
) -> BTreeMap<String, String> {
    let mut entries = Vec::new();
    if let Some(Value::Object(map)) = metadata {
        flatten(map, "", &mut entries);
    }
    // Stable by flattened key, so a nested and a top-level duplicate keep the
    // nested one (its parent key sorts first).
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut kept = BTreeMap::new();
    for (key, value) in entries {
        if validate_key(&key).is_err()
            || validate_value(&value).is_err()
            || kept.contains_key(&key)
            || kept.len() >= MAX_KEYS
        {
            *dropped.entry(key).or_insert(0) += 1;
        } else {
            kept.insert(key, value);
        }
    }

    if let Some(formula) = source_formula.filter(|value| !value.is_empty()) {
        if validate_value(formula).is_err() {
            *dropped.entry(FORMULA_KEY.to_string()).or_insert(0) += 1;
        } else if kept.contains_key(FORMULA_KEY) || kept.len() < MAX_KEYS {
            kept.insert(FORMULA_KEY.to_string(), formula.to_string());
        } else {
            *dropped.entry(FORMULA_KEY.to_string()).or_insert(0) += 1;
        }
    }

    kept
}

/// Flatten one JSON object's entries, keys sorted, into `(key, text)` pairs.
/// `prefix` is the joined path of the enclosing object (empty at the top).
fn flatten(map: &serde_json::Map<String, Value>, prefix: &str, out: &mut Vec<(String, String)>) {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    for key in keys {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match map.get(key) {
            Some(Value::Object(nested)) => {
                if !nested.is_empty() {
                    flatten(nested, &path, out);
                }
            }
            Some(Value::Null) | None => {}
            Some(Value::String(text)) => out.push((path, text.clone())),
            Some(other) => {
                if let Ok(text) = serde_json::to_string(other) {
                    out.push((path, text));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::convert::test_support::*;

    #[test]
    fn flattens_nested_objects_in_sorted_key_order() {
        let mut dropped = BTreeMap::new();
        let value = serde_json::json!({
            "cost": {"total": 1, "model": "opus"},
            "flag": true,
            "n": 2,
            "arr": [1, "a"],
            "nil": null,
            "empty": {}
        });
        let out = convert_metadata(Some(&value), None, &mut dropped);
        assert_eq!(
            out,
            BTreeMap::from([
                ("arr".to_string(), "[1,\"a\"]".to_string()),
                ("cost.model".to_string(), "opus".to_string()),
                ("cost.total".to_string(), "1".to_string()),
                ("flag".to_string(), "true".to_string()),
                ("n".to_string(), "2".to_string()),
            ])
        );
        assert!(dropped.is_empty());
    }

    #[test]
    fn drops_and_counts_invalid_keys_values_duplicates_and_over_cap() {
        let mut dropped = BTreeMap::new();
        let long = "x".repeat(1_025);
        let mut value = serde_json::json!({"bad key": "1", "big": long, "a": {"b": 1}, "a.b": 2});
        // 260 more valid keys k000..k259 push everything past the cap of 256.
        for i in 0..260 {
            value[format!("k{i:03}")] = serde_json::json!(i);
        }
        let out = convert_metadata(Some(&value), None, &mut dropped);
        assert_eq!(out.len(), 256);
        assert_eq!(out.get("a.b").map(String::as_str), Some("1")); // first in sorted order wins
        assert_eq!(dropped.get("bad key"), Some(&1));
        assert_eq!(dropped.get("big"), Some(&1));
        assert_eq!(dropped.get("a.b"), Some(&1)); // the top-level "a.b" duplicate
        let over: usize = dropped
            .iter()
            .filter(|(key, _)| key.starts_with('k'))
            .map(|(_, count)| *count)
            .sum();
        assert_eq!(over, 5);
    }

    #[test]
    fn source_formula_sets_mol_formula_and_wins() {
        let mut dropped = BTreeMap::new();
        let value = serde_json::json!({"mol.formula": "bd-formula", "x": "1"});
        let out = convert_metadata(Some(&value), Some("superpowers-workflow"), &mut dropped);
        assert_eq!(
            out.get("mol.formula").map(String::as_str),
            Some("superpowers-workflow")
        );
        assert_eq!(out.get("x").map(String::as_str), Some("1"));
        assert!(dropped.is_empty());
    }

    #[test]
    fn source_formula_is_dropped_when_invalid_or_map_is_full_without_it() {
        // (a) 256 valid keys, none mol.formula, plus source_formula -> dropped, counted as mol.formula
        let mut dropped = BTreeMap::new();
        let mut value = serde_json::Map::new();
        for i in 0..256 {
            value.insert(format!("k{i:03}"), serde_json::json!(i));
        }
        let out = convert_metadata(
            Some(&serde_json::Value::Object(value)),
            Some("f"),
            &mut dropped,
        );
        assert_eq!(out.len(), 256);
        assert_eq!(out.get("mol.formula"), None);
        assert_eq!(dropped.get("mol.formula"), Some(&1));
        // (b) value over 1,024 bytes with a metadata mol.formula -> metadata value kept, counted
        let mut dropped = BTreeMap::new();
        let value = serde_json::json!({"mol.formula": "keep"});
        let too_long = "y".repeat(1_025);
        let out = convert_metadata(Some(&value), Some(&too_long), &mut dropped);
        assert_eq!(out.get("mol.formula").map(String::as_str), Some("keep"));
        assert_eq!(dropped.get("mol.formula"), Some(&1));
    }

    #[test]
    fn reader_accessors() {
        // metadata: object -> Some; null, string, array, absent -> None
        let object = serde_json::json!({"k": "v"});
        let with = issue(&[("metadata", object.clone())]);
        assert_eq!(with.metadata(), Some(&object));
        assert_eq!(
            issue(&[("metadata", serde_json::Value::Null)]).metadata(),
            None
        );
        assert_eq!(
            issue(&[("metadata", serde_json::json!("x"))]).metadata(),
            None
        );
        assert_eq!(
            issue(&[("metadata", serde_json::json!([1]))]).metadata(),
            None
        );
        assert_eq!(issue(&[]).metadata(), None);

        // source_formula / await_id: "" or absent -> None
        assert_eq!(
            issue(&[("source_formula", serde_json::json!("f"))])
                .source_formula()
                .as_deref(),
            Some("f")
        );
        assert_eq!(
            issue(&[("source_formula", serde_json::json!(""))]).source_formula(),
            None
        );
        assert_eq!(
            issue(&[("source_formula", serde_json::json!(3))]).source_formula(),
            None
        );
        assert_eq!(issue(&[]).source_formula(), None);
        assert_eq!(
            issue(&[("await_id", serde_json::json!("run-1"))])
                .await_id()
                .as_deref(),
            Some("run-1")
        );
        assert_eq!(
            issue(&[("await_id", serde_json::json!(""))]).await_id(),
            None
        );
        assert_eq!(issue(&[]).await_id(), None);

        // timeout_raw: keeps json!(1800000000000) and json!("90m") raw
        let number = serde_json::json!(1_800_000_000_000_i64);
        let text = serde_json::json!("90m");
        assert_eq!(
            issue(&[("timeout", number.clone())]).timeout_raw(),
            Some(&number)
        );
        assert_eq!(
            issue(&[("timeout", text.clone())]).timeout_raw(),
            Some(&text)
        );
        assert_eq!(
            issue(&[("timeout", serde_json::Value::Null)]).timeout_raw(),
            None
        );
        assert_eq!(
            issue(&[("timeout", serde_json::json!(true))]).timeout_raw(),
            None
        );
        assert_eq!(issue(&[]).timeout_raw(), None);
    }
}
