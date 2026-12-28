//! rbd-dist: the release packaging tool behind the `dist`, `sums` and `notices`
//! mise tasks. Argument parsing and output only; the work lives in the library.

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
        Command::Notices { write } => {
            let cwd = std::env::current_dir()
                .map_err(|err| format!("cannot resolve the current directory: {err}"))?;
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
    }
}
