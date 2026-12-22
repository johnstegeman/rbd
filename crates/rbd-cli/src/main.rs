//! rbd: the command-line front end. Argument parsing and output formatting
//! only; every operation lives in `rbd-core`.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use rbd_core::{
    init_store, resolve_store, Envelope, Error, InitOptions, InitOutcome, ResolveRequest,
    WhereOutput,
};

/// The global flags are parsed and carried; the commands that consume them
/// arrive with their milestones.
#[allow(dead_code)]
#[derive(Parser)]
#[command(
    name = "rbd",
    version,
    about = "relate beads: a graph-native issue tracker"
)]
struct Cli {
    /// Print output as a JSON envelope.
    #[arg(long, global = true)]
    json: bool,

    /// The store directory (same as RBD_DIR).
    #[arg(long, global = true, value_name = "PATH")]
    dir: Option<PathBuf>,

    /// The actor recorded on changes (default RBD_ACTOR, then git user name).
    #[arg(long, global = true, value_name = "NAME")]
    actor: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

/// The subcommands available so far.
#[derive(Subcommand)]
enum Command {
    /// Show which store rbd resolves from this directory.
    Where,
    /// Create a store for this directory; a rerun writes nothing.
    Init {
        /// The issue id prefix (lowercase ASCII letters and digits).
        #[arg(long, value_name = "PREFIX")]
        prefix: Option<String>,
        /// The git remote URL for the data branch (default: the project
        /// repository's origin remote).
        #[arg(long, value_name = "URL")]
        remote: Option<String>,
        /// Create a local-only store without a remote.
        #[arg(long)]
        local: bool,
    },
}

fn run() -> Result<(), Error> {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) if err.use_stderr() => return Err(Error::Usage(clap_message(&err))),
        Err(err) => {
            // --help and --version: clap's own output, exit 0.
            let _ = err.print();
            return Ok(());
        }
    };
    match &cli.command {
        Some(Command::Where) => cmd_where(&cli),
        Some(Command::Init {
            prefix,
            remote,
            local,
        }) => cmd_init(&cli, prefix.clone(), remote.clone(), *local),
        None => Err(Error::Usage(
            "no command given; run `rbd --help`".to_string(),
        )),
    }
}

/// `rbd where`: resolve the store for the current directory and print it.
fn cmd_where(cli: &Cli) -> Result<(), Error> {
    let cwd = std::env::current_dir()
        .map_err(|err| Error::Unexpected(format!("cannot read the current directory: {err}")))?;
    let env_dir = std::env::var_os("RBD_DIR").filter(|value| !value.is_empty());
    let request = ResolveRequest::new(cwd, cli.dir.clone(), env_dir);
    let output = resolve_store(&request)?;
    if cli.json {
        println!("{}", Envelope::success(&output).to_json());
    } else {
        print_where(&output);
    }
    Ok(())
}

/// `rbd init`: resolve first (a found store is a rerun that writes nothing);
/// create the store only when resolution finds nothing.
fn cmd_init(
    cli: &Cli,
    prefix: Option<String>,
    remote: Option<String>,
    local: bool,
) -> Result<(), Error> {
    let cwd = std::env::current_dir()
        .map_err(|err| Error::Unexpected(format!("cannot read the current directory: {err}")))?;
    let env_dir = std::env::var_os("RBD_DIR").filter(|value| !value.is_empty());
    let explicit = cli.dir.is_some() || env_dir.is_some();
    let options = InitOptions {
        cwd,
        dir_flag: cli.dir.clone(),
        env_dir,
        prefix,
        remote,
        local,
    };
    let outcome = init_store(&options)?;
    if cli.json {
        println!("{}", Envelope::success(&outcome).to_json());
    } else {
        print_init(&outcome, explicit);
    }
    Ok(())
}

/// The text form of `init` (section 4b): the result line goes to stdout, a
/// warning would go to stderr.
fn print_init(outcome: &InitOutcome, explicit: bool) {
    if outcome.created {
        println!(
            "initialized rbd store at {} (prefix {})",
            outcome.store.display(),
            outcome.prefix
        );
        match &outcome.remote {
            Some(remote) => println!("sync is available via {remote}"),
            None => println!("sync is unavailable (no remote configured)"),
        }
    } else {
        let mut line = format!("store already exists at {}", outcome.store.display());
        if let Some(stub) = &outcome.redirected_from {
            line.push_str(&format!(" (redirected from {})", stub.display()));
        }
        if !explicit {
            line.push_str("; use --dir to create a separate store elsewhere");
        }
        println!("{line}");
    }
}

/// The text form of `where` (section 4): one `label: value` line per field,
/// `redirected_from` only when a redirect was followed.
fn print_where(output: &WhereOutput) {
    println!("store: {}", output.store.display());
    println!("data: {}", output.data.display());
    println!("prefix: {}", output.prefix);
    println!("kind: {}", output.kind.as_str());
    println!("resolved_by: {}", output.resolved_by.as_str());
    if let Some(from) = &output.redirected_from {
        println!("redirected_from: {}", from.display());
    }
    println!("cwd: {}", output.cwd.display());
}

/// Clap's rendered error without its own `error: ` prefix, which `report`
/// adds back (JSON and text errors carry the same message).
fn clap_message(err: &clap::Error) -> String {
    let rendered = err.to_string();
    rendered
        .strip_prefix("error: ")
        .unwrap_or(&rendered)
        .trim_end()
        .to_string()
}

fn report(err: &Error, json: bool) {
    if json {
        println!("{}", Envelope::failure(err).to_json());
    } else {
        eprintln!("error: {err}");
    }
}

fn main() -> ExitCode {
    let json = std::env::args().any(|arg| arg == "--json");
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            report(&err, json);
            ExitCode::from(err.exit_code())
        }
    }
}
