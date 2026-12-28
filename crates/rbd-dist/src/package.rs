//! Release archives and `SHA256SUMS`.
//!
//! `package` puts a built binary and the three repository documents into
//! `rbd-<version>-<target>.tar.gz` (`.zip` when the target contains `windows`) under a
//! top-level `rbd-<version>-<target>/` directory, then rewrites `SHA256SUMS` from the
//! archives present in the output directory.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// The repository documents shipped beside the binary, in this order.
const DOCUMENTS: [&str; 3] = ["README.md", "CHANGELOG.md", "THIRDPARTY-NOTICES.md"];

/// `rbd.exe` for a windows target, plain `rbd` everywhere else.
pub fn binary_name(target: &str) -> &'static str {
    if is_windows(target) {
        "rbd.exe"
    } else {
        "rbd"
    }
}

/// Package `binary` together with `README.md`, `CHANGELOG.md` and `THIRDPARTY-NOTICES.md`
/// from `root` for `version` and `target`, writing the archive into `out_dir` and
/// refreshing `out_dir/SHA256SUMS`. Returns the archive path.
///
/// Every required input is checked first, so a missing file fails with
/// `missing required file: <path>` before anything is written. No `LICENSE` file is
/// required or archived.
pub fn package(
    root: &Path,
    binary: &Path,
    version: &str,
    target: &str,
    out_dir: &Path,
) -> Result<PathBuf, String> {
    let prefix = format!("rbd-{version}-{target}");
    let files: [(&str, PathBuf); 4] = [
        (binary_name(target), binary.to_path_buf()),
        (DOCUMENTS[0], root.join(DOCUMENTS[0])),
        (DOCUMENTS[1], root.join(DOCUMENTS[1])),
        (DOCUMENTS[2], root.join(DOCUMENTS[2])),
    ];
    for (_, path) in &files {
        if !path.is_file() {
            return Err(format!("missing required file: {}", path.display()));
        }
    }

    let archive = out_dir.join(archive_name(version, target));
    fs::create_dir_all(out_dir)
        .map_err(|err| format!("cannot create {}: {err}", out_dir.display()))?;
    if is_windows(target) {
        write_zip(&archive, &prefix, &files)?;
    } else {
        write_tar_gz(&archive, &prefix, &files)?;
    }
    write_sums(out_dir)?;
    Ok(archive)
}

/// Rewrite `SHA256SUMS` in `out_dir` from the `rbd-*` archives present there, one line per
/// archive in `sha256sum` format (lowercase hex, two spaces, bare file name), sorted by
/// file name. Returns the path of the file it wrote.
pub fn write_sums(out_dir: &Path) -> Result<PathBuf, String> {
    let entries =
        fs::read_dir(out_dir).map_err(|err| format!("cannot read {}: {err}", out_dir.display()))?;
    let mut names: Vec<String> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("cannot read {}: {err}", out_dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("rbd-") && (name.ends_with(".tar.gz") || name.ends_with(".zip")) {
            names.push(name);
        }
    }
    names.sort();

    let mut text = String::new();
    for name in &names {
        let hex = sha256_hex(&out_dir.join(name))?;
        text.push_str(&format!("{hex}  {name}\n"));
    }

    let sums = out_dir.join("SHA256SUMS");
    fs::write(&sums, text).map_err(|err| format!("cannot write {}: {err}", sums.display()))?;
    Ok(sums)
}

fn is_windows(target: &str) -> bool {
    target.contains("windows")
}

fn archive_name(version: &str, target: &str) -> String {
    let stem = format!("rbd-{version}-{target}");
    if is_windows(target) {
        format!("{stem}.zip")
    } else {
        format!("{stem}.tar.gz")
    }
}

/// The four files under the `rbd-<version>-<target>/` prefix, each entry written straight
/// from its source path so the tar keeps the file mode (the binary stays executable).
fn write_tar_gz(archive: &Path, prefix: &str, files: &[(&str, PathBuf)]) -> Result<(), String> {
    let file = fs::File::create(archive)
        .map_err(|err| format!("cannot create {}: {err}", archive.display()))?;
    let mut builder = tar::Builder::new(GzEncoder::new(file, Compression::default()));
    for (name, path) in files {
        let entry = format!("{prefix}/{name}");
        builder
            .append_path_with_name(path, &entry)
            .map_err(|err| format!("cannot add {} as {entry}: {err}", path.display()))?;
    }
    let encoder = builder
        .into_inner()
        .map_err(|err| format!("cannot finish {}: {err}", archive.display()))?;
    encoder
        .finish()
        .map_err(|err| format!("cannot finish {}: {err}", archive.display()))?;
    Ok(())
}

fn write_zip(archive: &Path, prefix: &str, files: &[(&str, PathBuf)]) -> Result<(), String> {
    let file = fs::File::create(archive)
        .map_err(|err| format!("cannot create {}: {err}", archive.display()))?;
    let mut zip = ZipWriter::new(file);
    for (name, path) in files {
        let mode = if *name == "rbd.exe" { 0o755 } else { 0o644 };
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(mode);
        let entry = format!("{prefix}/{name}");
        zip.start_file(&entry, options)
            .map_err(|err| format!("cannot add {} as {entry}: {err}", path.display()))?;
        let mut input =
            fs::File::open(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        let mut buffer = Vec::new();
        input
            .read_to_end(&mut buffer)
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        zip.write_all(&buffer)
            .map_err(|err| format!("cannot write {entry} into {}: {err}", archive.display()))?;
    }
    zip.finish()
        .map_err(|err| format!("cannot finish {}: {err}", archive.display()))?;
    Ok(())
}

/// The lowercase hex SHA-256 of a file, streamed in chunks so a large archive is not read
/// into memory whole.
fn sha256_hex(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok(hex)
}
