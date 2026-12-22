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

/// Redact one URL: for `http`/`https` only, take the authority after `//` as
/// everything before the first `/` (a password or a query may contain an
/// unencoded `#` or `?`, so those do not end it). If that span contains `@`,
/// everything before the last `@` in it is replaced with `***`; host, port
/// and path stay unchanged. Redaction therefore applies to an `@` in the
/// authority-before-first-`/`, which includes a query only when there is no
/// path at all; over-redacting `https://host?u=a@b` to `https://***@b` is
/// accepted. A URL without userinfo, an `@` only in a path, and every other
/// scheme or form (including `ssh://` and `git@host:path`) is returned
/// unchanged.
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
/// whitespace or one of the quoting/bracketing characters, except that a
/// closing bracket never ends the authority before a `@`: a credential may
/// contain `(`, `)`, `[` or `]`, and cutting there would leave it shown.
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
        let end = url_extent(candidate);
        out.push_str(&redact_url(&candidate[..end]));
        rest = &candidate[end..];
    }
    out
}

/// Length of the URL at the start of `candidate`, which begins with an
/// `http`/`https` scheme.
///
/// Without userinfo the conservative rule stands: the URL ends at the first
/// [`is_url_terminator`], so `(https://host/r)` keeps its `)`. Once an `@`
/// turns up in the authority, only a hard terminator ends the authority (a
/// credential may hold brackets), and the URL then ends at the first
/// terminator after that `@`.
fn url_extent(candidate: &str) -> usize {
    let scheme_len = scheme_prefix_len(candidate).unwrap_or(0);
    let after_scheme = &candidate[scheme_len..];
    let authority_len = after_scheme
        .find(|c: char| c == '/' || is_hard_terminator(c))
        .unwrap_or(after_scheme.len());
    let Some(at) = after_scheme[..authority_len].rfind('@') else {
        return candidate.find(is_url_terminator).unwrap_or(candidate.len());
    };
    let from = scheme_len + at + 1;
    from + candidate[from..]
        .find(is_url_terminator)
        .unwrap_or(candidate.len() - from)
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
    is_hard_terminator(c) || matches!(c, '(' | ')' | '[' | ']')
}

/// A terminator that always ends a URL, even inside an authority where a
/// credential may hold brackets.
fn is_hard_terminator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\'' | '"' | '`' | '<' | '>')
}
