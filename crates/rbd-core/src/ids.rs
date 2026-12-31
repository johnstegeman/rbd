//! Issue ids (implementation spec section 4): `<prefix>-<hash>`, lowercase
//! base 36 of a SHA-256 digest of title, creation time and a random nonce,
//! with children `<parent>.<n>`.
//!
//! The hash length adapts to the issue count: the smallest `L >= 4` with
//! `36^L >= 1000 * (issues + 1)`, so ids stay short in small stores and grow
//! before cross-clone collisions become likely (sync detects same-id add/add;
//! step 6). A local collision with an existing id still grows `L` by one.

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// The longest id rbd will write (spec section 4).
pub const MAX_ID_LEN: usize = 64;

/// The shortest hash part of an id rbd mints (ADR 0005).
pub const MIN_HASH_LEN: usize = 4;

/// The shortest hash part of an *existing* id the shape checks accept:
/// validation is looser than minting so bd ids with 3-character hashes
/// (ADR 0014) stay valid in a converted store. [`MIN_HASH_LEN`] stays the floor
/// for every id rbd mints.
pub const MIN_VALID_HASH_LEN: usize = 3;
/// The length, in characters, of the hash in a Gate or Comment id.
pub const SHORT_ID_LEN: usize = 8;

/// The length of the left-padded base-36 SHA-256 digest that id hashes are
/// cut from.
pub(crate) const PADDED_BASE36_LEN: usize = 50;
/// The base-36 alphabet (lowercase, so ids stay lowercase).
const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// Check an id against `^[a-z0-9][a-z0-9.-]*$` and the 64-character limit.
/// Every id is validated before any write: relate treats a key containing `/`
/// as a subdirectory and fails a case-only collision at checkpoint.
pub fn validate_id(id: &str) -> Result<()> {
    match id_shape_reason(id) {
        Some(why) => Err(invalid(id, why)),
        None => Ok(()),
    }
}

/// Why `id` is not a well-formed id, or `None` when it is.
pub fn id_shape_reason(id: &str) -> Option<&'static str> {
    let mut chars = id.chars();
    let first = match chars.next() {
        Some(first) => first,
        None => return Some("empty"),
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return Some("must start with a lowercase letter or digit");
    }
    for ch in chars {
        let ok = ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '.' || ch == '-';
        if !ok {
            return Some("only lowercase letters, digits, `.` and `-` are allowed");
        }
    }
    if id.chars().count() > MAX_ID_LEN {
        return Some("longer than 64 characters");
    }
    None
}

/// The longest store prefix rbd accepts (ADR 0017): one or more segments of
/// `[a-z0-9]+` joined by single dashes, at most this many characters. The `32`
/// in [`prefix_reason`]'s length reason tracks this constant (the reason is a
/// `&'static str`, so it cannot interpolate it).
pub const MAX_PREFIX_LEN: usize = 32;

/// Why `prefix` is not a valid store prefix, or `None` when it is: one or more
/// segments of `[a-z0-9]+` joined by single dashes, at most [`MAX_PREFIX_LEN`]
/// characters, and not reserved — the whole prefix `gate` or `cmt`, or any
/// prefix whose last dash segment is `w` (ADR 0017).
pub fn prefix_reason(prefix: &str) -> Option<&'static str> {
    if prefix.is_empty() {
        return Some("the prefix is empty");
    }
    if !prefix.chars().all(|ch| is_base36(ch) || ch == '-') {
        return Some("a prefix uses only lowercase letters, digits and `-`");
    }
    if prefix.starts_with('-') || prefix.ends_with('-') || prefix.contains("--") {
        return Some("a prefix has no empty `-` segments");
    }
    if prefix.chars().count() > MAX_PREFIX_LEN {
        return Some("a prefix is longer than 32 characters");
    }
    if prefix == "gate" {
        return Some("the prefix `gate` is reserved");
    }
    if prefix == "cmt" {
        return Some("the prefix `cmt` is reserved");
    }
    if prefix.rsplit('-').next() == Some("w") {
        return Some("a prefix may not end in `w`");
    }
    None
}

/// What an id names: the label of the note it can be (ADR 0017).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdKind {
    Issue,
    Wisp,
    Gate,
    Comment,
}

/// The parts of a well-formed id, parsed from the right by [`parse_id`].
#[derive(Debug, PartialEq, Eq)]
pub struct IdShape<'a> {
    /// What the id names.
    pub kind: IdKind,
    /// Issue and Wisp: the prefix part; Gate and Comment: `gate` or `cmt`.
    pub prefix: &'a str,
    /// The lowercase base-36 hash, without any child suffix.
    pub hash: &'a str,
    /// Issue only: the `.1` / `.1.2` suffix, dot included.
    pub child: Option<&'a str>,
}

/// Parse `name` from the right into the one label its parts describe (ADR
/// 0017), or return the reason it is not a well-formed id of any kind.
///
/// In order: the charset and [`MAX_ID_LEN`] check ([`id_shape_reason`]); the
/// short `gate-<8>` and `cmt-<8>` ids; then the last dash segment is the hash,
/// with any dotted child suffix stripped, and the rest the prefix part. A
/// prefix part whose last dash segment is `w` makes the id a Wisp with the
/// prefix without that `-w`, which may not carry a child suffix; otherwise it
/// is an Issue. A prefix part of exactly `gate` or `cmt` (which the exact
/// short-id check above did not accept) is refused with a reason naming that
/// shape, not by [`prefix_reason`]; any other prefix part must pass
/// [`prefix_reason`] and its reason is returned on failure. There is no
/// hash-length floor here: the label checks apply their own floors.
pub fn parse_id(name: &str) -> std::result::Result<IdShape<'_>, &'static str> {
    if let Some(reason) = id_shape_reason(name) {
        return Err(reason);
    }
    for (kind, prefix) in [(IdKind::Gate, "gate"), (IdKind::Comment, "cmt")] {
        let Some(hash) = name
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_prefix('-'))
        else {
            continue;
        };
        if hash.chars().count() == SHORT_ID_LEN && hash.chars().all(is_base36) {
            return Ok(IdShape {
                kind,
                prefix,
                hash,
                child: None,
            });
        }
    }
    let Some((head, tail)) = name.rsplit_once('-') else {
        return Err("an id has no prefix");
    };
    let (hash, child) = match tail.find('.') {
        Some(dot) => (&tail[..dot], Some(&tail[dot..])),
        None => (tail, None),
    };
    if hash.is_empty() || !hash.chars().all(is_base36) {
        return Err("the hash is not lowercase base 36");
    }
    if head == "w" || head.ends_with("-w") {
        if child.is_some() {
            return Err("a Wisp id has no child suffix");
        }
        // `head == "w"` leaves an empty prefix, which `prefix_reason` refuses.
        let prefix = head.strip_suffix("-w").unwrap_or("");
        if let Some(reason) = prefix_reason(prefix) {
            return Err(reason);
        }
        return Ok(IdShape {
            kind: IdKind::Wisp,
            prefix,
            hash,
            child: None,
        });
    }
    // A `gate-` or `cmt-` head that the exact short-id check above did not
    // accept is a wrong-length Gate or Comment id, not a reserved prefix.
    if head == "gate" {
        return Err("a Gate id is gate-<8>");
    }
    if head == "cmt" {
        return Err("a Comment id is cmt-<8>");
    }
    if let Some(reason) = prefix_reason(head) {
        return Err(reason);
    }
    Ok(IdShape {
        kind: IdKind::Issue,
        prefix: head,
        hash,
        child,
    })
}

/// Split a wisp abbreviation argument — `w-<hash>`, `-w-<hash>` or
/// `<partial>-w-<hash>` — into its prefix part, empty for the first two forms,
/// and its hash abbreviation. The `-w-` split is tried first from the right, so
/// `w-a-w-8qpl` reads as partial `w-a` and hash `8qpl`; the `w-<hash>` form is
/// tried only when there is no acceptable `-w-` split. `None` unless the hash
/// part is non-empty lowercase base 36 with no `-`.
pub fn wisp_suffix(input: &str) -> Option<(&str, &str)> {
    let is_hash = |hash: &str| !hash.is_empty() && hash.chars().all(is_base36);
    if let Some((prefix_part, hash)) = input.rsplit_once("-w-") {
        if is_hash(hash) {
            return Some((prefix_part, hash));
        }
    }
    let hash = input.strip_prefix("w-")?;
    if !is_hash(hash) {
        return None;
    }
    Some(("", hash))
}

/// The longest Memory key (`docs/design/remaining-commands.md` section 1).
pub const MAX_MEMORY_KEY_LEN: usize = 60;

/// Why `name` is not an id of `label` with the structural shape it requires,
/// with a Wisp's hash checked at `hash_floor`: `None` when `name` has the
/// right form.
///
/// - `Issue`, `Wisp`, `Gate` and `Comment`: [`parse_id`] must succeed and its
///   kind must be the label's, otherwise the reason names the kind `name`
///   actually parsed as (`an Issue id`, `a Wisp id`, `a Gate id`,
///   `a Comment id`). The prefix part is checked by [`parse_id`]'s per-kind
///   grammar only; the store's prefix is [`label_shape_reason`]'s job.
/// - `Wisp`: a hash of at least `hash_floor` characters. The Wisp floor is
///   structural; an `Issue`'s is the validation rule [`label_shape_reason`]
///   applies, because a converted bd store's 3-character Issue hash (ADR 0014)
///   stays valid forever and the merge driver accepts it.
/// - `Memory`: a slug key, `^[a-z0-9]+(-[a-z0-9]+)*$`, of at most 60
///   characters.
/// - any other label: `Some("unknown label")`.
fn shape_reason(label: &str, name: &str, hash_floor: usize) -> Option<&'static str> {
    if label == "Memory" {
        return memory_key_shape_reason(name);
    }
    let shape = match parsed_for_label(label, name) {
        Ok(shape) => shape,
        Err(reason) => return Some(reason),
    };
    if shape.kind == IdKind::Wisp && shape.hash.chars().count() < hash_floor {
        return Some("the hash is too short");
    }
    None
}

/// Parse `name` as a `label` id: [`parse_id`] supplies the kind verdict and
/// the prefix grammar, and the label must name that kind. `Memory` is not an
/// id shape and comes back as `unknown label`.
fn parsed_for_label<'a>(
    label: &str,
    name: &'a str,
) -> std::result::Result<IdShape<'a>, &'static str> {
    let kind = match label {
        "Issue" => IdKind::Issue,
        "Wisp" => IdKind::Wisp,
        "Gate" => IdKind::Gate,
        "Comment" => IdKind::Comment,
        _ => return Err("unknown label"),
    };
    let shape = parse_id(name)?;
    if shape.kind != kind {
        return Err(kind_reason(shape.kind));
    }
    Ok(shape)
}

/// How a label check names the kind `name` parsed as when the note's label is
/// another one.
fn kind_reason(kind: IdKind) -> &'static str {
    match kind {
        IdKind::Issue => "an Issue id",
        IdKind::Wisp => "a Wisp id",
        IdKind::Gate => "a Gate id",
        IdKind::Comment => "a Comment id",
    }
}

/// The structural shape an id must have for its label, independent of the
/// store's prefix and its adaptive hash length: `None` when `name` has the
/// right form. See [`shape_reason`] for the per-label rules.
///
/// This is the minting-shape check (`MIN_HASH_LEN`); the validation shape check
/// [`label_shape_reason`] accepts a 3-character hash ([`MIN_VALID_HASH_LEN`]).
pub fn structural_shape_reason(label: &str, name: &str) -> Option<&'static str> {
    shape_reason(label, name, MIN_HASH_LEN)
}

/// Why `name` is not a valid id for `label` in a store whose prefix is
/// `prefix`, or `None` when the id is valid: the structural shape of
/// [`shape_reason`] with an `Issue` or `Wisp` hash checked at the validation
/// floor [`MIN_VALID_HASH_LEN`] (not the minting floor [`MIN_HASH_LEN`]), then
/// for `Issue` and `Wisp` the parsed prefix ([`parse_id`]) must be the store's
/// prefix.
/// ADR 0005 mints an id at the length the store needed when it was created
/// and never lengthens one, and ADR 0014 accepts a
/// converted bd id's 3-character hash, so a shorter pre-existing hash stays
/// valid forever. Nothing that mints ids uses this floor: minting keeps
/// [`MIN_HASH_LEN`].
pub fn label_shape_reason(label: &str, name: &str, prefix: &str) -> Option<&'static str> {
    if let Some(reason) = shape_reason(label, name, MIN_VALID_HASH_LEN) {
        return Some(reason);
    }
    match label {
        "Issue" | "Wisp" => match parsed_for_label(label, name) {
            Ok(shape) => {
                if shape.prefix != prefix {
                    return Some("the prefix is not the store's prefix");
                }
                // A child id's `.n` suffix is not part of the hash: the floor
                // counts the hash itself (`parse_id` stripped the suffix). Only
                // an `Issue` is checked here: `shape_reason` applied the Wisp
                // floor above.
                if shape.kind == IdKind::Issue && shape.hash.chars().count() < MIN_VALID_HASH_LEN {
                    return Some("the hash is too short");
                }
                None
            }
            Err(reason) => Some(reason),
        },
        _ => None,
    }
}

/// True for a lowercase base-36 character: an ASCII digit or lowercase letter.
fn is_base36(ch: char) -> bool {
    ch.is_ascii_lowercase() || ch.is_ascii_digit()
}

/// True when `key` is a valid Memory key: `^[a-z0-9]+(-[a-z0-9]+)*$` and at
/// most [`MAX_MEMORY_KEY_LEN`] characters.
pub fn is_valid_key(key: &str) -> bool {
    memory_key_shape_reason(key).is_none()
}

/// Why `name` is not a Memory key: `^[a-z0-9]+(-[a-z0-9]+)*$` and at most
/// [`MAX_MEMORY_KEY_LEN`] characters.
fn memory_key_shape_reason(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("a Memory key is empty");
    }
    if name.chars().count() > MAX_MEMORY_KEY_LEN {
        return Some("a Memory key is longer than 60 characters");
    }
    // Every segment must be non-empty: a key starts with one and only a digit
    // or letter may follow a `-`.
    let mut after_dash = true;
    for ch in name.chars() {
        if ch == '-' {
            if after_dash {
                return Some("a Memory key has no empty `-` segments");
            }
            after_dash = true;
        } else if is_base36(ch) {
            after_dash = false;
        } else {
            return Some("a Memory key uses only lowercase letters, digits and `-`");
        }
    }
    if after_dash {
        return Some("a Memory key does not end with `-`");
    }
    None
}
/// The hash part of an id ([`parse_id`]): for an Issue, the hash and any child
/// suffix — `pi-rex-8qpl.1` gives `8qpl.1` and `rbd-8qpl` gives `8qpl`; for a
/// Wisp, `w-<hash>` — `rbd-w-8qpl` and `pi-rex-w-8qpl` both give `w-8qpl`.
/// Anything else (Gate and Comment ids, and strings that are not ids) keeps the
/// textual fallback: everything after the first `-`, or the whole string when
/// there is no `-`. The bare-hash lookup runs over both Issues and Wisps
/// (`resolve_endpoint` lists them together), so a Wisp's `w-<hash>` keeps a
/// bare hash's resolution for existing single-segment wisps unchanged (ruling 4)
/// while a bare argument can never reach a wisp through a dashed prefix:
/// `rex` must not match `pi-rex-w-8qpl`.
pub fn hash_part(id: &str) -> &str {
    if let Ok(shape) = parse_id(id) {
        match shape.kind {
            IdKind::Issue => {
                // `shape.hash` is a slice of `id` and an id parses from the
                // right, so the hash and its child suffix end the string.
                let tail = shape.hash.len() + shape.child.map_or(0, str::len);
                return &id[id.len() - tail..];
            }
            IdKind::Wisp => {
                // A Wisp id is `<prefix>-w-<hash>`; `parse_id` guarantees an
                // ASCII charset, so `hash.len() + 2` is a char boundary.
                return &id[id.len() - (shape.hash.len() + 2)..];
            }
            IdKind::Gate | IdKind::Comment => {}
        }
    }
    match id.split_once('-') {
        Some((_, hash)) => hash,
        None => id,
    }
}

/// The prefix a conversion report names for a bd id: the prefix [`parse_id`]
/// splits from a well-formed id, otherwise the text before the first `-` when
/// that is non-empty, or the whole id when there is no `-` or the id starts
/// with `-`. The report still names the export's prefix
/// when the id itself cannot be kept ([`label_shape_reason`]).
pub fn report_prefix(id: &str) -> &str {
    if let Ok(shape) = parse_id(id) {
        return shape.prefix;
    }
    match id.split_once('-') {
        Some((prefix, _)) if !prefix.is_empty() => prefix,
        _ => id,
    }
}

fn invalid(id: &str, why: &str) -> Error {
    Error::Validation(format!("invalid id {id:?}: {why}"))
}

/// The hash length for a store with `issue_count` existing issues: the
/// smallest `L >= 4` with `36^L >= 1000 * (issue_count + 1)`.
pub fn hash_length(issue_count: u64) -> usize {
    let target = 1_000u128 * (issue_count as u128 + 1);
    let mut length = MIN_HASH_LEN;
    let mut space = 36u128.pow(MIN_HASH_LEN as u32);
    while space < target {
        length += 1;
        space = space.saturating_mul(36);
    }
    length
}

/// Generate a new top-level id: `<prefix>-<hash>` where the hash is the
/// low-order `L` characters of the base-36 SHA-256 digest of title, creation
/// time and nonce: the last `L` characters of the 50-character left-padded
/// encoding, which are uniform over all 36 values (the leading characters of a
/// 256-bit number are not — the first digit is only 0-6, so taking from the
/// front shrinks the space about fivefold). `L` comes from [`hash_length`] and
/// grows by one on a collision, extending the hash to the left. The prefix
/// comes from `config.yaml` and is already validated.
pub fn generate_id(
    prefix: &str,
    title: &str,
    created_at: &str,
    nonce: &[u8; 16],
    issue_count: u64,
    exists: &dyn Fn(&str) -> Result<bool>,
) -> Result<String> {
    generate_hashed_id(
        prefix,
        "",
        title,
        created_at,
        nonce,
        hash_length(issue_count),
        exists,
    )
}

/// Generate a new wisp id: `<prefix>-w-<hash>`, the [`generate_id`] algorithm
/// with the hash length counted over the existing wisps and room for the `-w-`
/// infix inside [`MAX_ID_LEN`].
pub fn generate_wisp_id(
    prefix: &str,
    title: &str,
    created_at: &str,
    nonce: &[u8; 16],
    wisp_count: u64,
    exists: &dyn Fn(&str) -> Result<bool>,
) -> Result<String> {
    generate_hashed_id(
        prefix,
        "w-",
        title,
        created_at,
        nonce,
        hash_length(wisp_count),
        exists,
    )
}

/// The shared id generator behind [`generate_id`] and [`generate_wisp_id`]:
/// `<prefix>-<tag><hash>`, where the hash is the low-order `length`
/// characters of the base-36 SHA-256 digest of title, creation time and nonce
/// (see [`generate_id`]). `length` comes from [`hash_length`] and grows by one
/// on a collision, extending the hash to the left.
fn generate_hashed_id(
    prefix: &str,
    tag: &str,
    title: &str,
    created_at: &str,
    nonce: &[u8; 16],
    start_length: usize,
    exists: &dyn Fn(&str) -> Result<bool>,
) -> Result<String> {
    let max_hash = max_hash_len(prefix, tag);
    let mut length = start_length;
    let mut attempt: u32 = 0;
    loop {
        let digits = digest_base36(title, created_at, nonce, attempt);
        while length <= digits.len() {
            if length > max_hash {
                return Err(Error::Validation(format!(
                    "cannot generate a unique id for prefix {prefix:?} within {MAX_ID_LEN} characters"
                )));
            }
            let start = digits.len() - length;
            let candidate = format!("{prefix}-{tag}{}", &digits[start..]);
            if !exists(&candidate)? {
                return Ok(candidate);
            }
            length += 1;
        }
        // The digest ran out of characters: hash again with the next attempt.
        attempt += 1;
        // Start the new digest at the width it would have grown to.
        length = length.min(digits.len());
    }
}

/// The longest hash that still fits in [`MAX_ID_LEN`] beside `prefix-` and
/// `tag`: the one home of the `MAX_ID_LEN` arithmetic for minted ids, shared
/// with the `convert-from-bd` id planner.
pub(crate) fn max_hash_len(prefix: &str, tag: &str) -> usize {
    MAX_ID_LEN
        .saturating_sub(prefix.chars().count())
        .saturating_sub(1 + tag.chars().count())
}
/// The next child id, `<parent>.<n>`: `n` is the largest existing child
/// number plus one (1 when there are no children yet). Ids longer than 64
/// characters are refused.
pub fn child_id(parent_id: &str, existing_children: &[String]) -> Result<String> {
    let mut highest: u64 = 0;
    for child in existing_children {
        let Some(rest) = child.strip_prefix(parent_id) else {
            continue;
        };
        let Some(rest) = rest.strip_prefix('.') else {
            continue;
        };
        // Only plain numbers count as siblings; `<parent>.1.2` is a grandchild.
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(number) = rest.parse::<u64>() {
                highest = highest.max(number);
            }
        }
    }
    let next = highest
        .checked_add(1)
        .ok_or_else(|| Error::Validation(format!("child numbering for {parent_id} overflowed")))?;
    let candidate = format!("{parent_id}.{next}");
    let length = candidate.chars().count();
    if length > MAX_ID_LEN {
        return Err(Error::Validation(format!(
            "child id {candidate:?} would be {length} characters, over the {MAX_ID_LEN}-character limit"
        )));
    }
    validate_id(&candidate)?;
    Ok(candidate)
}

/// A 16-byte random nonce for one id: random per-thread seed keys from the
/// standard library mixed with the clock, process id and a counter. Not a
/// secret; only enough to make two creates of the same title differ.
pub fn random_nonce() -> [u8; 16] {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    let mut out = [0u8; 16];
    for half in 0..2u64 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(pid);
        hasher.write_u128(nanos);
        hasher.write_u64(counter);
        hasher.write_u64(half);
        out[half as usize * 8..(half as usize + 1) * 8]
            .copy_from_slice(&hasher.finish().to_le_bytes());
    }
    out
}

/// The base-36 form of the SHA-256 digest of title, creation time, nonce and
/// attempt, left-padded to [`PADDED_BASE36_LEN`] characters so slices of any
/// length are stable.
fn digest_base36(title: &str, created_at: &str, nonce: &[u8; 16], attempt: u32) -> String {
    let mut hasher = Sha256::new();
    hasher.update(title.as_bytes());
    hasher.update([0u8]);
    hasher.update(created_at.as_bytes());
    hasher.update([0u8]);
    hasher.update(nonce);
    hasher.update(attempt.to_be_bytes());
    let digest = hasher.finalize();
    padded_base36(&digest)
}

/// The base-36 form of a digest, left-padded to [`PADDED_BASE36_LEN`]
/// characters so slices of any length are stable.
fn padded_base36(bytes: &[u8]) -> String {
    let encoded = base36(bytes);
    format!("{:0>width$}", encoded, width = PADDED_BASE36_LEN)
}

/// The base-36 SHA-256 digest of a domain-separated tuple of parts, cut to its
/// last `length` characters. Each part's bytes are hashed with one `0u8`
/// separator before every part after the first, and when `attempt > 0` the
/// digest also covers a `0u8` and the big-endian attempt bytes, so attempts
/// differ. The length is clamped to at least one and at most the padded
/// digest's length.
///
/// A part must not contain a NUL byte: the `0u8` separator is what makes the
/// encoding of the tuple injective, so a part with a NUL in it could be made
/// to hash like a different tuple (no bd id or tag does).
pub(crate) fn domain_digest_suffix(parts: &[&str], attempt: u32, length: usize) -> String {
    let mut hasher = Sha256::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            hasher.update([0u8]);
        }
        hasher.update(part.as_bytes());
    }
    if attempt > 0 {
        hasher.update([0u8]);
        hasher.update(attempt.to_be_bytes());
    }
    let padded = padded_base36(&hasher.finalize());
    let length = length.clamp(1, padded.len());
    let start = padded.len() - length;
    padded[start..].to_string()
}

/// Big-endian base-36 encoding of a byte string, lowercased.
fn base36(bytes: &[u8]) -> String {
    let mut digits: Vec<u8> = Vec::new();
    let mut number: Vec<u8> = bytes.to_vec();
    while !number.is_empty() {
        // Skip any leading zeroes of the remaining number.
        let Some(start) = number.iter().position(|&b| b != 0) else {
            break;
        };
        number.drain(..start);
        let mut remainder: u32 = 0;
        let mut quotient: Vec<u8> = Vec::with_capacity(number.len());
        for &byte in &number {
            let acc = (remainder << 8) | u32::from(byte);
            let q = (acc / 36) as u8;
            remainder = acc % 36;
            if !(quotient.is_empty() && q == 0) {
                quotient.push(q);
            }
        }
        digits.push(remainder as u8);
        number = quotient;
    }
    if digits.is_empty() {
        digits.push(0);
    }
    digits
        .iter()
        .rev()
        .map(|&d| DIGITS[d as usize] as char)
        .collect()
}

/// Mint a Gate (`kind` `"gate"`) or Comment (`kind` `"cmt"`) id: `kind`
/// followed by the last [`SHORT_ID_LEN`] characters of the base-36 SHA-256
/// digest of issue id, actor, creation time, nonce and attempt, left-padded to
/// [`PADDED_BASE36_LEN`] characters so the slice is stable. On a collision the
/// caller retries
/// with the next `attempt`; inside a store transaction the retry also draws a
/// fresh nonce.
pub fn mint_short_id(
    kind: &str,
    issue_id: &str,
    actor: &str,
    created_at: &str,
    nonce: &[u8; 16],
    attempt: u32,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(issue_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(actor.as_bytes());
    hasher.update([0u8]);
    hasher.update(created_at.as_bytes());
    hasher.update([0u8]);
    hasher.update(nonce);
    hasher.update(attempt.to_be_bytes());
    let padded = padded_base36(&hasher.finalize());
    let start = padded.len() - SHORT_ID_LEN;
    format!("{kind}-{}", &padded[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_collision(_id: &str) -> Result<bool> {
        Ok(false)
    }

    #[test]
    fn validation_follows_the_regex_and_the_length_limit() {
        for good in [
            "rbd-a1b2",
            "rbd-0",
            "a",
            "rbd-x.y",
            "rbd-x-y",
            "rbd-9abc",
            &"a".repeat(64),
        ] {
            assert!(validate_id(good).is_ok(), "{good:?} must be valid");
        }
        for bad in [
            "",
            "Rbd-a1b2",
            "rbd-A1B2",
            "-rbd",
            ".rbd",
            "rbd/a1b2",
            "rbd a1b2",
            "rbd_a1b2",
            "rbd-a1b2\n",
            &"a".repeat(65),
        ] {
            let err = validate_id(bad).expect_err("must be rejected");
            assert_eq!(err.exit_code(), 6, "{bad:?}");
        }
    }

    #[test]
    fn hash_length_grows_at_the_expected_issue_counts() {
        // Below 1,000 issues the minimum of 4 characters is enough.
        assert_eq!(hash_length(0), 4);
        assert_eq!(hash_length(999), 4);
        assert_eq!(hash_length(1_678), 4); // 36^4 = 1,679,616 >= 1000*1679
        assert_eq!(hash_length(1_679), 5); // 1000*1680 = 1,680,000 > 36^4
        assert_eq!(hash_length(60_465), 5); // 36^5 = 60,466,176 >= 1000*60466
        assert_eq!(hash_length(60_466), 6);
    }

    #[test]
    fn hash_length_meets_the_formula_for_a_wide_range_of_counts() {
        for count in [
            0u64, 1, 2, 10, 100, 500, 999, 1_000, 1_679, 1_680, 2_000, 5_000, 10_000, 60_465,
            60_466, 100_000,
        ] {
            let length = hash_length(count);
            let target = 1_000u128 * (count as u128 + 1);
            assert!(length >= MIN_HASH_LEN);
            let space = 36u128.checked_pow(length as u32).unwrap();
            assert!(space >= target, "count {count}: 36^{length} < {target}");
            if length > MIN_HASH_LEN {
                let smaller = 36u128.pow(length as u32 - 1);
                assert!(
                    smaller < target,
                    "count {count}: 36^{} >= {target}",
                    length - 1
                );
            }
        }
    }

    #[test]
    fn generated_ids_are_lowercase_base36_with_the_prefix_and_adaptive_length() {
        let nonce = [7u8; 16];
        let at = "2026-12-22T17:52:01.123Z";
        for count in [0u64, 10, 1_679, 1_680, 2_500] {
            let id = generate_id("rbd", "A title", at, &nonce, count, &no_collision).unwrap();
            validate_id(&id).unwrap();
            assert!(id.starts_with("rbd-"), "{id}");
            let hash = id.trim_start_matches("rbd-");
            assert_eq!(hash.len(), hash_length(count), "{id} for count {count}");
            assert!(hash.bytes().all(|b| DIGITS.contains(&b)), "{id}");
        }
    }

    #[test]
    fn the_same_inputs_give_the_same_id_and_a_different_nonce_does_not() {
        let at = "2026-12-22T17:52:01.123Z";
        let a = generate_id("rbd", "Same", at, &[1u8; 16], 0, &no_collision).unwrap();
        let b = generate_id("rbd", "Same", at, &[1u8; 16], 0, &no_collision).unwrap();
        assert_eq!(a, b);
        let c = generate_id("rbd", "Same", at, &[2u8; 16], 0, &no_collision).unwrap();
        assert_ne!(a, c);
        let d = generate_id("rbd", "Other", at, &[1u8; 16], 0, &no_collision).unwrap();
        assert_ne!(a, d);
    }

    #[test]
    fn a_local_collision_grows_the_hash_by_one_character_to_the_left() {
        let nonce = [3u8; 16];
        let at = "2026-12-22T17:52:01.123Z";
        let base = generate_id("rbd", "Collide", at, &nonce, 0, &no_collision).unwrap();
        let base_hash = base.trim_start_matches("rbd-").to_string();
        let base_len = base_hash.len();
        // Every candidate up to the base one is taken: the next id extends the
        // hash by one character on the left, so the old hash is its suffix.
        let second = generate_id("rbd", "Collide", at, &nonce, 0, &|candidate| {
            Ok(candidate.len() <= base.len())
        })
        .unwrap();
        assert_eq!(second.len(), base_len + 1 + 4, "{second}");
        let second_hash = second.trim_start_matches("rbd-");
        assert_eq!(second_hash.len(), base_len + 1);
        assert!(
            second_hash.ends_with(&base_hash),
            "{second} must extend {base} to the left"
        );
        validate_id(&second).unwrap();
    }

    #[test]
    fn four_character_hashes_are_uniform_over_the_whole_space() {
        // The hash is taken from the low-order end of the base-36 digest: over
        // 10,000 samples every first character must appear and the number of
        // distinct 4-character hashes must be close to the full space of
        // 36^4 = 1,679,616 (about 9,970 distinct are expected by birthday
        // collisions).
        let at = "2026-12-22T17:52:01.123Z";
        let mut first_counts = [0usize; 36];
        let mut distinct = std::collections::BTreeSet::new();
        for index in 0..10_000u32 {
            let mut nonce = [0u8; 16];
            nonce[..4].copy_from_slice(&index.to_be_bytes());
            let id = generate_id("rbd", "Uniform", at, &nonce, 0, &no_collision).unwrap();
            let hash = id.trim_start_matches("rbd-");
            assert_eq!(hash.len(), 4, "{id}");
            let first = hash.as_bytes()[0] as char;
            let slot = DIGITS
                .iter()
                .position(|&digit| digit as char == first)
                .unwrap_or_else(|| panic!("{first:?} is not a base-36 digit in {id}"));
            first_counts[slot] += 1;
            distinct.insert(hash.to_string());
        }
        assert!(
            first_counts.iter().all(|&count| count > 0),
            "every first character must appear: {first_counts:?}"
        );
        // Each first character should appear about 10,000 / 36 = 278 times.
        let rarest = *first_counts.iter().min().expect("36 buckets");
        assert!(
            rarest > 120,
            "first-character distribution looks skewed: {first_counts:?}"
        );
        assert!(
            distinct.len() >= 9_900,
            "distinct 4-character hashes: {} of 10,000 (space is 1,679,616)",
            distinct.len()
        );
    }

    #[test]
    fn collision_growth_stops_at_the_64_character_limit() {
        // A prefix that leaves no room for any hash: every candidate is taken.
        let long_prefix = "p".repeat(60);
        let nonce = [1u8; 16];
        let err = generate_id(
            &long_prefix,
            "t",
            "2026-12-22T17:52:01.123Z",
            &nonce,
            0,
            &|_| Ok(true),
        )
        .expect_err("no id fits");
        assert_eq!(err.exit_code(), 6, "{err:?}");
    }

    #[test]
    fn random_nonces_differ() {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..64 {
            seen.insert(random_nonce());
        }
        assert!(seen.len() > 60, "nonces should not repeat: {}", seen.len());
    }

    #[test]
    fn child_ids_count_up_from_the_highest_existing_number() {
        assert_eq!(child_id("rbd-a1b2", &[]).unwrap(), "rbd-a1b2.1");
        let existing = vec![
            "rbd-a1b2.1".to_string(),
            "rbd-a1b2.2".to_string(),
            "rbd-a1b2.10".to_string(),
            "rbd-other.7".to_string(),
            "rbd-a1b2.3.1".to_string(), // a grandchild, not a sibling
        ];
        assert_eq!(child_id("rbd-a1b2", &existing).unwrap(), "rbd-a1b2.11");
    }

    #[test]
    fn a_child_id_over_64_characters_is_refused() {
        let parent = format!("rbd-{}", "a".repeat(60)); // 64 characters
        let err = child_id(&parent, &[]).expect_err("child would be too long");
        assert_eq!(err.exit_code(), 6, "{err:?}");
    }

    #[test]
    fn base36_matches_known_values() {
        assert_eq!(base36(&[0]), "0");
        assert_eq!(base36(&[35]), "z");
        assert_eq!(base36(&[36]), "10");
        assert_eq!(base36(&[255]), "73");
        assert_eq!(
            base36(&[0, 36]),
            "10",
            "leading zeroes do not change the number"
        );
    }

    #[test]
    fn short_id_is_kind_dash_8_base36() {
        let at = "2026-12-23T10:00:00.000Z";
        let gate = mint_short_id("gate", "rbd-abc", "alice", at, &[7u8; 16], 0);
        assert_eq!(gate.len(), 13);
        assert!(gate.starts_with("gate-"));
        assert!(gate[5..]
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase()));
        let cmt = mint_short_id("cmt", "rbd-abc", "alice", at, &[7u8; 16], 0);
        assert_eq!(cmt.len(), 12);
        assert!(cmt.starts_with("cmt-"));
    }

    #[test]
    fn short_id_is_deterministic_and_nonce_sensitive() {
        let a = mint_short_id("gate", "rbd-abc", "alice", "t", &[1u8; 16], 0);
        assert_eq!(
            a,
            mint_short_id("gate", "rbd-abc", "alice", "t", &[1u8; 16], 0)
        );
        assert_ne!(
            a,
            mint_short_id("gate", "rbd-abc", "alice", "t", &[1u8; 16], 1)
        );
        assert_ne!(
            a,
            mint_short_id("gate", "rbd-abc", "alice", "t", &[2u8; 16], 0)
        );
        assert_ne!(
            a,
            mint_short_id("gate", "rbd-abd", "alice", "t", &[1u8; 16], 0)
        );
        assert_ne!(
            a,
            mint_short_id("gate", "rbd-abc", "grace", "t", &[1u8; 16], 0)
        );
        assert_ne!(
            a,
            mint_short_id("gate", "rbd-abc", "alice", "u", &[1u8; 16], 0)
        );
    }

    #[test]
    fn wisp_id_shape() {
        let id = generate_wisp_id(
            "rbd",
            "a title",
            "2026-12-23T10:00:00.000Z",
            &[1u8; 16],
            0,
            &|_| Ok(false),
        )
        .unwrap();
        assert!(id.starts_with("rbd-w-"), "{id}");
        assert_eq!(id.len(), "rbd-w-".len() + 4);
        assert!(id["rbd-w-".len()..]
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit()));
    }

    #[test]
    fn wisp_id_grows_on_collision() {
        let first = generate_wisp_id("rbd", "t", "now", &[1u8; 16], 0, &|_| Ok(false)).unwrap();
        let second =
            generate_wisp_id("rbd", "t", "now", &[1u8; 16], 0, &|id| Ok(id == first)).unwrap();
        assert_eq!(second.len(), first.len() + 1);
    }

    #[test]
    fn structural_shapes_are_per_label() {
        for (label, good) in [
            ("Issue", "rbd-abcd"),
            ("Issue", "rbd-abcd.1"),
            // ADR 0014: `structural_shape_reason` applies no hash floor to an
            // Issue; the validation floor of 3 lives in `label_shape_reason`.
            ("Issue", "rbd-3ch"),
            ("Wisp", "rbd-w-abcd"),
            ("Gate", "gate-abcdef12"),
            ("Comment", "cmt-01234567"),
            ("Memory", "release-plan"),
            ("Memory", "a"),
        ] {
            assert_eq!(structural_shape_reason(label, good), None, "{label}/{good}");
        }
        let long_key = "a".repeat(61);
        for (label, bad) in [
            ("Issue", "Bad_ID"),
            ("Wisp", "rbd-w1"),
            ("Wisp", "rbd-w-abc"),
            ("Wisp", "rbd-x-abcd"),
            ("Wisp", "rbd-w-abcd-ef"),
            ("Wisp", "-w-abcd"),
            ("Gate", "gate-toolongname"),
            ("Gate", "rbd-g1"),
            ("Comment", "cmt-1234567"),
            ("Comment", "gate-12345678"),
            ("Memory", "Bad Key"),
            ("Memory", "two--dashes"),
            ("Memory", "-leading"),
            ("Memory", "trailing-"),
            ("Memory", long_key.as_str()),
        ] {
            assert!(
                structural_shape_reason(label, bad).is_some(),
                "{label}/{bad} must be refused"
            );
        }
        assert_eq!(structural_shape_reason("Bogus", "x"), Some("unknown label"));
    }

    #[test]
    fn label_shape_checks_the_prefix_and_the_hash_floor() {
        // ADR 0005 mints an id at the length the store needed at creation time
        // and never lengthens it, so a pre-existing hash stays valid whatever
        // the issue count. The validation floor is 3 (ADR 0014): bd ids have
        // 3-character hashes; ids rbd mints keep the minting floor of 4.
        assert_eq!(label_shape_reason("Issue", "rbd-abcd", "rbd"), None);
        assert!(label_shape_reason("Issue", "abc-x", "rbd").is_some());
        assert_eq!(label_shape_reason("Issue", "rbd-abc", "rbd"), None);
        assert_eq!(
            label_shape_reason("Issue", "rbd-ab", "rbd"),
            Some("the hash is too short")
        );
        // A child id's `.n` suffix is not part of the hash: `rbd-a.11` has a
        // one-character hash and is refused, `rbd-ab.1` a two-character one,
        // while `rbd-abc.1` meets the validation floor of 3.
        assert_eq!(label_shape_reason("Issue", "rbd-abc.1", "rbd"), None);
        assert!(label_shape_reason("Issue", "rbd-ab.1", "rbd").is_some());
        assert!(label_shape_reason("Issue", "rbd-a.11", "rbd").is_some());
        assert_eq!(label_shape_reason("Wisp", "rbd-w-abcd", "rbd"), None);
        assert_eq!(label_shape_reason("Wisp", "rbd-w-abc", "rbd"), None);
        assert_eq!(
            label_shape_reason("Wisp", "rbd-w-ab", "rbd"),
            Some("the hash is too short")
        );
        assert!(label_shape_reason("Wisp", "abc-w-abcd", "rbd").is_some());
        assert_eq!(label_shape_reason("Gate", "gate-12345678", "rbd"), None);
        assert!(label_shape_reason("Gate", "gate-1234567", "rbd").is_some());
    }

    #[test]
    fn the_validation_floor_is_three_for_issue_and_wisp_ids() {
        assert_eq!(label_shape_reason("Issue", "bd-lci", "bd"), None);
        assert_eq!(label_shape_reason("Issue", "bd-lci.1", "bd"), None);
        assert_eq!(
            label_shape_reason("Issue", "bd-ab", "bd"),
            Some("the hash is too short")
        );
        assert_eq!(
            label_shape_reason("Issue", "bd-a.1", "bd"),
            Some("the hash is too short")
        );
        assert_eq!(label_shape_reason("Wisp", "bd-w-lci", "bd"), None);
        assert_eq!(
            label_shape_reason("Wisp", "bd-w-ab", "bd"),
            Some("the hash is too short")
        );
        // Minting is unchanged: every id the generators produce still has a
        // hash >= MIN_HASH_LEN.
        let id = generate_id(
            "bd",
            "T",
            "2026-12-23T10:00:00.000Z",
            &[1u8; 16],
            0,
            &no_collision,
        )
        .unwrap();
        assert!(hash_part(&id).len() >= MIN_HASH_LEN);
        let wisp = generate_wisp_id(
            "bd",
            "T",
            "2026-12-23T10:00:00.000Z",
            &[1u8; 16],
            0,
            &no_collision,
        )
        .unwrap();
        let shape = parse_id(&wisp).expect("wisp");
        assert!(shape.hash.len() >= MIN_HASH_LEN);
    }

    #[test]
    fn dashed_prefix_label_checks() {
        assert_eq!(label_shape_reason("Issue", "pi-rex-8qpl", "pi-rex"), None);
        assert_eq!(label_shape_reason("Issue", "pi-rex-8qpl.1", "pi-rex"), None);
        assert_eq!(
            label_shape_reason("Issue", "pi-8qpl", "pi-rex"),
            Some("the prefix is not the store's prefix")
        );
        assert_eq!(
            label_shape_reason("Issue", "pi-rex-w-8qpl", "pi-rex"),
            Some("a Wisp id")
        );
        assert_eq!(label_shape_reason("Wisp", "pi-rex-w-8qpl", "pi-rex"), None);
        assert_eq!(
            label_shape_reason("Wisp", "pi-rex-8qpl", "pi-rex"),
            Some("an Issue id")
        );
        assert_eq!(
            structural_shape_reason("Wisp", "rbd-8qpl"),
            Some("an Issue id")
        );
        assert_eq!(
            structural_shape_reason("Issue", "gate-12345678"),
            Some("a Gate id")
        );
        assert_eq!(label_shape_reason("Gate", "gate-12345678", "pi-rex"), None);
        assert_eq!(
            label_shape_reason("Comment", "cmt-12345678", "pi-rex"),
            None
        );
        assert_eq!(
            label_shape_reason("Issue", "guard-9", "guard"),
            Some("the hash is too short")
        );
        assert_eq!(label_shape_reason("Issue", "guard-999", "guard"), None);
        assert_eq!(
            label_shape_reason("Wisp", "pi-rex-w-8q", "pi-rex"),
            Some("the hash is too short")
        );
        assert_eq!(hash_part("pi-rex-8qpl.1"), "8qpl.1");
        // A Wisp id gives `w-<hash>`, whatever its prefix looks like: a bare
        // argument can never match a wisp through a dashed prefix.
        assert_eq!(hash_part("rbd-w-8qpl"), "w-8qpl");
        assert_eq!(hash_part("pi-rex-w-8qpl"), "w-8qpl");
        assert_eq!(hash_part("rbd-8qpl"), "8qpl");
        assert_eq!(hash_part("8qpl"), "8qpl");
        // A Gate or Comment id keeps the same textual fallback.
        assert_eq!(hash_part("gate-12345678"), "12345678");
    }

    #[test]
    fn mint_short_id_golden_values_do_not_change() {
        let at = "2026-12-23T10:00:00.000Z";
        let nonce = [7u8; 16];
        assert_eq!(
            mint_short_id("gate", "rbd-abc", "alice", at, &nonce, 0),
            "gate-ud3auyvn"
        );
        assert_eq!(
            mint_short_id("cmt", "rbd-abc", "alice", at, &nonce, 0),
            "cmt-ud3auyvn"
        );
        assert_eq!(
            mint_short_id("gate", "rbd-abc", "alice", at, &nonce, 1),
            "gate-s1shakb6"
        );
        assert_eq!(
            mint_short_id("cmt", "rbd-a-longer-id", "bob", at, &[9u8; 16], 0),
            "cmt-vnax2vti"
        );
    }

    #[test]
    fn domain_digest_suffix_is_deterministic_attempt_sensitive_and_nul_separated() {
        let a = domain_digest_suffix(&["convert-from-bd", "bd-a", "bd-b"], 0, 8);
        assert_eq!(
            a,
            domain_digest_suffix(&["convert-from-bd", "bd-a", "bd-b"], 0, 8)
        );
        assert_eq!(a.len(), 8);
        assert!(a
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
        assert_ne!(
            a,
            domain_digest_suffix(&["convert-from-bd", "bd-a", "bd-b"], 1, 8)
        );
        assert_ne!(
            domain_digest_suffix(&["a", "bc"], 0, 8),
            domain_digest_suffix(&["ab", "c"], 0, 8)
        );
        assert_eq!(domain_digest_suffix(&["a"], 0, 0).len(), 1);
        assert_eq!(domain_digest_suffix(&["a"], 0, 100).len(), 50);
    }

    #[test]
    fn prefix_reason_accepts_dashed_and_refuses_reserved() {
        for ok in [
            "rbd",
            "pi-rex",
            "my-proj",
            "a-b-c",
            "snow",
            "show",
            "gate-x",
            "foo-w-bar",
            "abcdefghij0123456789abcdefghij01", // 32 characters
        ] {
            assert_eq!(prefix_reason(ok), None, "{ok}");
        }
        for bad in [
            "",
            "-a",
            "a-",
            "a--b",
            "a_b",
            "A",
            "gate",
            "cmt",
            "w",
            "foo-w",
            "abcdefghij0123456789abcdefghij012", // 33 characters
        ] {
            assert!(prefix_reason(bad).is_some(), "{bad}");
        }
        assert_eq!(prefix_reason("gate"), Some("the prefix `gate` is reserved"));
        assert_eq!(prefix_reason("cmt"), Some("the prefix `cmt` is reserved"));
        assert_eq!(prefix_reason("foo-w"), Some("a prefix may not end in `w`"));
    }

    #[test]
    fn parse_id_splits_from_the_right() {
        let issue = parse_id("pi-rex-8qpl").expect("issue");
        assert_eq!(
            (issue.kind, issue.prefix, issue.hash, issue.child),
            (IdKind::Issue, "pi-rex", "8qpl", None)
        );
        let child = parse_id("pi-rex-8qpl.1.2").expect("child");
        assert_eq!(
            (child.kind, child.prefix, child.hash, child.child),
            (IdKind::Issue, "pi-rex", "8qpl", Some(".1.2"))
        );
        let wisp = parse_id("pi-rex-w-8qpl").expect("wisp");
        assert_eq!(
            (wisp.kind, wisp.prefix, wisp.hash, wisp.child),
            (IdKind::Wisp, "pi-rex", "8qpl", None)
        );
        let gate = parse_id("gate-12345678").expect("gate");
        assert_eq!(
            (gate.kind, gate.prefix, gate.hash),
            (IdKind::Gate, "gate", "12345678")
        );
        let cmt = parse_id("cmt-12345678").expect("comment");
        assert_eq!(
            (cmt.kind, cmt.prefix, cmt.hash),
            (IdKind::Comment, "cmt", "12345678")
        );
        let single = parse_id("rbd-8qpl").expect("single segment");
        assert_eq!((single.kind, single.prefix), (IdKind::Issue, "rbd"));
        let single_wisp = parse_id("rbd-w-8qpl").expect("single-segment wisp");
        assert_eq!(
            (single_wisp.kind, single_wisp.prefix),
            (IdKind::Wisp, "rbd")
        );
        let foo_wisp = parse_id("foo-w-bar").expect("wisp of foo");
        assert_eq!(
            (foo_wisp.kind, foo_wisp.prefix, foo_wisp.hash),
            (IdKind::Wisp, "foo", "bar")
        );
        let foo_issue = parse_id("foo-w-bar-8qpl").expect("issue of foo-w-bar");
        assert_eq!(
            (foo_issue.kind, foo_issue.prefix),
            (IdKind::Issue, "foo-w-bar")
        );
        for id in [
            "snow-8qpl",
            "show-8qpl",
            "a-b-c-8qpl",
            "gate-x-12345678",
            "cmt-x-12345678",
        ] {
            assert_eq!(parse_id(id).expect(id).kind, IdKind::Issue, "{id}");
        }
        assert_eq!(
            parse_id("gate-x-12345678").expect("gate-x").prefix,
            "gate-x"
        );
        assert_eq!(parse_id("guard-9").expect("short hash parses").hash, "9");
        assert_eq!(
            parse_id("pi-rex-w")
                .expect("short final segment is an Issue")
                .hash,
            "w"
        );
    }

    #[test]
    fn parse_id_refuses_malformed_ids() {
        for bad in [
            "",
            "8qpl",
            "-8qpl",
            "gate-1234567",
            "gate-123456789",
            "gate-12345678.1",
            "pi-rex-w-8qpl.1",
            "w-8qpl",
            "gate-12345678x",
            "pi--x-8qpl",
            "pi-rex-8QPL",
            "pi-rex-.1",
        ] {
            assert!(parse_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn wisp_suffix_reads_the_abbreviation_forms() {
        assert_eq!(wisp_suffix("w-8qpl"), Some(("", "8qpl")));
        assert_eq!(wisp_suffix("-w-8qpl"), Some(("", "8qpl")));
        assert_eq!(wisp_suffix("rex-w-8qpl"), Some(("rex", "8qpl")));
        assert_eq!(wisp_suffix("pi-rex-w-8q"), Some(("pi-rex", "8q")));
        // The `-w-` split wins from the right, so a store prefix ending in
        // `w-a` keeps its wisps; a dash inside the would-be hash is no match.
        assert_eq!(wisp_suffix("w-a-w-8qpl"), Some(("w-a", "8qpl")));
        assert_eq!(wisp_suffix("abc-w-de-fg"), None);
        assert_eq!(wisp_suffix("foo-w-bar-8qpl"), None);
        assert_eq!(wisp_suffix("w-"), None);
        assert_eq!(wisp_suffix("-w-"), None);
        assert_eq!(wisp_suffix("pi-rex"), None);
        assert_eq!(wisp_suffix("8qpl"), None);
    }

    #[test]
    fn minted_ids_with_dashed_and_long_prefixes_parse() {
        let no_collision = |_: &str| Ok(false);
        let at = "2026-12-30T10:00:00.000Z";
        let long = "abcdefghij0123456789abcdefghij01";
        for prefix in ["pi-rex", long] {
            let id = generate_id(prefix, "T", at, &[1u8; 16], 0, &no_collision).expect("issue id");
            let shape = parse_id(&id).expect("minted issue id parses");
            assert_eq!((shape.kind, shape.prefix), (IdKind::Issue, prefix));
            assert!(id.chars().count() <= MAX_ID_LEN, "{id}");
            let wisp =
                generate_wisp_id(prefix, "T", at, &[1u8; 16], 0, &no_collision).expect("wisp id");
            let shape = parse_id(&wisp).expect("minted wisp id parses");
            assert_eq!((shape.kind, shape.prefix), (IdKind::Wisp, prefix));
            assert!(shape.hash.chars().count() >= MIN_HASH_LEN, "{wisp}");
            let child = child_id(&id, &[]).expect("child id");
            let shape = parse_id(&child).expect("child id parses");
            assert_eq!((shape.kind, shape.prefix), (IdKind::Issue, prefix));
            assert!(shape.child.is_some(), "{child}");
        }
        let full = format!("pi-rex-{}", "a".repeat(57));
        assert_eq!(full.chars().count(), 64);
        assert!(matches!(child_id(&full, &[]), Err(Error::Validation(_))));
    }

    #[test]
    fn report_prefix_uses_the_splitter_and_falls_back_to_text() {
        assert_eq!(report_prefix("pi-rex-8qpl"), "pi-rex");
        assert_eq!(report_prefix("foo-w-bar-8qpl"), "foo-w-bar");
        assert_eq!(report_prefix("x_y-1"), "x_y");
        assert_eq!(report_prefix("8qpl"), "8qpl");
        // A Wisp id parses, and its parsed prefix differs from the text
        // before the first `-`.
        assert_eq!(report_prefix("pi-rex-w-8qpl"), "pi-rex");
    }
}
