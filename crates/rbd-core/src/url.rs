//! URL redaction (D16, T5, T6): any shown `http`/`https` URL replaces its
//! whole userinfo with `***` (`https://***@host/path`); ssh forms and other
//! schemes are unchanged. No regex crate is used.

const SCHEMES: [&str; 2] = ["http://", "https://"];

/// Length of an `http://` or `https://` scheme at the start of `s`, matched
/// ASCII case-insensitively.
fn scheme_prefix_len(s: &str) -> Option<usize> {
    SCHEMES.iter().find_map(|scheme| {
        s.get(..scheme.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(scheme))
            .map(|_| scheme.len())
    })
}

/// Redact one URL: for `http`/`https` only, find the authority after `//`
/// (it ends at the first `/`; a password may contain an unencoded `#` or
/// `?`, so those do not end the userinfo search); if the authority contains
/// `@`, replace everything before the last `@` in that authority with `***`.
/// Host, port and path stay unchanged; a URL without userinfo, an `@` only in
/// a path or query, and every other scheme or form (including `ssh://` and
/// `git@host:path`), is returned unchanged.
pub fn redact_url(url: &str) -> String {
    redacted(url).unwrap_or_else(|| url.to_string())
}

fn redacted(url: &str) -> Option<String> {
    let prefix_len = scheme_prefix_len(url)?;
    let rest = &url[prefix_len..];
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let at = rest[..authority_end].rfind('@')?;
    let mut out = String::with_capacity(url.len());
    out.push_str(&url[..prefix_len]);
    out.push_str("***");
    out.push_str(&rest[at..]);
    Some(out)
}

/// Redact every `http`/`https` URL embedded in arbitrary text (git stderr,
/// error messages), preserving the surrounding text. A URL ends at
/// whitespace or one of the quoting/bracketing characters.
pub fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let Some(start) = find_scheme_start(rest) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let candidate = &rest[start..];
        let end = candidate.find(is_url_terminator).unwrap_or(candidate.len());
        out.push_str(&redact_url(&candidate[..end]));
        rest = &candidate[end..];
    }
    out
}

fn find_scheme_start(text: &str) -> Option<usize> {
    text.char_indices()
        .find(|&(index, _)| {
            let previous_is_word = text[..index]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());
            !previous_is_word && scheme_prefix_len(&text[index..]).is_some()
        })
        .map(|(index, _)| index)
}

fn is_url_terminator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\'' | '"' | '`' | '<' | '>' | '(' | ')' | '[' | ']')
}
