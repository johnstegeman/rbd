//! URL redaction (D16, T5, T6): `http`/`https` userinfo becomes `***`,
//! ssh forms stay unchanged, and embedded URLs in arbitrary text (git
//! stderr) are redacted in place.

use rbd_core::{redact_url, redact_urls};

#[test]
fn redacts_token_in_username() {
    assert_eq!(
        redact_url("https://token@host/repo.git"),
        "https://***@host/repo.git"
    );
}

#[test]
fn redacts_user_and_password() {
    assert_eq!(
        redact_url("https://user:password@host/repo.git"),
        "https://***@host/repo.git"
    );
}

#[test]
fn redacts_http_too() {
    assert_eq!(redact_url("http://u:p@host/r"), "http://***@host/r");
}

#[test]
fn leaves_urls_without_userinfo_unchanged() {
    assert_eq!(
        redact_url("https://host:8443/repo.git"),
        "https://host:8443/repo.git"
    );
}

#[test]
fn leaves_ssh_forms_unchanged() {
    assert_eq!(redact_url("git@host:path"), "git@host:path");
    assert_eq!(redact_url("ssh://git@host/path"), "ssh://git@host/path");
}

#[test]
fn redacts_urls_in_git_stderr_text() {
    let stderr = "fatal: unable to access 'https://user:token@host/r.git': failed";
    let redacted = redact_urls(stderr);
    assert_eq!(
        redacted,
        "fatal: unable to access 'https://***@host/r.git': failed"
    );
}

#[test]
fn redacts_multiple_urls_in_one_text() {
    let text = "first https://a:b@one/x and second http://t@two/y?z=1 done";
    assert_eq!(
        redact_urls(text),
        "first https://***@one/x and second http://***@two/y?z=1 done"
    );
}

#[test]
fn redacts_passwords_containing_unencoded_hash_or_question_mark() {
    assert_eq!(
        redact_url("https://user:p#ss@host/repo.git"),
        "https://***@host/repo.git"
    );
    assert_eq!(
        redact_url("https://user:p?ss@host/repo.git"),
        "https://***@host/repo.git"
    );
    assert_eq!(
        redact_urls("fatal: unable to access 'https://user:p#ss@host/r.git': failed"),
        "fatal: unable to access 'https://***@host/r.git': failed"
    );
}

#[test]
fn leaves_an_at_sign_in_a_path_or_query_unchanged() {
    assert_eq!(redact_url("https://host/a@b"), "https://host/a@b");
    assert_eq!(
        redact_url("https://host/repo.git?user=a@b"),
        "https://host/repo.git?user=a@b"
    );
    assert_eq!(
        redact_urls("see https://host/a@b and https://host/x?u=a@b done"),
        "see https://host/a@b and https://host/x?u=a@b done"
    );
}

#[test]
fn an_at_sign_in_a_pathless_authority_span_is_over_redacted() {
    // With no path, `?` and `#` do not end the authority span, so an `@` in
    // them is treated as userinfo and the text before it becomes `***`.
    assert_eq!(redact_url("https://host?u=a@b"), "https://***@b");
    assert_eq!(redact_url("https://host#u=a@b"), "https://***@b");
    assert_eq!(
        redact_urls("see https://host?u=a@b done"),
        "see https://***@b done"
    );
}

#[test]
fn redacts_a_credential_containing_quoting_or_bracket_characters() {
    assert_eq!(redact_url("https://us(er)@host/r"), "https://***@host/r");
    assert_eq!(
        redact_urls("fatal: unable to access 'https://us(er)@host/r': failed"),
        "fatal: unable to access 'https://***@host/r': failed"
    );
    assert_eq!(
        redact_urls("see (https://u:p[ss]@host/r) now"),
        "see (https://***@host/r) now"
    );
    assert_eq!(
        redact_urls("see (https://host/r) now"),
        "see (https://host/r) now"
    );
}
