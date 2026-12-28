//! rbd-dist: the release packaging tool behind the `dist`, `sums` and `notices`
//! mise tasks. Argument parsing and output only; the work lives in the library.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "rbd-dist",
    about = "Package rbd releases: archives, checksums and third-party notices"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Render THIRDPARTY-NOTICES.md from the dependency tree of the workspace.
    Notices {
        /// Write the file at the workspace root instead of printing it.
        #[arg(long)]
        write: bool,
    },
    /// Package an already-built binary into a release archive and refresh SHA256SUMS.
    Package {
        /// Repository root holding README.md, CHANGELOG.md and THIRDPARTY-NOTICES.md.
        #[arg(long)]
        root: PathBuf,
        /// The built rbd binary; it is archived as rbd (rbd.exe for windows targets).
        #[arg(long)]
        binary: PathBuf,
        /// Release version, e.g. 0.1.0.
        #[arg(long)]
        version: String,
        /// Target triple the binary was built for.
        #[arg(long)]
        target: String,
        /// Directory the archive and SHA256SUMS are written to.
        #[arg(long)]
        out_dir: PathBuf,
    },
    /// Rewrite SHA256SUMS from the rbd-* archives in a directory.
    Sums {
        /// Directory holding the release archives.
        dir: PathBuf,
    },
    /// Build the release binary for a target and package it into dist/.
    Dist {
        /// Target triple; defaults to RBD_TARGET, else the host rustc builds for.
        #[arg(long)]
        target: Option<String>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("rbd-dist: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Notices { write } => notices(write),
        Command::Package {
            root,
            binary,
            version,
            target,
            out_dir,
        } => {
            let archive = rbd_dist::package(&root, &binary, &version, &target, &out_dir)?;
            eprintln!("wrote {}", archive.display());
            Ok(())
        }
        Command::Sums { dir } => {
            let sums = rbd_dist::write_sums(&dir)?;
            eprintln!("wrote {}", sums.display());
            Ok(())
        }
        Command::Dist { target } => dist(target),
    }
}

fn notices(write: bool) -> Result<(), String> {
    let cwd = current_dir()?;
    let root = rbd_dist::workspace_root(&cwd)?;
    let text = rbd_dist::notices::render_notices(&root)?;
    if write {
        let path = root.join("THIRDPARTY-NOTICES.md");
        std::fs::write(&path, text)
            .map_err(|err| format!("cannot write {}: {err}", path.display()))?;
        eprintln!("wrote {}", path.display());
    } else {
        print!("{text}");
    }
    Ok(())
}

/// Build the release binary for the target, then package it into `<root>/dist`.
fn dist(target: Option<String>) -> Result<(), String> {
    let cwd = current_dir()?;
    let root = rbd_dist::workspace_root(&cwd)?;
    let host = rbd_dist::host_target()?;
    let target = resolve_target(target, &host);
    let version = rbd_dist::release_version(&root)?;

    // A host build needs no `--target` and lands in `target/release`; a cross target lands
    // in `target/<target>/release`. `CARGO_TARGET_DIR` moves the target directory itself.
    let cross = target != host;
    let mut args = vec!["build", "--release", "--offline", "--locked"];
    if cross {
        args.push("--target");
        args.push(&target);
    }
    eprintln!("building rbd {version} for {target}");
    rbd_dist::run_cargo_streaming(&args, &root)?;

    let mut release_dir = target_dir(&root);
    if cross {
        release_dir.push(&target);
    }
    release_dir.push("release");
    let binary = release_dir.join(rbd_dist::binary_name(&target));
    let archive = rbd_dist::package(&root, &binary, &version, &target, &root.join("dist"))?;
    eprintln!("wrote {}", archive.display());
    Ok(())
}

/// `--target`, else `RBD_TARGET`, else the host rustc builds for.
fn resolve_target(target: Option<String>, host: &str) -> String {
    if let Some(target) = target.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return target.to_string();
    }
    if let Ok(target) = std::env::var("RBD_TARGET") {
        let target = target.trim();
        if !target.is_empty() {
            return target.to_string();
        }
    }
    host.to_string()
}

/// Cargo's target directory: `$CARGO_TARGET_DIR` when set (absolute, or relative to the
/// workspace root, where the build runs), else `<root>/target`.
fn target_dir(root: &Path) -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => {
            let dir = PathBuf::from(dir);
            if dir.is_absolute() {
                dir
            } else {
                root.join(dir)
            }
        }
        _ => root.join("target"),
    }
}

fn current_dir() -> Result<PathBuf, String> {
    std::env::current_dir().map_err(|err| format!("cannot resolve the current directory: {err}"))
}
