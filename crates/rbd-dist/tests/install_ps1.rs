//! `install.ps1` against a local release fixture. Runs on `windows-latest` and
//! `ubuntu-latest` in CI (both carry PowerShell or pwsh); skips locally when
//! PowerShell is absent, and on hosts that cannot report the x64 architecture the
//! fixture targets.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const VERSION: &str = "0.1.0";
const TARGET: &str = "x86_64-pc-windows-msvc";
const EXE_BYTES: &[u8] = b"fixture rbd.exe\n";

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/rbd-dist lives two levels below the workspace root")
}

fn install_script() -> PathBuf {
    workspace_root().join("install.ps1")
}

fn archive_name() -> String {
    format!("rbd-{VERSION}-{TARGET}.zip")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        write!(&mut hex, "{byte:02x}").expect("write hex into a String");
    }
    hex
}

fn write_zip(archive: &Path) {
    let file = fs::File::create(archive).expect("create fixture zip");
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o755);
    zip.start_file(format!("rbd-{VERSION}-{TARGET}/rbd.exe"), options)
        .expect("start rbd.exe entry");
    zip.write_all(EXE_BYTES).expect("write rbd.exe entry");
    zip.finish().expect("finish the fixture zip");
}

fn runs(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

/// Find PowerShell: `pwsh -v` first, then `powershell -v`. Windows PowerShell 5.1 has
/// no bare `-v` switch, so a plain no-profile probe is the fallback.
fn find_powershell() -> Option<String> {
    for program in ["pwsh", "powershell"] {
        if runs(program, &["-v"]) {
            return Some(program.to_string());
        }
    }
    for program in ["pwsh", "powershell"] {
        if runs(program, &["-NoProfile", "-Command", "exit 0"]) {
            return Some(program.to_string());
        }
    }
    None
}

fn ci_is_set() -> bool {
    match std::env::var("CI") {
        Ok(value) => !value.is_empty() && value != "false",
        Err(_) => false,
    }
}

/// The PowerShell to run with, or `None` when the test must skip. Missing PowerShell
/// fails in CI; the macOS and non-x64 skips cover hosts whose OSArchitecture the
/// x86_64 Windows fixture cannot exercise.
fn powershell_or_skip(test: &str) -> Option<String> {
    let Some(ps) = find_powershell() else {
        if ci_is_set() {
            panic!("pwsh/powershell is required in CI (install_ps1::{test})");
        }
        eprintln!("skipping install_ps1::{test}: neither pwsh nor powershell is available");
        return None;
    };
    if cfg!(target_os = "macos") && !ci_is_set() {
        eprintln!("skipping install_ps1::{test} on macOS: the fixture targets {TARGET}");
        return None;
    }
    if !cfg!(target_arch = "x86_64") {
        eprintln!(
            "skipping install_ps1::{test}: the fixture targets {TARGET} and this host reports {} architecture",
            std::env::consts::ARCH
        );
        return None;
    }
    Some(ps)
}

/// A local release fixture: `<base>/<release_dir>/v0.1.0/` holding the Windows zip and
/// its `SHA256SUMS`. Removed on drop.
struct Fixture {
    base: PathBuf,
    release_base: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Fixture {
        Fixture::with_release_dir(tag, "release")
    }

    fn with_release_dir(tag: &str, release_dir: &str) -> Fixture {
        let base =
            std::env::temp_dir().join(format!("rbd-dist-install-ps1-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let release_base = base.join(release_dir);
        let version_dir = release_base.join(format!("v{VERSION}"));
        fs::create_dir_all(&version_dir).expect("create release version directory");
        let name = archive_name();
        let archive = version_dir.join(&name);
        write_zip(&archive);
        let bytes = fs::read(&archive).expect("read fixture zip");
        fs::write(
            version_dir.join("SHA256SUMS"),
            format!("{}  {}\n", sha256_hex(&bytes), name),
        )
        .expect("write fixture SHA256SUMS");
        Fixture { base, release_base }
    }

    fn archive_path(&self) -> PathBuf {
        self.release_base
            .join(format!("v{VERSION}"))
            .join(archive_name())
    }

    fn sums_path(&self) -> PathBuf {
        self.release_base
            .join(format!("v{VERSION}"))
            .join("SHA256SUMS")
    }

    fn dest(&self) -> PathBuf {
        self.base.join("dest")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn run_install(ps: &str, dir: &Path, release_base: &OsStr) -> Output {
    Command::new(ps)
        .args(["-NoProfile", "-File"])
        .arg(install_script())
        .arg("-Dir")
        .arg(dir)
        .env("RBD_RELEASE_BASE", release_base)
        .env("RBD_VERSION", VERSION)
        .output()
        .unwrap_or_else(|err| panic!("run {ps} install.ps1: {err}"))
}

fn combined(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn installs_and_prints_path_hint() {
    let Some(ps) = powershell_or_skip("installs_and_prints_path_hint") else {
        return;
    };
    let fixture = Fixture::new("install");
    let dest = fixture.dest();
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&ps, &dest, &release_base);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let output = combined(&out);
    assert!(out.status.success(), "install.ps1 failed: {output}");
    assert!(
        stdout.contains("installed rbd 0.1.0 to"),
        "stdout: {stdout}"
    );
    let installed = dest.join("rbd.exe");
    assert!(
        installed.is_file(),
        "missing installed binary {}",
        installed.display()
    );
    assert_eq!(
        fs::read(&installed).expect("read installed rbd.exe"),
        EXE_BYTES
    );
    assert!(output.contains("PATH"), "expected a PATH hint: {output}");
}

#[test]
fn directory_with_spaces_works() {
    let Some(ps) = powershell_or_skip("directory_with_spaces_works") else {
        return;
    };
    let fixture = Fixture::with_release_dir("spaces", "release dir");
    let dest = fixture.base.join("a b/bin");
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&ps, &dest, &release_base);
    let output = combined(&out);
    assert!(out.status.success(), "install.ps1 failed: {output}");
    let installed = dest.join("rbd.exe");
    assert_eq!(
        fs::read(&installed).expect("read installed rbd.exe"),
        EXE_BYTES
    );
}

#[test]
fn tampered_archive_is_refused() {
    let Some(ps) = powershell_or_skip("tampered_archive_is_refused") else {
        return;
    };
    let fixture = Fixture::new("tampered");
    let name = archive_name();
    let mut archive = OpenOptions::new()
        .append(true)
        .open(fixture.archive_path())
        .expect("open fixture zip for append");
    archive.write_all(b"x").expect("tamper with fixture zip");
    let dest = fixture.dest();
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&ps, &dest, &release_base);
    let output = combined(&out);
    assert!(
        !out.status.success(),
        "install.ps1 accepted a tampered archive"
    );
    assert!(
        output.contains(&format!("checksum mismatch for {name}")),
        "output: {output}"
    );
    assert!(
        !dest.join("rbd.exe").exists(),
        "a tampered archive installed rbd.exe"
    );
}

#[test]
fn missing_sums_line_is_refused() {
    let Some(ps) = powershell_or_skip("missing_sums_line_is_refused") else {
        return;
    };
    let fixture = Fixture::new("nosums");
    let name = archive_name();
    fs::write(fixture.sums_path(), "").expect("empty SHA256SUMS");
    let dest = fixture.dest();
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&ps, &dest, &release_base);
    let output = combined(&out);
    assert!(
        !out.status.success(),
        "install.ps1 installed without a checksum line"
    );
    assert!(
        output.contains(&format!("no checksum for {name} in SHA256SUMS")),
        "output: {output}"
    );
    assert!(
        !dest.join("rbd.exe").exists(),
        "rbd.exe was installed without a checksum line"
    );
}
