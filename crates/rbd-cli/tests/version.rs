#[test]
fn version_prints_semver_and_commit() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rbd"))
        .arg("--version")
        .output()
        .expect("run rbd --version");
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).expect("utf-8");
    let text = text.trim();
    let prefix = concat!("rbd ", env!("CARGO_PKG_VERSION"), " (");
    let inner = text
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or_else(|| panic!("got {text:?}"));
    assert!(
        inner == "unknown" || (inner.len() >= 7 && inner.chars().all(|c| c.is_ascii_hexdigit())),
        "commit part {inner:?}"
    );
}
