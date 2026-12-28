//! Release archives and `SHA256SUMS`: the library functions against a fixture root, the
//! `rbd-dist` binary for the missing-file and `sums` cases.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use zip::ZipArchive;

/// Tests in this binary that read or change a process-wide environment variable take this
/// lock, so `set_var` in one test does not race another test's subprocess or lookup.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The lock, recovered when an earlier holder panicked.
fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

const VERSION: &str = "0.1.0";
const DARWIN: &str = "aarch64-apple-darwin";
const LINUX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const BINARY_BYTES: &[u8] = b"#!/bin/sh\necho rbd fixture\n";

/// A fixture repository root holding the three documents and a built binary, plus a fresh
/// output directory for the archives. Removed on drop, also when an assertion panics.
struct Fixture {
    base: PathBuf,
    root: PathBuf,
    binary: PathBuf,
    out_dir: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Fixture {
        let base =
            std::env::temp_dir().join(format!("rbd-dist-package-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("root");
        fs::create_dir_all(&root).expect("create fixture root");
        fs::write(root.join("README.md"), "# rbd\n\nA fixture readme.\n").expect("write README.md");
        fs::write(root.join("CHANGELOG.md"), "# Changelog\n\n## 0.1.0\n")
            .expect("write CHANGELOG.md");
        fs::write(
            root.join("THIRDPARTY-NOTICES.md"),
            "# Third-party notices\n",
        )
        .expect("write THIRDPARTY-NOTICES.md");
        let binary = root.join("fixture-rbd");
        fs::write(&binary, BINARY_BYTES).expect("write the fixture binary");
        let out_dir = base.join("dist");
        Fixture {
            base,
            root,
            binary,
            out_dir,
        }
    }

    /// `rbd_dist::package` on the fixture for `target`; the archive path back.
    fn package(&self, target: &str) -> PathBuf {
        rbd_dist::package(&self.root, &self.binary, VERSION, target, &self.out_dir)
            .unwrap_or_else(|err| panic!("package {target}: {err}"))
    }

    /// `rbd-dist package` for `target` on the fixture, which must fail; its stderr back.
    fn package_error(&self, target: &str) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_rbd-dist"))
            .arg("package")
            .arg("--root")
            .arg(&self.root)
            .arg("--binary")
            .arg(&self.binary)
            .arg("--version")
            .arg(VERSION)
            .arg("--target")
            .arg(target)
            .arg("--out-dir")
            .arg(&self.out_dir)
            .output()
            .expect("run rbd-dist package");
        assert!(
            !out.status.success(),
            "rbd-dist package succeeded when it had to fail"
        );
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn remove(&self, name: &str) {
        fs::remove_file(self.root.join(name)).unwrap_or_else(|err| panic!("remove {name}: {err}"));
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

/// One archive member: its path, its unix permission bits (`None` when the format carries
/// none) and its body.
struct Entry {
    name: String,
    mode: Option<u32>,
    body: Vec<u8>,
}

/// Every entry of a tar.gz archive, in archive order.
fn tar_entries(archive: &Path) -> Vec<Entry> {
    let file = fs::File::open(archive).unwrap_or_else(|err| panic!("open {archive:?}: {err}"));
    let mut tar = tar::Archive::new(GzDecoder::new(file));
    let mut entries = Vec::new();
    for entry in tar.entries().expect("read tar entries") {
        let mut entry = entry.expect("tar entry");
        let name = entry.path().expect("entry path").display().to_string();
        let mode = Some(entry.header().mode().expect("tar entry mode") & 0o777);
        let mut body = Vec::new();
        entry.read_to_end(&mut body).expect("read tar entry body");
        entries.push(Entry { name, mode, body });
    }
    entries
}

/// Every entry of a zip archive, in archive order.
fn zip_entries(archive: &Path) -> Vec<Entry> {
    let file = fs::File::open(archive).unwrap_or_else(|err| panic!("open {archive:?}: {err}"));
    let mut zip = ZipArchive::new(file).expect("open the zip archive");
    let mut entries = Vec::new();
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).expect("zip entry");
        let name = entry.name().to_string();
        let mode = entry.unix_mode().map(|mode| mode & 0o777);
        let mut body = Vec::new();
        entry.read_to_end(&mut body).expect("read zip entry body");
        entries.push(Entry { name, mode, body });
    }
    entries
}

/// The sorted entry names of `entries`.
fn names(entries: &[Entry]) -> Vec<&str> {
    let mut names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    names.sort();
    names
}

/// The entry named `name`, or `None` when the archive has none.
fn find<'a>(entries: &'a [Entry], name: &str) -> Option<&'a Entry> {
    entries.iter().find(|entry| entry.name == name)
}

/// The body stored under `name`, or `None` when the archive has no such entry.
fn body_of<'a>(entries: &'a [Entry], name: &str) -> Option<&'a [u8]> {
    find(entries, name).map(|entry| entry.body.as_slice())
}

/// The unix permission bits stored under `name`, or `None` when the archive has no such
/// entry or carries no mode for it.
fn mode_of(entries: &[Entry], name: &str) -> Option<u32> {
    find(entries, name).and_then(|entry| entry.mode)
}

/// The lowercase hex SHA-256 of a file, hashed from disk the way `sha256sum` would.
fn hex_of(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_else(|err| panic!("read {path:?}: {err}"));
    Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn packages_tar_gz_with_the_four_files_and_a_verifying_sums_line() {
    let fixture = Fixture::new("tar-gz");
    let archive = fixture.package(DARWIN);
    assert_eq!(
        archive,
        fixture
            .out_dir
            .join("rbd-0.1.0-aarch64-apple-darwin.tar.gz"),
        "the archive is rbd-<version>-<target>.tar.gz in the output directory"
    );

    let entries = tar_entries(&archive);
    assert_eq!(
        names(&entries),
        vec![
            "rbd-0.1.0-aarch64-apple-darwin/CHANGELOG.md",
            "rbd-0.1.0-aarch64-apple-darwin/README.md",
            "rbd-0.1.0-aarch64-apple-darwin/THIRDPARTY-NOTICES.md",
            "rbd-0.1.0-aarch64-apple-darwin/rbd",
        ],
        "exactly the binary and the three documents under the rbd-<version>-<target>/ prefix"
    );
    assert_eq!(
        body_of(&entries, "rbd-0.1.0-aarch64-apple-darwin/rbd"),
        Some(BINARY_BYTES),
        "the rbd entry carries the built binary"
    );
    assert_eq!(
        mode_of(&entries, "rbd-0.1.0-aarch64-apple-darwin/rbd"),
        Some(0o755),
        "the archived rbd binary is executable, whatever mode the build left on disk"
    );
    for document in ["README.md", "CHANGELOG.md", "THIRDPARTY-NOTICES.md"] {
        let from_root = fs::read(fixture.root.join(document)).expect("read the fixture document");
        assert_eq!(
            body_of(
                &entries,
                &format!("rbd-0.1.0-aarch64-apple-darwin/{document}")
            ),
            Some(from_root.as_slice()),
            "the {document} entry carries the file from the repository root"
        );
    }

    let sums = fs::read_to_string(fixture.out_dir.join("SHA256SUMS"))
        .expect("SHA256SUMS is written beside the archive");
    assert_eq!(
        sums,
        format!(
            "{}  rbd-0.1.0-aarch64-apple-darwin.tar.gz\n",
            hex_of(&archive)
        ),
        "one sha256sum-format line: lowercase hex, two spaces, bare file name"
    );
}

#[test]
fn missing_inputs_fail_and_name_the_file() {
    for missing in [
        "THIRDPARTY-NOTICES.md",
        "README.md",
        "CHANGELOG.md",
        "fixture-rbd",
    ] {
        let fixture = Fixture::new(&format!("missing-{missing}"));
        fixture.remove(missing);
        let stderr = fixture.package_error(DARWIN);
        assert!(
            stderr.contains(missing),
            "stderr does not name the missing {missing}: {stderr}"
        );
        assert!(
            !fixture
                .out_dir
                .join("rbd-0.1.0-aarch64-apple-darwin.tar.gz")
                .exists(),
            "an archive was written even though {missing} is missing"
        );
    }
}

#[test]
fn no_license_file_is_required() {
    let fixture = Fixture::new("no-license");
    assert!(
        !fixture.root.join("LICENSE").exists(),
        "the fixture has no LICENSE file"
    );
    let archive = fixture.package(DARWIN);
    let entries = tar_entries(&archive);
    assert_eq!(
        entries.len(),
        4,
        "only the binary and the three documents are archived: {:?}",
        names(&entries)
    );
    assert!(
        !names(&entries).iter().any(|name| name.contains("LICENSE")),
        "no LICENSE entry is expected: {:?}",
        names(&entries)
    );
}

#[test]
fn license_file_is_archived_when_present() {
    let fixture = Fixture::new("license");
    let license = b"rbd has no license yet; it is not licensed for reuse until one is added.\n";
    fs::write(fixture.root.join("LICENSE"), license).expect("write LICENSE");
    let archive = fixture.package(DARWIN);
    let entries = tar_entries(&archive);
    assert_eq!(
        names(&entries),
        vec![
            "rbd-0.1.0-aarch64-apple-darwin/CHANGELOG.md",
            "rbd-0.1.0-aarch64-apple-darwin/LICENSE",
            "rbd-0.1.0-aarch64-apple-darwin/README.md",
            "rbd-0.1.0-aarch64-apple-darwin/THIRDPARTY-NOTICES.md",
            "rbd-0.1.0-aarch64-apple-darwin/rbd",
        ],
        "a LICENSE file in the repository root is archived beside the three documents"
    );
    assert_eq!(
        body_of(&entries, "rbd-0.1.0-aarch64-apple-darwin/LICENSE"),
        Some(license.as_slice()),
        "the LICENSE entry carries the file from the repository root"
    );
    assert_eq!(
        mode_of(&entries, "rbd-0.1.0-aarch64-apple-darwin/LICENSE"),
        Some(0o644),
        "the archived LICENSE carries the document mode"
    );
}

#[test]
fn a_failed_package_leaves_no_archive_behind() {
    let fixture = Fixture::new("failed-write");
    let name = "rbd-0.1.0-aarch64-apple-darwin.tar.gz";
    // A directory where the archive would land makes the final rename fail.
    fs::create_dir_all(fixture.out_dir.join(name)).expect("create the blocking directory");
    let err = rbd_dist::package(
        &fixture.root,
        &fixture.binary,
        VERSION,
        DARWIN,
        &fixture.out_dir,
    )
    .expect_err("packaging over a directory must fail");
    assert!(err.contains(name), "the error names the archive: {err}");
    let leftovers: Vec<String> = fs::read_dir(&fixture.out_dir)
        .expect("read the output directory")
        .map(|entry| {
            entry
                .expect("directory entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|entry| entry.ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "the temporary archive is removed on failure: {leftovers:?}"
    );
    assert!(
        !fixture.out_dir.join("SHA256SUMS").exists(),
        "SHA256SUMS is only written once the archive has landed"
    );
}

#[test]
fn windows_target_is_a_zip_with_rbd_exe() {
    let fixture = Fixture::new("windows");
    let archive = fixture.package(WINDOWS);
    assert_eq!(
        archive,
        fixture.out_dir.join("rbd-0.1.0-x86_64-pc-windows-msvc.zip"),
        "a windows target is packaged as a zip"
    );

    let entries = zip_entries(&archive);
    assert_eq!(
        names(&entries),
        vec![
            "rbd-0.1.0-x86_64-pc-windows-msvc/CHANGELOG.md",
            "rbd-0.1.0-x86_64-pc-windows-msvc/README.md",
            "rbd-0.1.0-x86_64-pc-windows-msvc/THIRDPARTY-NOTICES.md",
            "rbd-0.1.0-x86_64-pc-windows-msvc/rbd.exe",
        ],
        "exactly the binary and the three documents under the prefix, the binary as rbd.exe"
    );
    assert_eq!(
        body_of(&entries, "rbd-0.1.0-x86_64-pc-windows-msvc/rbd.exe"),
        Some(BINARY_BYTES),
        "the rbd.exe entry carries the built binary"
    );
    assert_eq!(
        mode_of(&entries, "rbd-0.1.0-x86_64-pc-windows-msvc/rbd.exe"),
        Some(0o755),
        "the archived rbd.exe is executable, whatever mode the build left on disk"
    );

    let sums = fs::read_to_string(fixture.out_dir.join("SHA256SUMS")).expect("SHA256SUMS");
    assert_eq!(
        sums,
        format!(
            "{}  rbd-0.1.0-x86_64-pc-windows-msvc.zip\n",
            hex_of(&archive)
        )
    );
}

#[test]
fn two_archives_give_two_sorted_lines() {
    let fixture = Fixture::new("two-archives");
    let darwin = fixture.package(DARWIN);
    let linux = fixture.package(LINUX);
    let expected = format!(
        "{}  rbd-0.1.0-aarch64-apple-darwin.tar.gz\n{}  rbd-0.1.0-x86_64-unknown-linux-gnu.tar.gz\n",
        hex_of(&darwin),
        hex_of(&linux)
    );
    let sums = fs::read_to_string(fixture.out_dir.join("SHA256SUMS")).expect("SHA256SUMS");
    assert_eq!(
        sums, expected,
        "one line per archive, sorted by file name, apple first"
    );

    assert_eq!(
        rbd_dist::write_sums(&fixture.out_dir).expect("write sums"),
        fixture.out_dir.join("SHA256SUMS"),
        "write_sums returns the file it wrote"
    );
    assert_eq!(
        fs::read_to_string(fixture.out_dir.join("SHA256SUMS")).expect("SHA256SUMS"),
        expected,
        "rewriting the sums from the archives present gives the same file"
    );
}

#[test]
fn repackaging_the_same_target_keeps_one_line() {
    let fixture = Fixture::new("repack");
    let first = fixture.package(DARWIN);
    let second = fixture.package(DARWIN);
    assert_eq!(first, second, "the archive keeps its name");
    let sums = fs::read_to_string(fixture.out_dir.join("SHA256SUMS")).expect("SHA256SUMS");
    assert_eq!(
        sums.lines().count(),
        1,
        "one line for the one archive present"
    );
    assert_eq!(
        sums,
        format!(
            "{}  rbd-0.1.0-aarch64-apple-darwin.tar.gz\n",
            hex_of(&second)
        ),
        "repackaging replaces the line instead of adding another"
    );
}

#[test]
fn sums_command_rewrites_the_file_from_the_archives_present() {
    let fixture = Fixture::new("sums-cli");
    let darwin = fixture.package(DARWIN);
    let linux = fixture.package(LINUX);
    fs::remove_file(fixture.out_dir.join("SHA256SUMS")).expect("remove SHA256SUMS");
    fs::write(fixture.out_dir.join("stray.txt"), "not an archive\n").expect("write stray file");

    let out = Command::new(env!("CARGO_BIN_EXE_rbd-dist"))
        .arg("sums")
        .arg(&fixture.out_dir)
        .output()
        .expect("run rbd-dist sums");
    assert!(
        out.status.success(),
        "rbd-dist sums failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let sums = fs::read_to_string(fixture.out_dir.join("SHA256SUMS")).expect("SHA256SUMS");
    assert_eq!(
        sums,
        format!(
            "{}  rbd-0.1.0-aarch64-apple-darwin.tar.gz\n{}  rbd-0.1.0-x86_64-unknown-linux-gnu.tar.gz\n",
            hex_of(&darwin),
            hex_of(&linux)
        ),
        "only rbd-<...>.tar.gz and rbd-<...>.zip files get a line"
    );
}

#[test]
fn host_target_is_one_of_the_release_targets() {
    let _guard = lock_env();
    let host = rbd_dist::host_target().expect("the host target from rustc -vV");
    assert!(
        rbd_dist::RELEASE_TARGETS.contains(&host.as_str()),
        "the host target {host} is not one of the release targets"
    );
}

/// `$RUSTC` may be a wrapper such as `sccache`, whose `-vV` has no `host:` line; the host
/// triple comes from plain `rustc` then instead of `dist` failing.
#[test]
fn host_target_survives_a_wrapper_in_rustc() {
    // The lock keeps the RUSTC override from racing the other tests in this binary.
    let _guard = lock_env();
    let saved = std::env::var_os("RUSTC");
    // A binary whose `-vV` is not rustc's: it exits non-zero and prints no `host:` line.
    std::env::set_var("RUSTC", env!("CARGO_BIN_EXE_rbd-dist"));
    let host = rbd_dist::host_target();
    match saved {
        Some(value) => std::env::set_var("RUSTC", value),
        None => std::env::remove_var("RUSTC"),
    }
    let host = host.expect("the host target falls back to plain rustc");
    assert!(
        rbd_dist::RELEASE_TARGETS.contains(&host.as_str()),
        "the host target {host} is not one of the release targets"
    );
}

#[test]
fn release_version_is_the_workspace_version() {
    let _guard = lock_env();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the workspace root");
    assert_eq!(
        rbd_dist::release_version(root).expect("the rbd-cli package version"),
        env!("CARGO_PKG_VERSION"),
        "every workspace member carries the workspace version"
    );
}
