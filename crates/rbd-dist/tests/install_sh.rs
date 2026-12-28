//! `install.sh` against a local release fixture: install, PATH hint, checksum
//! refusal, missing sums line, unsupported architecture and paths with spaces.

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};

const VERSION: &str = "0.1.0";
const BINARY: &str = "#!/bin/sh\necho \"rbd 0.1.0 (test)\"\n";

/// The tools `install.sh` needs: sh, uname, tar, cp, mkdir, chmod, mktemp, rm and a
/// SHA-256 tool (`sha256sum` on Linux, `shasum` on macOS). This PATH is deliberately
/// small, but it does not by itself rule out a remote fetch: on macOS `/usr/bin` holds
/// curl, and on Windows Git Bash has its own tools. Every test points `RBD_RELEASE_BASE`
/// at a local directory, so `install.sh` never fetches.
const SYSTEM_PATH: &str = "/usr/bin:/bin";

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/rbd-dist lives two levels below the workspace root")
}

fn install_script() -> PathBuf {
    workspace_root().join("install.sh")
}

/// The release target for this host, as `install.sh` detects it with `uname`.
fn host_target() -> String {
    let os = match std::env::consts::OS {
        "macos" => "apple-darwin",
        "linux" => "unknown-linux-gnu",
        "windows" => "pc-windows-msvc",
        other => panic!("install.sh is not tested on OS {other}"),
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        "x86_64" => "x86_64",
        other => panic!("install.sh is not tested on architecture {other}"),
    };
    format!("{arch}-{os}")
}

fn archive_name(target: &str) -> String {
    format!("rbd-{VERSION}-{target}.tar.gz")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        write!(&mut hex, "{byte:02x}").expect("write hex into a String");
    }
    hex
}

fn write_tar_gz(archive: &Path, target: &str) {
    let data = BINARY.as_bytes();
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(data.len() as u64);
    header.set_mode(0o755);
    let file = fs::File::create(archive).expect("create fixture archive");
    let encoder = GzEncoder::new(file, Compression::default());
    let mut builder = tar::Builder::new(encoder);
    builder
        .append_data(&mut header, format!("rbd-{VERSION}-{target}/rbd"), data)
        .expect("append rbd to the fixture archive");
    let encoder = builder.into_inner().expect("finish the tar stream");
    encoder.finish().expect("finish the gzip stream");
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)
        .expect("stat fixture script")
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod fixture script");
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}

/// `install.sh` supports macOS and Linux only; on Windows the tests skip with a message.
fn skip_on_windows() -> bool {
    if cfg!(windows) {
        eprintln!("skipping install.sh test: install.sh supports macOS and Linux only");
        true
    } else {
        false
    }
}

/// A local release fixture: `<base>/<release_dir>/v0.1.0/` holding the host archive and
/// its `SHA256SUMS`, plus a fresh HOME and destination directory. Removed on drop.
struct Fixture {
    base: PathBuf,
    release_base: PathBuf,
    home: PathBuf,
    target: String,
}

impl Fixture {
    fn new(tag: &str) -> Fixture {
        Fixture::with_release_dir(tag, "release")
    }

    fn with_release_dir(tag: &str, release_dir: &str) -> Fixture {
        let base =
            std::env::temp_dir().join(format!("rbd-dist-install-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let home = base.join("home");
        fs::create_dir_all(&home).expect("create fixture home");
        let release_base = base.join(release_dir);
        let target = host_target();
        let version_dir = release_base.join(format!("v{VERSION}"));
        fs::create_dir_all(&version_dir).expect("create release version directory");
        let name = archive_name(&target);
        let archive = version_dir.join(&name);
        write_tar_gz(&archive, &target);
        let bytes = fs::read(&archive).expect("read fixture archive");
        fs::write(
            version_dir.join("SHA256SUMS"),
            format!("{}  {}\n", sha256_hex(&bytes), name),
        )
        .expect("write fixture SHA256SUMS");
        Fixture {
            base,
            release_base,
            home,
            target,
        }
    }

    fn archive_name(&self) -> String {
        archive_name(&self.target)
    }

    fn archive_path(&self) -> PathBuf {
        self.release_base
            .join(format!("v{VERSION}"))
            .join(self.archive_name())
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

fn run_install(
    fixture: &Fixture,
    dir: Option<&Path>,
    path_env: &OsStr,
    release_base: &OsStr,
) -> Output {
    let mut cmd = Command::new("sh");
    cmd.arg(install_script());
    if let Some(dir) = dir {
        cmd.arg("--dir").arg(dir);
    }
    cmd.env("RBD_RELEASE_BASE", release_base)
        .env("RBD_VERSION", VERSION)
        .env("HOME", &fixture.home)
        .env("PATH", path_env);
    cmd.output().expect("run sh install.sh")
}

fn system_path() -> OsString {
    SYSTEM_PATH.into()
}

/// Run the installed fixture binary and return its stdout.
fn run_installed(rbd: &Path) -> String {
    let out = Command::new(rbd)
        .output()
        .unwrap_or_else(|err| panic!("run {}: {err}", rbd.display()));
    assert!(
        out.status.success(),
        "installed rbd failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn installs_into_dir_and_prints_path_hint() {
    if skip_on_windows() {
        return;
    }
    let fixture = Fixture::new("install");
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&fixture, None, &system_path(), &release_base);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "install.sh failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dest = fixture.home.join(".local/bin");
    assert!(
        stdout.contains("installed rbd 0.1.0 to"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "installed rbd {VERSION} to {}",
            dest.join("rbd").display()
        )),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("export PATH="), "stdout: {stdout}");
    let installed = dest.join("rbd");
    assert_eq!(run_installed(&installed), "rbd 0.1.0 (test)");
}

#[test]
fn no_path_hint_when_dest_is_on_path() {
    if skip_on_windows() {
        return;
    }
    let fixture = Fixture::new("onpath");
    let dest = fixture.dest();
    let release_base = OsString::from(format!("file://{}", fixture.release_base.display()));
    let path_env = OsString::from(format!("{}:{SYSTEM_PATH}", dest.display()));
    let out = run_install(&fixture, Some(&dest), &path_env, &release_base);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "install.sh failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("installed rbd 0.1.0 to"),
        "stdout: {stdout}"
    );
    assert!(
        !stdout.contains("export PATH="),
        "PATH hint printed although {dest:?} is on PATH: {stdout}"
    );
    assert!(dest.join("rbd").is_file(), "rbd was not installed");
}

#[test]
fn tampered_archive_is_refused() {
    if skip_on_windows() {
        return;
    }
    let fixture = Fixture::new("tampered");
    let name = fixture.archive_name();
    let mut archive = OpenOptions::new()
        .append(true)
        .open(fixture.archive_path())
        .expect("open fixture archive for append");
    archive
        .write_all(b"x")
        .expect("tamper with fixture archive");
    let dest = fixture.dest();
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&fixture, Some(&dest), &system_path(), &release_base);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "install.sh accepted a tampered archive"
    );
    assert!(
        stderr.contains(&format!("checksum mismatch for {name}")),
        "stderr: {stderr}"
    );
    assert!(
        !dest.join("rbd").exists(),
        "a tampered archive installed rbd"
    );
}

#[test]
fn missing_sums_line_is_refused() {
    if skip_on_windows() {
        return;
    }
    let fixture = Fixture::new("nosums");
    let name = fixture.archive_name();
    fs::write(fixture.sums_path(), "").expect("empty SHA256SUMS");
    let dest = fixture.dest();
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&fixture, Some(&dest), &system_path(), &release_base);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "install.sh installed without a checksum line"
    );
    assert!(
        stderr.contains(&format!("no checksum for {name} in SHA256SUMS")),
        "stderr: {stderr}"
    );
    assert!(
        !dest.join("rbd").exists(),
        "rbd was installed without a checksum line"
    );
}

#[test]
fn unsupported_arch_is_refused() {
    if skip_on_windows() {
        return;
    }
    let fixture = Fixture::new("arch");
    let shim = fixture.base.join("shim");
    fs::create_dir_all(&shim).expect("create shim directory");
    let uname = shim.join("uname");
    fs::write(
        &uname,
        "#!/bin/sh\ncase \"${1:-}\" in\n  -s) echo Linux ;;\n  -m) echo riscv64 ;;\n  *) echo unknown ;;\nesac\n",
    )
    .expect("write uname shim");
    make_executable(&uname);
    let path_env = OsString::from(format!("{}:{SYSTEM_PATH}", shim.display()));
    let dest = fixture.dest();
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&fixture, Some(&dest), &path_env, &release_base);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "install.sh accepted an unsupported architecture"
    );
    assert!(stderr.contains("unsupported"), "stderr: {stderr}");
    assert!(stderr.contains("riscv64"), "stderr: {stderr}");
    assert!(!dest.join("rbd").exists(), "rbd was installed anyway");
}

#[test]
fn directory_with_spaces_works() {
    if skip_on_windows() {
        return;
    }
    let fixture = Fixture::with_release_dir("spaces", "release dir");
    let dest = fixture.base.join("a b/bin");
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&fixture, Some(&dest), &system_path(), &release_base);
    assert!(
        out.status.success(),
        "install.sh failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let installed = dest.join("rbd");
    assert_eq!(run_installed(&installed), "rbd 0.1.0 (test)");
}

#[test]
fn help_prints_usage_without_installing() {
    if skip_on_windows() {
        return;
    }
    let fixture = Fixture::new("help");
    let release_base = fixture.release_base.clone().into_os_string();
    let out = Command::new("sh")
        .arg(install_script())
        .arg("--help")
        .env("RBD_RELEASE_BASE", release_base)
        .env("HOME", &fixture.home)
        .env("PATH", system_path())
        .output()
        .expect("run sh install.sh --help");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "install.sh --help failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("Usage: install.sh"), "stdout: {stdout}");
    assert!(
        !fixture.home.join(".local/bin/rbd").exists(),
        "--help installed rbd into the default destination"
    );
    assert_eq!(
        fs::read_dir(&fixture.home)
            .expect("read the fixture home")
            .count(),
        0,
        "--help wrote into the fixture home"
    );
}

#[test]
fn missing_archive_is_refused() {
    if skip_on_windows() {
        return;
    }
    let fixture = Fixture::new("missing-archive");
    let name = fixture.archive_name();
    fs::remove_file(fixture.archive_path()).expect("remove the fixture archive");
    let dest = fixture.dest();
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&fixture, Some(&dest), &system_path(), &release_base);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "install.sh installed from a release without the archive"
    );
    assert!(stderr.contains(&name), "stderr: {stderr}");
    assert!(
        !dest.join("rbd").exists(),
        "rbd was installed from a missing archive"
    );
}

#[test]
fn missing_release_directory_is_refused() {
    if skip_on_windows() {
        return;
    }
    let fixture = Fixture::new("missing-release-dir");
    let version_dir = fixture.release_base.join(format!("v{VERSION}"));
    fs::remove_dir_all(&version_dir).expect("remove the fixture release directory");
    let dest = fixture.dest();
    let release_base = fixture.release_base.clone().into_os_string();
    let out = run_install(&fixture, Some(&dest), &system_path(), &release_base);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "install.sh installed from a missing release directory"
    );
    assert!(
        stderr.contains("release directory not found"),
        "stderr: {stderr}"
    );
    assert!(
        !dest.join("rbd").exists(),
        "rbd was installed from a missing release directory"
    );
}

#[test]
fn trailing_slash_in_dir_is_normalised() {
    if skip_on_windows() {
        return;
    }
    let fixture = Fixture::new("slash");
    let dest = fixture.dest();
    let dest_with_slash = format!("{}/", dest.display());
    let release_base = fixture.release_base.clone().into_os_string();
    let path_env = OsString::from(format!("{}:{SYSTEM_PATH}", dest.display()));
    let out = run_install(
        &fixture,
        Some(Path::new(&dest_with_slash)),
        &path_env,
        &release_base,
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "install.sh failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dest.join("rbd").is_file(), "rbd was not installed");
    assert!(
        stdout.contains(&format!(
            "installed rbd {VERSION} to {}/rbd",
            dest.display()
        )),
        "stdout: {stdout}"
    );
    assert!(
        !stdout.contains("export PATH="),
        "PATH hint printed although {dest:?} is on PATH: {stdout}"
    );
}
