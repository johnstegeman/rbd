//! Memories (`docs/design/remaining-commands.md` section 5): durable project
//! facts stored as `Memory/<key>.md` notes. A Memory note carries `name` (the
//! key), `updated_at` and the text in the `description` body property; it has
//! no `created_at` and no `created_by` (the owner's ruling for step 7a). A
//! memory converted from bd carries no `updated_at` at all (bd memory lines
//! have no timestamp and no "now" is invented); `remember` still sets it.

use std::collections::BTreeMap;

use relate::Connection;
use serde::Serialize;

use crate::body::escape_body_text;
use crate::error::{Error, Result};
use crate::ids::{structural_shape_reason, MAX_MEMORY_KEY_LEN};
use crate::issues::{opt_str, params, run, text};

pub use crate::ids::is_valid_key;

/// The longest Memory text, in bytes.
pub const MAX_MEMORY_BYTES: usize = 2048;

/// The longest Memory key, in characters.
pub const MAX_KEY_LEN: usize = MAX_MEMORY_KEY_LEN;

/// The room left for the `-2`..`-9` suffix on a derived-key collision: the
/// base is truncated to this many characters before the suffix is appended.
/// `convert-from-bd` shares it for the memory keys it derives.
pub(crate) const SUFFIX_BASE_LEN: usize = MAX_KEY_LEN - 2;

/// The suffixes a colliding derived key tries, in order.
const SUFFIXES: std::ops::RangeInclusive<u32> = 2..=9;

/// A Memory as `recall` and `memories` return it: the key, the full text and
/// the `updated_at` timestamp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Memory {
    pub key: String,
    pub text: String,
    pub updated_at: String,
}

/// What `remember` did: the key it stored under and whether anything changed
/// (a second `remember` of the same text under the same key is a no-op with
/// `changed: false`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RememberOutcome {
    pub key: String,
    pub changed: bool,
}

/// The key `remember` derives from `text` when no `--key` is given: lowercase
/// (folding Latin letters with diacritics to their ASCII base, so
/// `"Ünïcode — ok"` derives `unicode-ok`), replace each run of characters
/// outside `[a-z0-9]` with one `-`, keep the first 8 tokens, trim leading and
/// trailing `-`, then truncate to [`MAX_KEY_LEN`] characters at the last `-`
/// before the limit when that dash stands after character 20, else cut at the
/// limit. Text with no word to make a key from is exit 6.
pub fn derive_key(text: &str) -> Result<String> {
    let folded = fold_ascii(text);
    let mut slug = String::new();
    let mut separator = true;
    for ch in folded.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            separator = false;
        } else if !separator {
            slug.push('-');
            separator = true;
        }
    }
    if slug.ends_with('-') {
        slug.pop();
    }
    let key = slug.split('-').take(8).collect::<Vec<_>>().join("-");
    let key = truncate_key(&key, MAX_KEY_LEN);
    if key.is_empty() {
        return Err(Error::Validation(
            "the memory text has no word to make a key from".to_string(),
        ));
    }
    Ok(key)
}

/// Lowercase `text` and fold Latin letters with diacritics or ligatures to
/// their ASCII base letters. Any other character is left in place (the slug
/// pass turns it into a separator).
fn fold_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii() {
            out.push(ch);
        } else if let Some(base) = latin_base(ch) {
            out.push_str(base);
        } else {
            out.push(ch);
        }
    }
    out
}

/// The ASCII base of a lowercase Latin letter from the Latin-1 Supplement or
/// Latin Extended-A blocks, or `None` for any other character.
fn latin_base(ch: char) -> Option<&'static str> {
    Some(match ch {
        'ß' => "ss",
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ĵ' => "j",
        'ķ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' | 'ŋ' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ſ' => "s",
        'ţ' | 'ť' | 'ŧ' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        'þ' => "th",
        _ => return None,
    })
}

/// Truncate `key` to at most `max` characters: at the last `-` before the
/// limit when that dash stands after the 20th character (so a long key keeps
/// whole words), else hard-cut at the limit. `convert-from-bd` cuts the base of
/// a colliding derived memory key the same way.
pub(crate) fn truncate_key(key: &str, max: usize) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= max {
        return key.to_string();
    }
    if let Some(pos) = chars[..max].iter().rposition(|&ch| ch == '-') {
        if pos >= 20 {
            return chars[..pos].iter().collect();
        }
    }
    chars[..max].iter().collect()
}

/// Store `text` as a memory and return its key and whether anything changed.
///
/// An explicit `key` is validated (`^[a-z0-9]+(-[a-z0-9]+)*$`, at most
/// [`MAX_KEY_LEN`] characters) and stored under that key: identical text under
/// that key is a no-op with `changed: false` (`updated_at` untouched), and
/// differing text overwrites it (`updated_at` set, `changed: true`). Without a
/// key, a single word that already matches the key pattern is a usage error (exit
/// 2); otherwise the key is derived from the text. Identical text under the
/// derived key (or under a suffixed collision key) is a no-op success with
/// `changed: false`; different text under the derived key takes `-2`..`-9`
/// on the base truncated to 58 characters, then exit 6.
///
/// The limits apply to the text as it is stored: `text` is escaped by
/// [`escape_body_text`] first (ADR 0023), and the escaped text is what the
/// no-op comparison and [`MAX_MEMORY_BYTES`] check see, so re-remembering the
/// same text is a no-op. Empty text and text over [`MAX_MEMORY_BYTES`] bytes
/// are exit 6. Relate's checkpoint writes the `Memory/<key>.md` note, so no
/// filesystem call is needed here.
pub fn remember(
    conn: &mut Connection,
    text: &str,
    key: Option<&str>,
    now: &str,
) -> Result<RememberOutcome> {
    // ADR 0023: a Memory's body is its `description` property. The escape
    // runs before the checks and the comparisons, so the 2048-byte limit and
    // the no-op test both apply to the text that is stored.
    let escaped = escape_body_text(text);
    let text = escaped.as_str();
    check_text(text)?;
    match key {
        Some(key) => {
            if let Some(why) = structural_shape_reason("Memory", key) {
                return Err(Error::Validation(format!(
                    "invalid memory key {key:?}: {why}"
                )));
            }
            if let Some(memory) = read_memory(conn, key)? {
                if memory.text == text {
                    return Ok(RememberOutcome {
                        key: key.to_string(),
                        changed: false,
                    });
                }
                update_memory(conn, key, text, now)?;
            } else {
                create_memory(conn, key, text, Some(now))?;
            }
            Ok(RememberOutcome {
                key: key.to_string(),
                changed: true,
            })
        }
        None => {
            if is_valid_key(text.trim()) {
                return Err(Error::Usage(
                    "give an explicit --key to store a single word".to_string(),
                ));
            }
            let base = derive_key(text)?;
            match read_memory(conn, &base)? {
                Some(memory) if memory.text == text => {
                    return Ok(RememberOutcome {
                        key: base,
                        changed: false,
                    });
                }
                Some(_) => {}
                None => {
                    create_memory(conn, &base, text, Some(now))?;
                    return Ok(RememberOutcome {
                        key: base,
                        changed: true,
                    });
                }
            }
            let suffix_base = truncate_key(&base, SUFFIX_BASE_LEN);
            for suffix in SUFFIXES {
                let candidate = format!("{suffix_base}-{suffix}");
                match read_memory(conn, &candidate)? {
                    Some(memory) if memory.text == text => {
                        return Ok(RememberOutcome {
                            key: candidate,
                            changed: false,
                        });
                    }
                    Some(_) => continue,
                    None => {
                        create_memory(conn, &candidate, text, Some(now))?;
                        return Ok(RememberOutcome {
                            key: candidate,
                            changed: true,
                        });
                    }
                }
            }
            Err(Error::Validation(format!(
                "memory key {base:?} is taken and its -2 to -9 suffixes are all in use"
            )))
        }
    }
}

/// One memory by exact key; a missing key is exit 3.
pub fn recall(conn: &mut Connection, key: &str) -> Result<Memory> {
    read_memory(conn, key)?.ok_or_else(|| Error::NotFound(format!("memory {key} not found")))
}

/// Every memory, newest `updated_at` first, then key. With `query`, only
/// memories whose key or text contains it, case-insensitively.
pub fn list_memories(conn: &mut Connection, query: Option<&str>) -> Result<Vec<Memory>> {
    let (cypher, bound) = match query {
        Some(query) => (
            "MATCH (m:Memory) \
             WHERE toLower(m.name) CONTAINS $q OR toLower(m.description) CONTAINS $q \
             RETURN m.name, m.description, m.updated_at",
            params(&[("q", text(&query.to_lowercase()))]),
        ),
        None => (
            "MATCH (m:Memory) RETURN m.name, m.description, m.updated_at",
            BTreeMap::new(),
        ),
    };
    let rows = run(conn, cypher, bound)?;
    let mut memories: Vec<Memory> = rows
        .rows
        .iter()
        .map(|row| Memory {
            key: row.first().and_then(opt_str).unwrap_or_default(),
            text: row.get(1).and_then(opt_str).unwrap_or_default(),
            updated_at: row.get(2).and_then(opt_str).unwrap_or_default(),
        })
        .collect();
    memories.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.key.cmp(&b.key))
    });
    Ok(memories)
}

/// Delete one memory by exact key; a missing key is exit 3. Relate's
/// checkpoint removes the `Memory/<key>.md` note along with the node.
pub fn forget(conn: &mut Connection, key: &str) -> Result<()> {
    if read_memory(conn, key)?.is_none() {
        return Err(Error::NotFound(format!("memory {key} not found")));
    }
    run(
        conn,
        "MATCH (m:Memory {name: $key}) DETACH DELETE m",
        params(&[("key", text(key))]),
    )?;
    Ok(())
}

fn check_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(Error::Validation(
            "memory text must not be blank".to_string(),
        ));
    }
    if text.len() > MAX_MEMORY_BYTES {
        return Err(Error::Validation(format!(
            "memory text is {} bytes, over the {MAX_MEMORY_BYTES}-byte limit",
            text.len()
        )));
    }
    Ok(())
}

/// One memory by exact key, or `None` when no `Memory` node has that name.
fn read_memory(conn: &mut Connection, key: &str) -> Result<Option<Memory>> {
    let rows = run(
        conn,
        "MATCH (m:Memory {name: $key}) RETURN m.description, m.updated_at",
        params(&[("key", text(key))]),
    )?;
    Ok(rows.rows.first().map(|row| Memory {
        key: key.to_string(),
        text: row.first().and_then(opt_str).unwrap_or_default(),
        updated_at: row.get(1).and_then(opt_str).unwrap_or_default(),
    }))
}

/// Write one new `Memory` note. `now` is the `updated_at` timestamp when
/// `Some`; a conversion passes `None` so the converted note carries no
/// `updated_at` at all (bd memory lines have no timestamp and no "now" is
/// invented). The body is escaped by [`escape_body_text`] here too (ADR 0023):
/// `remember` already escaped it, and a conversion may not have — the escape
/// is idempotent, so binding the escaped text covers both callers.
pub(crate) fn create_memory(
    conn: &mut Connection,
    key: &str,
    body: &str,
    now: Option<&str>,
) -> Result<()> {
    let mut bound = params(&[("key", text(key)), ("text", text(&escape_body_text(body)))]);
    let cypher = match now {
        Some(now) => {
            bound.insert("updated_at".to_string(), text(now));
            "CREATE (:Memory {name: $key, updated_at: $updated_at, description: $text})"
        }
        None => "CREATE (:Memory {name: $key, description: $text})",
    };
    run(conn, cypher, bound)?;
    Ok(())
}

/// Overwrite one memory's body. ADR 0023: the body is escaped at the bind, as
/// in [`create_memory`]; the escape is idempotent.
fn update_memory(conn: &mut Connection, key: &str, body: &str, now: &str) -> Result<()> {
    run(
        conn,
        "MATCH (m:Memory {name: $key}) \
         SET m.description = $text, m.updated_at = $updated_at",
        params(&[
            ("key", text(key)),
            ("updated_at", text(now)),
            ("text", text(&escape_body_text(body))),
        ]),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_key_follows_the_table() {
        assert_eq!(
            derive_key("Fix the flaky test").unwrap(),
            "fix-the-flaky-test"
        );
        assert_eq!(derive_key("Ünïcode — ok").unwrap(), "unicode-ok");
        assert_eq!(
            derive_key("one two three four five six seven eight nine").unwrap(),
            "one-two-three-four-five-six-seven-eight"
        );
        assert_eq!(derive_key(&"a".repeat(70)).unwrap(), "a".repeat(60));
    }

    #[test]
    fn derive_key_trims_and_collapses_separators() {
        assert_eq!(
            derive_key("  fix   the\tflaky\ntest  ").unwrap(),
            "fix-the-flaky-test"
        );
        assert_eq!(derive_key("release-1.0").unwrap(), "release-1-0");
        assert_eq!(derive_key("ALREADY UPPER").unwrap(), "already-upper");
    }

    #[test]
    fn derive_key_truncates_at_a_word_boundary_after_20_chars() {
        let token = "abcdefghi";
        let text = (0..8).map(|_| token).collect::<Vec<_>>().join(" ");
        let expected = (0..6).map(|_| token).collect::<Vec<_>>().join("-");
        assert_eq!(derive_key(&text).unwrap(), expected);
        // A suffix base is truncated to 58 with the same rule.
        assert_eq!(
            truncate_key(&expected, SUFFIX_BASE_LEN),
            (0..5).map(|_| token).collect::<Vec<_>>().join("-")
        );
    }

    #[test]
    fn derive_key_rejects_text_with_no_word() {
        for empty in ["", "   ", "---", "!!!"] {
            let err = derive_key(empty).expect_err("no key");
            assert_eq!(err.exit_code(), 6, "{empty:?}: {err:?}");
        }
    }

    #[test]
    fn the_key_limits_are_the_documented_ones() {
        assert_eq!(MAX_MEMORY_BYTES, 2048);
        assert_eq!(MAX_KEY_LEN, 60);
        assert!(is_valid_key("fix-the-flaky-test"));
        assert!(is_valid_key(&"a".repeat(60)));
        assert!(!is_valid_key(&"a".repeat(61)));
        assert!(!is_valid_key("Bad Key"));
    }
}
