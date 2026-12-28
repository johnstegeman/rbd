//! Release archives and `SHA256SUMS`.
//!
//! `package` puts a built binary and the three repository documents into
//! `rbd-<version>-<target>.tar.gz` (`.zip` when the target contains `windows`) under a
//! top-level `rbd-<version>-<target>/` directory, then rewrites `SHA256SUMS` from the
//! archives present in the output directory.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// The permission bits the archived binary carries: it is what gets unpacked and executed,
/// so it is archived as `0755` whatever mode the build left on disk.
const BINARY_MODE: u32 = 0o755;

/// The permission bits the three documents carry.
const DOCUMENT_MODE: u32 = 0o644;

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
/// `missing required file: <path>` before anything is written. A `LICENSE` file in `root`
/// is archived when present; it is never required. The archive is written under a
/// temporary name inside `out_dir` and renamed into place on success, so a failed write
/// leaves no `rbd-*` file that `SHA256SUMS` would list.
pub fn package(
    root: &Path,
    binary: &Path,
    version: &str,
    target: &str,
    out_dir: &Path,
) -> Result<PathBuf, String> {
    let prefix = format!("rbd-{version}-{target}");
    let mut files: Vec<(&str, PathBuf, u32)> = vec![
        (binary_name(target), binary.to_path_buf(), BINARY_MODE),
        ("README.md", root.join("README.md"), DOCUMENT_MODE),
        ("CHANGELOG.md", root.join("CHANGELOG.md"), DOCUMENT_MODE),
        (
            "THIRDPARTY-NOTICES.md",
            root.join("THIRDPARTY-NOTICES.md"),
            DOCUMENT_MODE,
        ),
    ];
    for (_, path, _) in &files {
        if !path.is_file() {
            return Err(format!("missing required file: {}", path.display()));
        }
    }
    let license = root.join("LICENSE");
    if license.is_file() {
        files.push(("LICENSE", license, DOCUMENT_MODE));
    }

    let name = archive_name(version, target);
    let archive = out_dir.join(&name);
    // The temp name starts with a dot and ends in `.tmp`, so `write_sums` cannot mistake
    // it for an archive while it is being written.
    let temp = out_dir.join(format!(".{name}.{}.tmp", std::process::id()));
    fs::create_dir_all(out_dir)
        .map_err(|err| format!("cannot create {}: {err}", out_dir.display()))?;
    let written = if is_windows(target) {
        write_zip(&temp, &prefix, &files)
    } else {
        write_tar_gz(&temp, &prefix, &files)
    };
    if let Err(err) = written {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&temp, &archive) {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "cannot rename {} to {}: {err}",
            temp.display(),
            archive.display()
        ));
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

/// The archived files as tar entries under `rbd-<version>-<target>/`, each streaming from
/// its source path with the mode the files table carries (no uid, gid or mtime), so the
/// archive is byte-reproducible for a given set of inputs.
fn write_tar_gz(
    archive: &Path,
    prefix: &str,
    files: &[(&str, PathBuf, u32)],
) -> Result<(), String> {
    let file = fs::File::create(archive)
        .map_err(|err| format!("cannot create {}: {err}", archive.display()))?;
    let mut builder = tar::Builder::new(GzEncoder::new(file, Compression::default()));
    for (name, path, mode) in files {
        let metadata =
            fs::metadata(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(metadata.len());
        header.set_mode(*mode);
        let mut input =
            fs::File::open(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        let entry = format!("{prefix}/{name}");
        builder
            .append_data(&mut header, &entry, &mut input)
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

fn write_zip(archive: &Path, prefix: &str, files: &[(&str, PathBuf, u32)]) -> Result<(), String> {
    let file = fs::File::create(archive)
        .map_err(|err| format!("cannot create {}: {err}", archive.display()))?;
    let mut zip = ZipWriter::new(file);
    for (name, path, mode) in files {
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(*mode);
        let entry = format!("{prefix}/{name}");
        zip.start_file(&entry, options)
            .map_err(|err| format!("cannot add {} as {entry}: {err}", path.display()))?;
        let mut input =
            fs::File::open(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        io::copy(&mut input, &mut zip)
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
        // Writing into a String cannot fail.
        write!(&mut hex, "{byte:02x}").expect("write hex into a String");
    }
    Ok(hex)
}
