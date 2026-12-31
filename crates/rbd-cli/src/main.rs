//! rbd: the command-line front end. Argument parsing and output formatting
//! only; every operation lives in `rbd-core`.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::builder::TypedValueParser;
use clap::{Parser, Subcommand};
use rbd_core::{
    add_comment, add_gate_fields, blocked_issues, claim_issue, clear_conflicts, close_issues,
    close_wisp, convert_from_bd, create_issue, create_wisp, delete_wisp, dep_add, dep_list,
    dep_remove, doctor, doctor_conflicts, doctor_timed, export_lines, forget, git_user_name,
    init_store, lint_issues, list_comments, list_formulas, list_gates, list_issues, list_memories,
    list_wisps, mol_current, mol_pour, mol_ready, mol_show, now_rfc3339_millis, now_unix_millis,
    parse_wisp_age, prime, promote_wisp, ready_issues, recall, release_issue, remember,
    reopen_issues, resolve_actor, resolve_gate, resolve_store, run_merge_driver, show_issue,
    show_wisp, stale_issues, stats, sync_dry_run, sync_store, update_routed, wisp_gc,
    with_store_read, with_store_write, CloseWarning, Comment, Config, ConflictRecord,
    ConversionReport, ConvertInput, ConvertRequest, CurrentFrame, Digest, DoctorOptions,
    DoctorReport, DryRunOutcome, EdgeRef, Edges, Envelope, Error, FullIssue, Gate, GateFields,
    GcOutcome, InitOptions, InitOutcome, IssueRow, IssueUpdate, LintFilter, LintRules, ListFilter,
    MoleculeShow, NewIssue, PourOutcome, PourRequest, PrimeOptions, PrimeWorkspace, PromoteOutcome,
    ResolveRequest, StaleFilter, StaleRow, Stats, SyncOptions, SyncOutcome, UpdateOutcome,
    WhereOutput, Wisp, DEFAULT_PRIME_BUDGET, DEFAULT_STALE_DAYS, DEFAULT_WISP_GC_AGE,
    STALE_DEFAULT_DAYS, STALE_DEFAULT_LIMIT,
};
use text::ColorChoice;

// The text renderers arrive in later commits; until they call in, the module's
// interfaces are exercised only by its unit tests.
#[allow(dead_code)]
mod text;

#[derive(Parser)]
#[command(
    name = "rbd",
    version = concat!(
        env!("CARGO_PKG_VERSION"),
        " (",
        env!("RBD_GIT_COMMIT"),
        ")"
    ),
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

    /// When to colourise and glyph text output (default auto: only on a terminal that supports it).
    #[arg(long, global = true, value_enum, default_value_t = ColorChoice::Auto)]
    color: ColorChoice,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Show which store rbd resolves from this directory.
    #[command(
        long_about = "Show which store rbd resolves from this directory. Claim refuses an unknown actor while other writes accept one."
    )]
    Where,
    /// Create a store for this directory; a rerun writes nothing.
    Init {
        /// The issue id prefix: segments of lowercase ASCII letters and digits
        /// joined by single dashes, at most 32 characters; `gate`, `cmt` and
        /// any prefix whose last segment is `w` are reserved; any refusal is
        /// exit 2.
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
    /// Create an issue; the text form prints its id.
    Create {
        /// The issue title.
        title: String,
        #[arg(
            short = 't',
            long = "type",
            value_name = "TYPE",
            help = format!("The issue type: {}.", rbd_core::types_help())
        )]
        type_: Option<String>,
        /// The priority, 0 (highest) to 4 (lowest).
        #[arg(short = 'p', long, value_name = "N")]
        priority: Option<i64>,
        /// The body text.
        #[arg(short = 'd', long = "description", value_name = "TEXT")]
        description: Option<String>,
        /// The design section.
        #[arg(long, value_name = "TEXT")]
        design: Option<String>,
        /// The acceptance criteria section.
        #[arg(long, value_name = "TEXT")]
        acceptance: Option<String>,
        /// The notes section.
        #[arg(long, value_name = "TEXT")]
        notes: Option<String>,
        /// Create the issue as a child of this parent id.
        #[arg(long, value_name = "ID")]
        parent: Option<String>,
        /// Add a label (repeatable).
        #[arg(long = "label", value_name = "LABEL")]
        labels: Vec<String>,
        /// An external reference (an issue tracker URL or key).
        #[arg(long = "external-ref", value_name = "REF")]
        external_ref: Option<String>,
        /// Set a metadata entry as K=V (repeatable; splits at the first `=`);
        /// an empty `K=` value is allowed.
        #[arg(long = "set-metadata", value_name = "K=V")]
        set_metadata: Vec<String>,
    },
    /// Show one issue in full.
    Show {
        /// The issue id.
        id: String,
        /// Include the issue's comments in the output.
        #[arg(long)]
        comments: bool,
    },
    /// List issue digests.
    List {
        /// Only issues with this status (closed included when named).
        #[arg(long, value_name = "STATUS")]
        status: Option<String>,
        /// Only issues of this type.
        #[arg(long = "type", value_name = "TYPE")]
        type_: Option<String>,
        /// Only issues assigned to this name.
        #[arg(long, value_name = "NAME")]
        assignee: Option<String>,
        #[command(flatten)]
        label_filter: LabelFilterArgs,
        /// Only issues with this priority.
        #[arg(long, value_name = "N")]
        priority: Option<i64>,
        /// Only closed issues; the default excludes them.
        #[arg(long)]
        all: bool,
        /// Stop after this many issues.
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
    /// Change an issue's fields.
    Update {
        /// The issue id.
        id: String,
        #[arg(long, value_name = "TEXT")]
        title: Option<String>,
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        #[arg(long, value_name = "TEXT")]
        design: Option<String>,
        #[arg(long, value_name = "TEXT")]
        acceptance: Option<String>,
        #[arg(long, value_name = "TEXT")]
        notes: Option<String>,
        /// The new status: open, in_progress or deferred (use `rbd close`).
        #[arg(long, value_name = "STATUS")]
        status: Option<String>,
        #[arg(long, value_name = "N")]
        priority: Option<i64>,
        #[arg(long = "type", value_name = "TYPE")]
        type_: Option<String>,
        /// Set the assignee; an empty value clears it.
        #[arg(long, value_name = "NAME")]
        assignee: Option<String>,
        /// Add a label (repeatable).
        #[arg(long = "add-label", value_name = "LABEL")]
        add_labels: Vec<String>,
        /// Remove a label (repeatable).
        #[arg(long = "remove-label", value_name = "LABEL")]
        remove_labels: Vec<String>,
        #[arg(long = "external-ref", value_name = "REF")]
        external_ref: Option<String>,
        /// Set a metadata entry as K=V (repeatable; splits at the first `=`);
        /// a gate id accepts metadata flags only.
        #[arg(long = "set-metadata", value_name = "K=V")]
        set_metadata: Vec<String>,
        /// Remove a metadata key (repeatable).
        #[arg(long = "remove-metadata", value_name = "K")]
        remove_metadata: Vec<String>,
    },
    /// Close one or more issues (a closed issue is a no-op success); blocked or
    /// gate-held issues are refused unless --force is given.
    Close {
        /// The issue ids.
        #[arg(required = true, value_name = "ID")]
        ids: Vec<String>,
        /// Why the issues are closed.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Close even when an issue is blocked or held by a pending gate.
        #[arg(long)]
        force: bool,
    },
    /// Reopen one or more closed issues.
    Reopen {
        /// The issue ids.
        #[arg(required = true, value_name = "ID")]
        ids: Vec<String>,
    },
    /// Claim an open, ready issue for this actor.
    Claim {
        /// The issue id.
        id: String,
    },
    /// Release a claim and set the issue back to open.
    Release {
        /// The issue id.
        id: String,
        /// Release another actor's claim.
        #[arg(long)]
        force: bool,
    },
    /// Add, remove or list dependency edges.
    Dep {
        #[command(subcommand)]
        command: DepCommand,
    },
    /// Add a comment to an issue or list an issue's comments.
    Comment {
        #[command(subcommand)]
        command: CommentCommand,
    },
    /// Add a gate to an issue, list gates or pass a gate.
    Gate {
        #[command(subcommand)]
        command: GateCommand,
    },
    /// Create, list, show, close, promote, delete or gc local-only scratch issues (wisps).
    Wisp {
        #[command(subcommand)]
        command: WispCommand,
    },
    /// Formula files: list the formulas found on the search path.
    Formula {
        #[command(subcommand)]
        command: FormulaCommand,
    },
    /// Molecules: pour a formula into a molecule.
    Mol {
        #[command(subcommand)]
        command: MolCommand,
    },
    /// List the open issues that are ready to pick up.
    Ready {
        #[command(flatten)]
        label_filter: LabelFilterArgs,
        /// Stop after this many issues.
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
        /// List only the ready steps of this molecule (a root or any step of it).
        #[arg(long = "mol", value_name = "ID")]
        mol: Option<String>,
    },
    /// List the open issues that are blocked, with the reasons.
    Blocked,
    /// List issues not updated within N days (stale in-progress and open work).
    Stale {
        /// The cutoff in days: an issue whose updated_at is at least this old is stale.
        #[arg(long, short = 'd', value_name = "N", default_value_t = STALE_DEFAULT_DAYS)]
        days: i64,
        /// Only this status: open, in_progress, blocked or deferred (default is the first three).
        #[arg(long, short = 's', value_name = "STATUS")]
        status: Option<String>,
        /// Stop after this many issues.
        #[arg(long, short = 'n', value_name = "N", default_value_t = STALE_DEFAULT_LIMIT)]
        limit: i64,
        #[command(flatten)]
        label_filter: LabelArgs,
    },
    /// Report issues missing required sections (acceptance criteria on a task by default).
    Lint {
        /// Lint exactly these issue ids (an unknown id is an error).
        ids: Vec<String>,
        /// Only issues with this status (default open; `all` lints every status).
        #[arg(long, value_name = "STATUS")]
        status: Option<String>,
        /// Only issues of this type.
        #[arg(long = "type", value_name = "TYPE")]
        type_: Option<String>,
    },
    /// Store a durable project fact; the text form prints its key.
    Remember {
        /// The text; `-` reads it from stdin.
        text: String,
        /// Store under this key instead of deriving one.
        #[arg(long, value_name = "KEY")]
        key: Option<String>,
    },
    /// Print one memory's text.
    Recall {
        /// The memory key.
        key: String,
    },
    /// List memories, newest first.
    Memories {
        /// Only memories whose key or text contains this (case-insensitive).
        query: Option<String>,
    },
    /// Delete a memory.
    Forget {
        /// The memory key.
        key: String,
    },
    /// Print the session context: workspace, counts, claims, ready work, memories and rules.
    Prime {
        /// Compact output capped at 700 characters; ignores --budget.
        #[arg(long)]
        lean: bool,
        /// Maximum characters of full-mode output (default 6000).
        #[arg(long, value_name = "N")]
        budget: Option<usize>,
    },
    /// Print the store's counts: issues, ready and blocked work, gates, comments, memories and wisps.
    Stats,
    /// Check the store offline: layout, notes, links, graph, claims and leftovers.
    Doctor {
        /// Repair what section 7 allows (takes the exclusive lock).
        #[arg(long)]
        fix: bool,
        /// How many days an in-progress claim may stand before it is stale.
        #[arg(long, value_name = "N", default_value_t = DEFAULT_STALE_DAYS)]
        stale_days: i64,
        /// Truncate conflicts.jsonl (requires --yes).
        #[arg(long)]
        clear_conflicts: bool,
        /// Confirm `--clear-conflicts`.
        #[arg(long)]
        yes: bool,
        #[command(subcommand)]
        command: Option<DoctorCommand>,
    },
    /// Export the store as JSONL: one JSON object per line, ordered by kind then id.
    Export {
        /// The output format; only `jsonl` is available.
        #[arg(long, value_name = "FORMAT", default_value = "jsonl")]
        format: String,
        /// Write to this path instead of stdout (`-` is stdout).
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
        /// Include local-only wisps in the export.
        #[arg(long)]
        include_wisps: bool,
    },
    /// Convert a bd store into this rbd store; a preflight failure writes nothing.
    ConvertFromBd {
        /// Read a saved bd export from this path (`-` reads stdin); without it
        /// rbd runs `bd export --all --include-memories`.
        #[arg(long, value_name = "PATH")]
        from: Option<String>,
        /// The working directory `bd export` runs in (default: the current directory).
        #[arg(long, value_name = "PATH")]
        bd_dir: Option<PathBuf>,
        /// Run the whole read, mapping and preflight without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Drop the records preflight rejects and convert the rest.
        #[arg(long)]
        skip_invalid: bool,
        /// Also write the full report as JSON to this path, which must not exist.
        #[arg(long, value_name = "PATH")]
        report: Option<PathBuf>,
    },
    /// Sync the store with its remote.
    Sync {
        /// Report what a sync would do without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Serve the Model Context Protocol over stdio.
    Mcp,
    /// Run the git merge driver (git calls: rbd merge-driver %O %A %B %P).
    MergeDriver {
        /// git's %O: the base note (empty for an add/add).
        // git passes an empty `%O` for a path added on both sides, and clap's
        // built-in `PathBuf` parser refuses an empty value.
        #[arg(value_parser = clap::builder::OsStringValueParser::new().map(PathBuf::from))]
        base: PathBuf,
        /// git's %A: our note, where the merged note is written.
        ours: PathBuf,
        /// git's %B: their note.
        theirs: PathBuf,
        /// git's %P: the note's path in the vault.
        path: PathBuf,
    },
}

/// The label filters of `list`, `ready` and `stale` (ADR 0015 grammar): a
/// repeatable `--label` (every one required, a comma inside a value is AND
/// shorthand) and a repeatable `--label-any` (at least one required).
#[derive(clap::Args)]
struct LabelArgs {
    /// Only issues carrying every one of these labels (repeatable; a comma
    /// inside one value is AND shorthand).
    #[arg(long = "label", value_name = "LABEL")]
    label: Vec<String>,
    /// Only issues carrying at least one of these labels (repeatable; a
    /// comma inside one value splits it).
    #[arg(long = "label-any", value_name = "LABEL")]
    label_any: Vec<String>,
}

/// The list-and-ready flags they share: the label filters, wisps and the
/// molecule-step exclusion.
#[derive(clap::Args)]
struct LabelFilterArgs {
    #[command(flatten)]
    labels: LabelArgs,
    /// Merge local-only wisp rows into the listing.
    #[arg(long = "include-wisps", alias = "include-ephemeral")]
    include_wisps: bool,
    /// Drop molecule steps (an issue whose parent is a molecule root).
    #[arg(long = "exclude-molecule-steps")]
    exclude_molecule_steps: bool,
}

#[derive(Subcommand)]
enum DepCommand {
    /// Add an edge from one issue to another.
    Add {
        from: String,
        #[arg(value_name = "TYPE")]
        type_: String,
        to: String,
    },
    /// Remove an edge.
    Rm {
        from: String,
        #[arg(value_name = "TYPE")]
        type_: String,
        to: String,
    },
    /// List the edges of one issue.
    List { id: String },
}

#[derive(Subcommand)]
enum CommentCommand {
    /// Add a comment to an issue; the text form prints the comment's id.
    Add {
        /// The issue id.
        issue: String,
        /// The comment text; `-` reads it from stdin.
        text: String,
    },
    /// List an issue's comments, oldest `created_at` first.
    List {
        /// The issue id.
        issue: String,
    },
}

#[derive(Subcommand)]
enum DoctorCommand {
    /// List the entries of conflicts.jsonl, oldest first.
    Conflicts,
}

#[derive(Subcommand)]
enum GateCommand {
    /// Add a pending gate to an issue; the text form prints the gate's id.
    Add {
        /// The issue id.
        issue: String,
        /// Why the gate holds the issue; `-` reads it from stdin.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// The gate type: human, timer, gh:run or gh:pr (default human).
        #[arg(long = "type", value_name = "TYPE")]
        type_: Option<String>,
        /// How long the gate runs, like 90s, 30m, 1h30m or 1d (required for `timer`).
        #[arg(long, value_name = "DURATION")]
        timeout: Option<String>,
        /// The GitHub run or pull request the gate waits on (required for `gh:run` and `gh:pr`).
        #[arg(long = "await-id", value_name = "TEXT")]
        await_id: Option<String>,
    },
    /// List pending gates, oldest `created_at` first.
    List {
        /// Only gates holding this issue.
        issue: Option<String>,
        /// Include passed gates and pending gates on closed issues.
        #[arg(long)]
        all: bool,
    },
    /// Mark a gate passed; the text form says whether the issue is ready.
    Resolve {
        /// The gate id.
        gate_id: String,
    },
}
#[derive(Subcommand)]
enum WispCommand {
    /// Create a wisp; the text form prints its id.
    Create {
        /// The wisp title.
        title: String,
        #[arg(
            short = 't',
            long = "type",
            value_name = "TYPE",
            help = format!("The wisp type: {}.", rbd_core::types_help())
        )]
        type_: Option<String>,
        /// The priority, 0 (highest) to 4 (lowest).
        #[arg(short = 'p', long, value_name = "N")]
        priority: Option<i64>,
        /// The body text; `-` reads it from stdin.
        #[arg(short = 'd', long = "description", value_name = "TEXT")]
        description: Option<String>,
        /// The design section; `-` reads it from stdin.
        #[arg(long, value_name = "TEXT")]
        design: Option<String>,
        /// The acceptance criteria section; `-` reads it from stdin.
        #[arg(long, value_name = "TEXT")]
        acceptance: Option<String>,
        /// The notes section; `-` reads it from stdin.
        #[arg(long, value_name = "TEXT")]
        notes: Option<String>,
        /// Add a label (repeatable).
        #[arg(long = "label", value_name = "LABEL")]
        labels: Vec<String>,
    },
    /// List wisp digests.
    List {
        /// Include closed wisps.
        #[arg(long)]
        all: bool,
    },
    /// Show one wisp in full.
    Show {
        /// The wisp id.
        id: String,
    },
    /// Close a wisp (a closed wisp is a no-op success).
    Close {
        /// The wisp id.
        id: String,
        /// Why the wisp is closed; `-` reads it from stdin.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },
    /// Promote a wisp to a durable issue.
    Promote {
        /// The wisp id.
        id: String,
    },
    /// Delete a wisp and its note.
    Delete {
        /// The wisp id.
        id: String,
        /// Confirm the deletion.
        #[arg(long)]
        yes: bool,
    },
    /// Delete old wisps (a dry run unless --force).
    Gc {
        /// How old a wisp must be to qualify: `<n>m`, `<n>h` or `<n>d`.
        #[arg(long, value_name = "AGE", default_value = DEFAULT_WISP_GC_AGE)]
        age: String,
        /// Also consider open wisps old enough by `updated_at`.
        #[arg(long)]
        abandoned: bool,
        /// Delete the candidates instead of reporting them.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum FormulaCommand {
    /// List every formula file on the search path, one line per file.
    List,
}

#[derive(Subcommand)]
enum MolCommand {
    /// Pour a formula into a molecule: a root issue plus one child per step.
    Pour {
        /// The formula name (the file base, without `.formula.toml`).
        name: String,
        /// Read this formula file instead of searching the formula path.
        #[arg(long, value_name = "PATH")]
        file: Option<PathBuf>,
        /// A formula variable as K=V (repeatable; splits at the first `=`).
        #[arg(long = "var", value_name = "K=V")]
        var: Vec<String>,
        /// Add a label to the root and every step (repeatable).
        #[arg(long = "label", value_name = "LABEL")]
        label: Vec<String>,
        /// Refuse when an unfinished molecule already carries this label, and
        /// put the label on the new molecule too.
        #[arg(long = "unique-label", value_name = "LABEL")]
        unique_label: Option<String>,
        /// Run every check, the guard included, without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show a molecule: its steps in dotted order and their progress.
    Show {
        /// The molecule root id or any step of it.
        id: String,
    },
    /// Show the current step of a molecule: the frame the progress widget reads.
    Current {
        /// The molecule root id or any step of it; omit for the store's one
        /// unfinished molecule.
        root: Option<String>,
    },
}

fn run() -> Result<u8, Error> {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) if err.use_stderr() => return Err(Error::Usage(clap_message(&err))),
        Err(err) => {
            // --help and --version: clap's own output, exit 0.
            let _ = err.print();
            return Ok(0);
        }
    };
    match &cli.command {
        Some(Command::Where) => cmd_where(&cli),
        Some(Command::Init {
            prefix,
            remote,
            local,
        }) => cmd_init(&cli, prefix.clone(), remote.clone(), *local),
        Some(Command::Create {
            title,
            type_,
            priority,
            description,
            design,
            acceptance,
            notes,
            parent,
            labels,
            external_ref,
            set_metadata,
        }) => cmd_create(
            &cli,
            NewIssue {
                title: title.clone(),
                type_: type_.clone(),
                priority: *priority,
                description: description.clone(),
                design: design.clone(),
                acceptance: acceptance.clone(),
                notes: notes.clone(),
                parent: parent.clone(),
                labels: labels.clone(),
                external_ref: external_ref.clone(),
                set_metadata: parse_metadata_flags(set_metadata)?,
            },
        ),
        Some(Command::Show { id, comments }) => cmd_show(&cli, id, *comments),
        Some(Command::List {
            status,
            type_,
            assignee,
            label_filter,
            priority,
            all,
            limit,
        }) => cmd_list(
            &cli,
            ListFilter {
                status: status.clone(),
                type_: type_.clone(),
                assignee: assignee.clone(),
                labels: label_filter.labels.label.clone(),
                label_any: label_filter.labels.label_any.clone(),
                priority: *priority,
                all: *all,
                include_wisps: label_filter.include_wisps,
                exclude_molecule_steps: label_filter.exclude_molecule_steps,
                limit: *limit,
            },
        ),
        Some(Command::Update {
            id,
            title,
            description,
            design,
            acceptance,
            notes,
            status,
            priority,
            type_,
            assignee,
            add_labels,
            remove_labels,
            external_ref,
            set_metadata,
            remove_metadata,
        }) => cmd_update(
            &cli,
            IssueUpdate {
                id: id.clone(),
                title: title.clone(),
                description: description.clone(),
                design: design.clone(),
                acceptance: acceptance.clone(),
                notes: notes.clone(),
                status: status.clone(),
                priority: *priority,
                type_: type_.clone(),
                assignee: assignee.clone(),
                add_labels: add_labels.clone(),
                remove_labels: remove_labels.clone(),
                external_ref: external_ref.clone(),
                set_metadata: parse_metadata_flags(set_metadata)?,
                remove_metadata: remove_metadata.clone(),
            },
        ),
        Some(Command::Close { ids, reason, force }) => cmd_close(&cli, ids, reason.clone(), *force),
        Some(Command::Reopen { ids }) => cmd_reopen(&cli, ids),
        Some(Command::Claim { id }) => cmd_claim(&cli, id),
        Some(Command::Release { id, force }) => cmd_release(&cli, id, *force),
        Some(Command::Dep { command }) => match command {
            DepCommand::Add { from, type_, to } => cmd_dep_add(&cli, from, type_, to),
            DepCommand::Rm { from, type_, to } => cmd_dep_rm(&cli, from, type_, to),
            DepCommand::List { id } => cmd_dep_list(&cli, id),
        },
        Some(Command::Comment { command }) => match command {
            CommentCommand::Add { issue, text } => cmd_comment_add(&cli, issue, text),
            CommentCommand::List { issue } => cmd_comment_list(&cli, issue),
        },
        Some(Command::Gate { command }) => match command {
            GateCommand::Add {
                issue,
                reason,
                type_,
                timeout,
                await_id,
            } => cmd_gate_add(
                &cli,
                issue,
                reason.as_deref(),
                type_.as_deref(),
                timeout.as_deref(),
                await_id.as_deref(),
            ),
            GateCommand::List { issue, all } => cmd_gate_list(&cli, issue.as_deref(), *all),
            GateCommand::Resolve { gate_id } => cmd_gate_resolve(&cli, gate_id),
        },
        Some(Command::Wisp { command }) => match command {
            WispCommand::Create {
                title,
                type_,
                priority,
                description,
                design,
                acceptance,
                notes,
                labels,
            } => cmd_wisp_create(
                &cli,
                NewIssue {
                    title: title.clone(),
                    type_: type_.clone(),
                    priority: *priority,
                    description: description.clone(),
                    design: design.clone(),
                    acceptance: acceptance.clone(),
                    notes: notes.clone(),
                    parent: None,
                    labels: labels.clone(),
                    external_ref: None,
                    set_metadata: Vec::new(),
                },
            ),
            WispCommand::List { all } => cmd_wisp_list(&cli, *all),
            WispCommand::Show { id } => cmd_wisp_show(&cli, id),
            WispCommand::Close { id, reason } => cmd_wisp_close(&cli, id, reason.clone()),
            WispCommand::Promote { id } => cmd_wisp_promote(&cli, id),
            WispCommand::Delete { id, yes } => cmd_wisp_delete(&cli, id, *yes),
            WispCommand::Gc {
                age,
                abandoned,
                force,
            } => cmd_wisp_gc(&cli, age, *abandoned, *force),
        },
        Some(Command::Formula { command }) => match command {
            FormulaCommand::List => cmd_formula_list(&cli),
        },
        Some(Command::Mol { command }) => match command {
            MolCommand::Pour {
                name,
                file,
                var,
                label,
                unique_label,
                dry_run,
            } => cmd_mol_pour(
                &cli,
                name,
                file.clone(),
                var,
                label,
                unique_label.clone(),
                *dry_run,
            ),
            MolCommand::Show { id } => cmd_mol_show(&cli, id),
            MolCommand::Current { root } => cmd_mol_current(&cli, root.as_deref()),
        },
        Some(Command::Ready {
            label_filter,
            limit,
            mol,
        }) => cmd_ready(
            &cli,
            ListFilter {
                labels: label_filter.labels.label.clone(),
                label_any: label_filter.labels.label_any.clone(),
                include_wisps: label_filter.include_wisps,
                exclude_molecule_steps: label_filter.exclude_molecule_steps,
                limit: *limit,
                ..ListFilter::default()
            },
            mol.as_deref(),
        ),
        Some(Command::Blocked) => cmd_blocked(&cli),
        Some(Command::Stale {
            days,
            status,
            limit,
            label_filter,
        }) => cmd_stale(
            &cli,
            StaleFilter {
                days: *days,
                status: status.clone(),
                limit: *limit,
                labels: label_filter.label.clone(),
                label_any: label_filter.label_any.clone(),
            },
        ),
        Some(Command::Lint { ids, status, type_ }) => cmd_lint(
            &cli,
            LintFilter {
                ids: ids.clone(),
                status: status.clone(),
                type_: type_.clone(),
            },
        ),
        Some(Command::Remember { text, key }) => cmd_remember(&cli, text, key.as_deref()),
        Some(Command::Recall { key }) => cmd_recall(&cli, key),
        Some(Command::Memories { query }) => cmd_memories(&cli, query.as_deref()),
        Some(Command::Forget { key }) => cmd_forget(&cli, key),
        Some(Command::Prime { lean, budget }) => cmd_prime(&cli, *lean, *budget),
        Some(Command::Stats) => cmd_stats(&cli),
        Some(Command::Doctor {
            fix,
            stale_days,
            clear_conflicts,
            yes,
            command,
        }) => {
            // `--clear-conflicts` truncates `conflicts.jsonl` on its own: it
            // repairs nothing, so `--fix`, and it lists nothing, so a
            // subcommand, cannot be combined with it.
            if *clear_conflicts && (*fix || command.is_some()) {
                return Err(Error::Usage(
                    "`doctor --clear-conflicts` cannot be combined with `--fix` or a subcommand"
                        .to_string(),
                ));
            }
            if *stale_days < 0 {
                return Err(Error::Usage(format!(
                    "--stale-days must not be negative (got {stale_days})"
                )));
            }
            match command {
                Some(DoctorCommand::Conflicts) => cmd_doctor_conflicts(&cli),
                None if *clear_conflicts => cmd_doctor_clear_conflicts(&cli, *yes),
                None => cmd_doctor(&cli, *fix, *stale_days),
            }
        }
        Some(Command::MergeDriver {
            base,
            ours,
            theirs,
            path,
        }) => cmd_merge_driver(base, ours, theirs, path),
        Some(Command::Sync { dry_run }) => cmd_sync(&cli, *dry_run),
        Some(Command::Mcp) => cmd_mcp(&cli),
        Some(Command::Export {
            format,
            output,
            include_wisps,
        }) => cmd_export(&cli, format, output.as_deref(), *include_wisps),
        Some(Command::ConvertFromBd {
            from,
            bd_dir,
            dry_run,
            skip_invalid,
            report,
        }) => cmd_convert_from_bd(
            &cli,
            from.as_deref(),
            bd_dir.as_deref(),
            *dry_run,
            *skip_invalid,
            report.as_deref(),
        ),
        None => Err(Error::Usage(
            "no command given; run `rbd --help`".to_string(),
        )),
    }
}

/// The resolved store for the current directory: `--dir`, then `RBD_DIR`,
/// then the usual resolution rules.
fn resolved(cli: &Cli) -> Result<WhereOutput, Error> {
    let cwd = std::env::current_dir()
        .map_err(|err| Error::Unexpected(format!("cannot read the current directory: {err}")))?;
    let env_dir = std::env::var_os("RBD_DIR").filter(|value| !value.is_empty());
    let request = ResolveRequest::new(cwd, cli.dir.clone(), env_dir);
    resolve_store(&request)
}

/// The actor for this command: `--actor`, then `RBD_ACTOR`, then the git
/// user name, else `unknown` (spec section 5).
fn actor(cli: &Cli) -> String {
    let env_actor = std::env::var("RBD_ACTOR").ok();
    resolve_actor(cli.actor.as_deref(), env_actor.as_deref(), || {
        let cwd = std::env::current_dir().ok()?;
        git_user_name(&cwd)
    })
}

/// `rbd where`: resolve the store for the current directory and print it.
fn cmd_where(cli: &Cli) -> Result<u8, Error> {
    let output = resolved(cli)?;
    if cli.json {
        println!("{}", Envelope::success(&output).to_json());
    } else {
        print_where(&output);
    }
    Ok(0)
}

/// `rbd init`: resolve first (a found store is a rerun that writes nothing);
/// create the store only when resolution finds nothing.
fn cmd_init(
    cli: &Cli,
    prefix: Option<String>,
    remote: Option<String>,
    local: bool,
) -> Result<u8, Error> {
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
    Ok(0)
}

/// `rbd create`: one transaction; the text form prints the id, `--json` the
/// digest.
fn cmd_create(cli: &Cli, mut new: NewIssue) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    new.title = read_text(&new.title)?;
    new.description = opt_read_text(new.description)?;
    new.design = opt_read_text(new.design)?;
    new.acceptance = opt_read_text(new.acceptance)?;
    new.notes = opt_read_text(new.notes)?;
    let actor = actor(cli);
    let now = now_rfc3339_millis();
    let digest = with_store_write(&where_out.data, |conn| {
        create_issue(conn, &new, &where_out.prefix, &actor, &now)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&digest).to_json());
    } else {
        println!("{}", digest.id);
    }
    Ok(0)
}

/// `rbd show`: the full issue; `--comments` embeds its comments.
fn cmd_show(cli: &Cli, id: &str, comments: bool) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let issue = with_store_read(&where_out.data, |conn| show_issue(conn, id, comments))?;
    if cli.json {
        println!("{}", Envelope::success(&issue).to_json());
    } else {
        print_full(&issue);
    }
    Ok(0)
}

/// `rbd comment add`: one transaction under the exclusive lock; the text form
/// prints the comment id, `--json` the comment object.
fn cmd_comment_add(cli: &Cli, issue: &str, text: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let text = read_text(text)?;
    let actor = actor(cli);
    let now = now_rfc3339_millis();
    let comment = with_store_write(&where_out.data, |conn| {
        add_comment(conn, issue, &text, &actor, &now)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&comment).to_json());
    } else {
        println!("{}", comment.id);
    }
    Ok(0)
}

/// `rbd comment list`: one issue's comments, oldest `created_at` first.
fn cmd_comment_list(cli: &Cli, issue: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let comments = with_store_read(&where_out.data, |conn| list_comments(conn, issue))?;
    if cli.json {
        println!("{}", Envelope::success(&comments).to_json());
    } else {
        for (index, comment) in comments.iter().enumerate() {
            if index > 0 {
                println!();
            }
            print_comment(comment);
        }
    }
    Ok(0)
}

/// `rbd gate add`: one transaction under the exclusive lock; the text form
/// prints the gate id, `--json` the full gate object.
///
/// The fields start as a plain human gate ([`GateFields::human`]) and each of
/// `--type`, `--timeout` and `--await-id` overrides what was set.
fn cmd_gate_add(
    cli: &Cli,
    issue: &str,
    reason: Option<&str>,
    type_: Option<&str>,
    timeout: Option<&str>,
    await_id: Option<&str>,
) -> Result<u8, Error> {
    let mut fields = GateFields::human();
    if let Some(type_) = type_ {
        fields.type_ = type_.to_string();
    }
    if let Some(timeout) = timeout {
        fields.timeout = Some(timeout.to_string());
    }
    if let Some(await_id) = await_id {
        fields.await_id = Some(await_id.to_string());
    }
    let where_out = resolved(cli)?;
    let reason = match reason {
        Some(text) => Some(read_text(text)?),
        None => None,
    };
    let actor = actor(cli);
    let now = now_rfc3339_millis();
    let gate = with_store_write(&where_out.data, |conn| {
        add_gate_fields(conn, issue, reason.as_deref(), &fields, &actor, &now)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&gate).to_json());
    } else {
        println!("{}", gate.id);
    }
    Ok(0)
}

/// `rbd gate list`: pending gates (or every gate with `--all`), oldest
/// `created_at` first.
fn cmd_gate_list(cli: &Cli, issue: Option<&str>, all: bool) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let gates = with_store_read(&where_out.data, |conn| list_gates(conn, issue, all))?;
    if cli.json {
        println!("{}", Envelope::success(&gates).to_json());
    } else {
        for gate in &gates {
            print_gate(gate);
        }
    }
    Ok(0)
}

/// `rbd gate resolve`: one transaction under the exclusive lock. `--json` data
/// is the gate plus `changed` and `issue_ready`; the text form says whether
/// the gate was already passed and whether the issue is ready.
fn cmd_gate_resolve(cli: &Cli, gate_id: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let now = now_rfc3339_millis();
    let resolution = with_store_write(&where_out.data, |conn| resolve_gate(conn, gate_id, &now))?;
    if cli.json {
        println!("{}", Envelope::success(&resolution).to_json());
    } else {
        let verb = if resolution.changed {
            "resolved"
        } else {
            "already passed"
        };
        let ready = if resolution.issue_ready {
            "is ready"
        } else {
            "is not ready"
        };
        println!(
            "{verb} {}; issue {} {ready}",
            resolution.gate.id, resolution.gate.issue
        );
    }
    Ok(0)
}

/// `rbd list`: digest rows.
fn cmd_list(cli: &Cli, filter: ListFilter) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let digests = with_store_read(&where_out.data, |conn| list_issues(conn, &filter))?;
    if cli.json {
        println!("{}", Envelope::success(&digests).to_json());
    } else {
        for digest in &digests {
            print_digest_line(digest);
        }
    }
    Ok(0)
}
/// `rbd stale`: digest rows plus `days_stale`.
fn cmd_stale(cli: &Cli, filter: StaleFilter) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let now = now_unix_millis();
    let report = with_store_read(&where_out.data, |conn| stale_issues(conn, &filter, now))?;
    if cli.json {
        println!("{}", Envelope::success(&report).to_json());
    } else {
        for row in &report.issues {
            println!("{}", stale_line(row));
        }
    }
    Ok(0)
}

/// One `stale` text line: the digest line with the age in parentheses.
fn stale_line(row: &StaleRow) -> String {
    let age = match row.days_stale {
        Some(days) => format!("{days}d stale"),
        None => "unknown age".to_string(),
    };
    format!("{} ({age})", digest_line(&row.digest))
}

/// `rbd lint`: findings for missing required sections. Findings are data, so
/// the exit code is 0 either way.
fn cmd_lint(cli: &Cli, filter: LintFilter) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    // The `lint_sections_<type>` keys are read here and nowhere else: a bad
    // key is exit 6 from `lint` only (ADR 0019).
    let config = Config::load(&where_out.store)?;
    let rules = LintRules::from_config(&config)?;
    let report = with_store_read(&where_out.data, |conn| lint_issues(conn, &rules, &filter))?;
    if cli.json {
        println!("{}", Envelope::success(&report).to_json());
    } else if report.results.is_empty() {
        println!("no lint warnings ({} issues checked)", report.checked);
    } else {
        for result in &report.results {
            println!("{} [{}]: {}", result.id, result.type_, result.title);
            for section in &result.missing {
                println!("  missing: {section}");
            }
        }
    }
    Ok(0)
}

/// One `K=V` flag: split at the first `=` so the value may contain `=`; no
/// `=` is a usage error (exit 2, naming `flag`). The value may be empty.
fn parse_kv_flag(flag: &str, raw: &str) -> Result<(String, String), Error> {
    let Some((key, value)) = raw.split_once('=') else {
        return Err(Error::Usage(format!("{flag} needs K=V")));
    };
    Ok((key.to_string(), value.to_string()))
}

/// Parse every `K=V` flag of one call.
fn parse_kv_flags(flag: &str, raw: &[String]) -> Result<Vec<(String, String)>, Error> {
    raw.iter()
        .map(|value| parse_kv_flag(flag, value.as_str()))
        .collect()
}

/// Parse every `--set-metadata K=V` flag of one call.
fn parse_metadata_flags(raw: &[String]) -> Result<Vec<(String, String)>, Error> {
    parse_kv_flags("--set-metadata", raw)
}

/// `rbd update`: one transaction, routed by id shape in `rbd-core`
/// ([`update_routed`]). A gate id accepts metadata flags only and returns the
/// gate row; a wisp id refuses metadata flags; any other id is an issue and
/// returns its digest.
fn cmd_update(cli: &Cli, update: IssueUpdate) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let now = now_rfc3339_millis();
    let outcome = with_store_write(&where_out.data, |conn| {
        update_routed(conn, &update, &where_out.prefix, &now)
    })?;
    match &outcome {
        UpdateOutcome::Issue(digest) => {
            if cli.json {
                println!("{}", Envelope::success(digest).to_json());
            } else {
                println!("updated {}", digest.id);
            }
        }
        UpdateOutcome::Gate(gate) => {
            if cli.json {
                println!("{}", Envelope::success(gate).to_json());
            } else {
                println!("updated {}", gate.id);
            }
        }
    }
    Ok(0)
}

/// `rbd close`: one transaction, best effort. With no refusal the `--json`
/// data is the batch (`closed` digests, `refused`, `warnings`); with a refusal
/// it prints the exit-4 `blocked` envelope carrying the details (the closed
/// ids sorted, the refusals in argument order).
fn cmd_close(cli: &Cli, ids: &[String], reason: Option<String>, force: bool) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let now = now_rfc3339_millis();
    let batch = with_store_write(&where_out.data, |conn| {
        close_issues(conn, ids, reason.as_deref(), force, &now)
    })?;
    if cli.json {
        return match batch.into_result() {
            Ok(batch) => {
                println!("{}", Envelope::success(&batch).to_json());
                Ok(0)
            }
            Err(err) => {
                println!("{}", Envelope::failure(&err).to_json());
                Ok(err.exit_code())
            }
        };
    }
    for digest in &batch.closed {
        println!("closed {}", digest.id);
    }
    for warning in &batch.warnings {
        eprintln!("warning: {}", close_warning_line(warning));
    }
    if batch.refused.is_empty() {
        return Ok(0);
    }
    for refusal in &batch.refused {
        eprintln!("error: {}", refusal.message());
    }
    Ok(4)
}

/// The text form of a close warning: which issue closed and the open children
/// it left behind.
fn close_warning_line(warning: &CloseWarning) -> String {
    format!(
        "{} has open children: [{}]",
        warning.id,
        warning.children.join(" ")
    )
}

/// `rbd reopen`: one transaction, best effort. With no refusal the `--json`
/// data is the batch (`reopened` digests, `refused`); with a refusal it prints
/// the exit-4 `conflict` envelope carrying the details (the reopened ids
/// sorted, the refusals in argument order).
fn cmd_reopen(cli: &Cli, ids: &[String]) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let now = now_rfc3339_millis();
    let batch = with_store_write(&where_out.data, |conn| reopen_issues(conn, ids, &now))?;
    if cli.json {
        return match batch.into_result() {
            Ok(batch) => {
                println!("{}", Envelope::success(&batch).to_json());
                Ok(0)
            }
            Err(err) => {
                println!("{}", Envelope::failure(&err).to_json());
                Ok(err.exit_code())
            }
        };
    }
    for digest in &batch.reopened {
        println!("reopened {}", digest.id);
    }
    if batch.refused.is_empty() {
        return Ok(0);
    }
    for refusal in &batch.refused {
        eprintln!("error: {}", refusal.message());
    }
    Ok(4)
}

/// `rbd claim`: one transaction under the exclusive lock. `--json` data is the
/// digest plus `changed`; text says whether the claim was new. The failure
/// message names the holder; the JSON error carries `details` (ADR 0010).
fn cmd_claim(cli: &Cli, id: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let actor = actor(cli);
    let now = now_rfc3339_millis();
    let result = with_store_write(&where_out.data, |conn| claim_issue(conn, id, &actor, &now))?;
    if cli.json {
        println!("{}", Envelope::success(&result).to_json());
    } else if result.changed {
        println!("claimed {}", result.digest.id);
    } else {
        println!("already claimed {}", result.digest.id);
    }
    Ok(0)
}

/// `rbd release`: one transaction under the exclusive lock.
fn cmd_release(cli: &Cli, id: &str, force: bool) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let actor = actor(cli);
    let now = now_rfc3339_millis();
    let result = with_store_write(&where_out.data, |conn| {
        release_issue(conn, id, &actor, force, &now)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&result).to_json());
    } else if result.changed {
        println!("released {}", result.digest.id);
    } else {
        println!("not claimed {}", result.digest.id);
    }
    Ok(0)
}

/// `rbd dep add`: one transaction; the text form says whether the edge is new.
fn cmd_dep_add(cli: &Cli, from: &str, type_: &str, to: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let actor = actor(cli);
    let now = now_rfc3339_millis();
    let edge = with_store_write(&where_out.data, |conn| {
        dep_add(conn, from, type_, to, &actor, &now)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&edge).to_json());
    } else if edge.changed {
        println!("added {} {} {}", edge.from, edge.type_, edge.to);
    } else {
        println!("exists {} {} {}", edge.from, edge.type_, edge.to);
    }
    Ok(0)
}

/// `rbd dep rm`: one transaction.
fn cmd_dep_rm(cli: &Cli, from: &str, type_: &str, to: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let now = now_rfc3339_millis();
    let edge = with_store_write(&where_out.data, |conn| {
        dep_remove(conn, from, type_, to, &now)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&edge).to_json());
    } else {
        println!("removed {} {} {}", edge.from, edge.type_, edge.to);
    }
    Ok(0)
}

/// `rbd dep list`: one issue's edges.
fn cmd_dep_list(cli: &Cli, id: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let edges = with_store_read(&where_out.data, |conn| dep_list(conn, id))?;
    if cli.json {
        println!("{}", Envelope::success(&edges).to_json());
    } else {
        print_edges(&edges);
    }
    Ok(0)
}

/// `rbd formula list`: every formula file on the search path, one line per
/// hit: `name<TAB>version<TAB>source`, `--` for a missing version, with
/// ` (shadowed)` appended to a hit an earlier file of the same name shadows.
fn cmd_formula_list(cli: &Cli) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let hits = list_formulas(&where_out.store)?;
    if cli.json {
        println!("{}", Envelope::success(&hits).to_json());
    } else {
        for hit in &hits {
            let version = hit.version.as_deref().unwrap_or("--");
            let shadowed = if hit.shadowed { " (shadowed)" } else { "" };
            println!("{}\t{version}\t{}{shadowed}", hit.name, hit.source);
        }
    }
    Ok(0)
}

/// `rbd mol pour`: pour a formula into a molecule and its step children. A
/// real pour runs under the exclusive lock, so the `--unique-label` guard
/// reads the store in the same transaction as the writes; a `--dry-run` runs
/// every check under the shared lock and writes nothing. The text form prints
/// one line per step and ends with the root id (or `(dry run)`).
fn cmd_mol_pour(
    cli: &Cli,
    name: &str,
    file: Option<PathBuf>,
    var: &[String],
    label: &[String],
    unique_label: Option<String>,
    dry_run: bool,
) -> Result<u8, Error> {
    // The `--var K=V` flags are parsed before the store is resolved, so a
    // malformed flag is a usage error (exit 2) wherever it is run.
    let vars = parse_kv_flags("--var", var)?;
    let where_out = resolved(cli)?;
    let request = PourRequest {
        name: name.to_string(),
        file,
        vars,
        labels: label.to_vec(),
        unique_label,
        dry_run,
    };
    let actor = actor(cli);
    let now = now_rfc3339_millis();
    let outcome = if dry_run {
        with_store_read(&where_out.data, |conn| {
            mol_pour(
                conn,
                &where_out.store,
                &request,
                &where_out.prefix,
                &actor,
                &now,
            )
        })?
    } else {
        with_store_write(&where_out.data, |conn| {
            mol_pour(
                conn,
                &where_out.store,
                &request,
                &where_out.prefix,
                &actor,
                &now,
            )
        })?
    };
    if cli.json {
        println!("{}", Envelope::success(&outcome).to_json());
    } else {
        print_pour(&outcome);
    }
    Ok(0)
}

/// The text form of `mol pour`: `<key> <id> <title>` per step, the id
/// `(dry run)` when nothing was written, and the root id last (or `(dry run)`).
fn print_pour(outcome: &PourOutcome) {
    for step in &outcome.steps {
        let id = step.id.as_deref().unwrap_or("(dry run)");
        println!("{} {} {}", step.key, id, step.title);
    }
    match &outcome.root {
        Some(root) => println!("{root}"),
        None => println!("(dry run)"),
    }
}

/// `rbd mol show`: the molecule under the shared lock. A step id resolves to
/// its root through `mol_show`; the JSON form is the `{root, steps, progress}`
/// object and the text form is one line per step then `progress done/total`.
fn cmd_mol_show(cli: &Cli, id: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let show = with_store_read(&where_out.data, |conn| mol_show(conn, id))?;
    if cli.json {
        println!("{}", Envelope::success(&show).to_json());
    } else {
        print_molecule(&show);
    }
    Ok(0)
}

/// The text form of `mol show`: `<id> [<status>] <title>` per step, with a
/// ` [gate: <state>]` marker on a gated step, then `progress <done>/<total>`.
fn print_molecule(show: &MoleculeShow) {
    for step in &show.steps {
        let mut line = format!("{} [{}] {}", step.row.id, step.row.status, step.row.title);
        if let Some(gate) = &step.gate {
            line.push_str(&format!(" [gate: {}]", gate.state));
        }
        println!("{line}");
    }
    println!("progress {}/{}", show.progress.done, show.progress.total);
}

/// `rbd mol current`: the one frame of a molecule under the shared lock. With
/// no root the store's single unfinished molecule is used; a step id resolves
/// to its root. The JSON form is the one-element frame array, the text form the
/// molecule line, the current and next step keys, the progress and one line per
/// step.
fn cmd_mol_current(cli: &Cli, root: Option<&str>) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let frames = with_store_read(&where_out.data, |conn| mol_current(conn, root))?;
    if cli.json {
        println!("{}", Envelope::success(&frames).to_json());
    } else {
        print_frames(&frames);
    }
    Ok(0)
}

/// The text form of `mol current`: `molecule <id> <title>`, `current: <key|->`,
/// `next: <key|->`, `progress <done>/<total>`, then `<id> [<status>] <title>`
/// per step, `* ` marking the current step and ` [gate: <state>]` a gated one.
fn print_frames(frames: &[CurrentFrame]) {
    for frame in frames {
        println!("molecule {} {}", frame.molecule_id, frame.molecule_title);
        let key = |row: &Option<IssueRow>| match row {
            Some(row) => row.step_key().unwrap_or(&row.digest.id).to_string(),
            None => "-".to_string(),
        };
        println!("current: {}", key(&frame.current_step));
        println!("next: {}", key(&frame.next_step));
        println!("progress {}/{}", frame.completed, frame.total);
        let current = frame
            .current_step
            .as_ref()
            .map(|row| row.digest.id.as_str());
        for step in &frame.steps {
            let marker = if Some(step.issue.digest.id.as_str()) == current {
                "*"
            } else {
                " "
            };
            let mut line = format!(
                "{marker} {} [{}] {}",
                step.issue.digest.id, step.status, step.issue.digest.title
            );
            if let Some(gate) = &step.gate {
                line.push_str(&format!(" [gate: {}]", gate.state));
            }
            println!("{line}");
        }
    }
}

/// `rbd ready`: open digests with no reason, in `list` order. With `--mol` the
/// same rules restricted to the steps of that molecule, as `{molecule_id,
/// molecule_title, total_steps, ready_steps, steps}` and a one-line header in
/// the text form.
fn cmd_ready(cli: &Cli, filter: ListFilter, mol: Option<&str>) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    if let Some(target) = mol {
        let ready = with_store_read(&where_out.data, |conn| mol_ready(conn, target, &filter))?;
        if cli.json {
            println!("{}", Envelope::success(&ready).to_json());
        } else {
            // The text header: the molecule, then its `ready/total` counts,
            // above the one digest line per ready step.
            println!(
                "molecule: {} — {} · {}/{} ready",
                ready.molecule_id, ready.molecule_title, ready.ready_steps, ready.total_steps
            );
            for digest in &ready.steps {
                print_digest_line(digest);
            }
        }
        return Ok(0);
    }
    let digests = with_store_read(&where_out.data, |conn| ready_issues(conn, &filter))?;
    if cli.json {
        println!("{}", Envelope::success(&digests).to_json());
    } else {
        for digest in &digests {
            print_digest_line(digest);
        }
    }
    Ok(0)
}

/// `rbd blocked`: open digests with their reasons, in `list` order.
fn cmd_blocked(cli: &Cli) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let blocked = with_store_read(&where_out.data, blocked_issues)?;
    if cli.json {
        println!("{}", Envelope::success(&blocked).to_json());
    } else {
        for issue in &blocked {
            // `blocked_issues` only returns issues with at least one reason.
            let reasons: Vec<String> = issue
                .reasons
                .iter()
                .map(|reason| format!("{}: {}", reason.kind, reason.id))
                .collect();
            println!("{} ({})", digest_line(&issue.digest), reasons.join(", "));
        }
    }
    Ok(0)
}

/// `rbd remember`: one transaction under the exclusive lock; the text form
/// prints the key, `--json` the outcome (`key`, `changed`).
fn cmd_remember(cli: &Cli, text: &str, key: Option<&str>) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let text = read_text(text)?;
    let now = now_rfc3339_millis();
    let outcome = with_store_write(&where_out.data, |conn| remember(conn, &text, key, &now))?;
    if cli.json {
        println!("{}", Envelope::success(&outcome).to_json());
    } else {
        println!("{}", outcome.key);
    }
    Ok(0)
}

/// `rbd recall`: one memory's text, by exact key.
fn cmd_recall(cli: &Cli, key: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let memory = with_store_read(&where_out.data, |conn| recall(conn, key))?;
    if cli.json {
        println!("{}", Envelope::success(&memory).to_json());
    } else {
        print!("{}", memory.text);
        if !memory.text.ends_with('\n') {
            println!();
        }
    }
    Ok(0)
}

/// `rbd memories`: `key: <first line, 80 characters>` lines, newest first.
fn cmd_memories(cli: &Cli, query: Option<&str>) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let memories = with_store_read(&where_out.data, |conn| list_memories(conn, query))?;
    if cli.json {
        println!("{}", Envelope::success(&memories).to_json());
    } else {
        for memory in &memories {
            println!("{}: {}", memory.key, first_line(&memory.text, 80));
        }
    }
    Ok(0)
}

/// `rbd forget`: one transaction under the exclusive lock.
fn cmd_forget(cli: &Cli, key: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    with_store_write(&where_out.data, |conn| forget(conn, key))?;
    if cli.json {
        println!("{}", Envelope::success(&()).to_json());
    } else {
        println!("forgot {key}");
    }
    Ok(0)
}

/// `rbd prime`: the session context, read-only under the shared lock. The
/// workspace line carries `where`'s `kind` string; `--json` data is the whole
/// `PrimeOutput` and its `text` is the exact text output.
fn cmd_prime(cli: &Cli, lean: bool, budget: Option<usize>) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let workspace = PrimeWorkspace {
        store: where_out.store.display().to_string(),
        prefix: where_out.prefix,
        kind: where_out.kind.as_str().to_string(),
    };
    let opts = PrimeOptions {
        lean,
        budget: budget.unwrap_or(DEFAULT_PRIME_BUDGET),
    };
    let actor = actor(cli);
    let output = with_store_read(&where_out.data, |conn| {
        prime(conn, &opts, &workspace, &actor)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&output).to_json());
    } else {
        print!("{}", output.text);
    }
    Ok(0)
}

/// `rbd stats`: the store's counts, read-only under the shared lock in one
/// read transaction. `--json` data is the whole `Stats`.
fn cmd_stats(cli: &Cli) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let output = with_store_read(&where_out.data, stats)?;
    if cli.json {
        println!("{}", Envelope::success(&output).to_json());
    } else {
        print_stats(&output);
    }
    Ok(0)
}

/// `rbd doctor`: the offline checks of section 7. Without `--fix` it is
/// read-only under the shared lock; the report is printed either way and the
/// exit code is 6 when any check is an `error`, 0 otherwise. `--json` data is
/// the whole `DoctorReport`.
fn cmd_doctor(cli: &Cli, fix: bool, stale_days: i64) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let options = DoctorOptions { fix, stale_days };
    let actor = actor(cli);
    let now = now_rfc3339_millis();
    let report = if std::env::var_os("RBD_DOCTOR_TIMINGS").is_some() {
        let (report, timings) = doctor_timed(&where_out.store, &options, &actor, &now)?;
        for (name, elapsed) in &timings {
            eprintln!("doctor {name}: {:.3} ms", elapsed.as_secs_f64() * 1000.0);
        }
        let total: std::time::Duration = timings.iter().map(|(_, elapsed)| *elapsed).sum();
        eprintln!(
            "doctor checks total: {:.3} ms",
            total.as_secs_f64() * 1000.0
        );
        report
    } else {
        doctor(&where_out.store, &options, &actor, &now)?
    };
    if cli.json {
        println!("{}", Envelope::success(&report).to_json());
    } else {
        print_doctor(&report);
    }
    Ok(if report.summary.error == 0 { 0 } else { 6 })
}

/// `rbd doctor conflicts`: the entries of `conflicts.jsonl`, oldest first.
/// `--json` data is the record array.
fn cmd_doctor_conflicts(cli: &Cli) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let records = doctor_conflicts(&where_out.store)?;
    if cli.json {
        println!("{}", Envelope::success(&records).to_json());
    } else {
        for record in &records {
            print_conflict(record);
        }
    }
    Ok(0)
}

/// `rbd doctor --clear-conflicts --yes`: truncate `conflicts.jsonl` and say
/// how many entries it held. Without `--yes` it is a usage error (exit 2).
fn cmd_doctor_clear_conflicts(cli: &Cli, yes: bool) -> Result<u8, Error> {
    if !yes {
        return Err(Error::Usage(
            "`doctor --clear-conflicts` needs `--yes` to truncate conflicts.jsonl".to_string(),
        ));
    }
    let where_out = resolved(cli)?;
    let cleared = clear_conflicts(&where_out.store)?;
    if cli.json {
        println!("{}", Envelope::success(&cleared).to_json());
    } else {
        println!("cleared {cleared} conflict record(s)");
    }
    Ok(0)
}

/// `rbd export`: the one-way JSONL exit (section 8), read-only under the shared
/// lock in one read transaction. The output is the data, so `--json` wraps
/// nothing (errors still use the envelope). `--format` other than `jsonl` is a
/// usage error (exit 2); `--output <path>` writes the same bytes as stdout, and
/// nothing is written when the path cannot be created (exit 1).
fn cmd_export(
    cli: &Cli,
    format: &str,
    output: Option<&Path>,
    include_wisps: bool,
) -> Result<u8, Error> {
    if format != "jsonl" {
        return Err(Error::Usage(format!(
            "format {format:?} is not available; export writes jsonl"
        )));
    }
    let where_out = resolved(cli)?;
    let lines = with_store_read(&where_out.data, |conn| export_lines(conn, include_wisps))?;
    let mut text = String::new();
    for line in &lines {
        text.push_str(line);
        text.push('\n');
    }
    match output {
        Some(path) if path != Path::new("-") => write_atomic(path, text.as_bytes())?,
        _ => print!("{text}"),
    }
    Ok(0)
}

/// Write `bytes` to `path` through a sibling temporary file in the same
/// directory and rename it into place, so an existing destination is never
/// truncated by a failed write.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name().ok_or_else(|| {
        Error::Unexpected(format!(
            "cannot write {}: the path has no file name",
            path.display()
        ))
    })?;
    let mut temp_name = file_name.to_os_string();
    temp_name.push(format!(".tmp-{}", std::process::id()));
    let temp_path = parent.join(temp_name);
    if let Err(err) = std::fs::write(&temp_path, bytes) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(Error::Unexpected(format!(
            "cannot write {}: {err}",
            path.display()
        )));
    }
    if let Err(err) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(Error::Unexpected(format!(
            "cannot write {}: {err}",
            path.display()
        )));
    }
    Ok(())
}

/// `rbd wisp create`: one transaction under the exclusive lock; the text form
/// prints the id, `--json` the digest. The free-text flags accept `-` for
/// stdin.
fn cmd_wisp_create(cli: &Cli, mut new: NewIssue) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    new.title = read_text(&new.title)?;
    new.description = opt_read_text(new.description)?;
    new.design = opt_read_text(new.design)?;
    new.acceptance = opt_read_text(new.acceptance)?;
    new.notes = opt_read_text(new.notes)?;
    new.parent = None;
    new.external_ref = None;
    let actor = actor(cli);
    let now = now_rfc3339_millis();
    let digest = with_store_write(&where_out.data, |conn| {
        create_wisp(conn, &new, &where_out.prefix, &actor, &now)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&digest).to_json());
    } else {
        println!("{}", digest.id);
    }
    Ok(0)
}

/// `rbd wisp list`: digest rows, closed wisps only with `--all`.
fn cmd_wisp_list(cli: &Cli, all: bool) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let wisps = with_store_read(&where_out.data, |conn| list_wisps(conn, all))?;
    if cli.json {
        println!("{}", Envelope::success(&wisps).to_json());
    } else {
        for digest in &wisps {
            print_digest_line(digest);
        }
    }
    Ok(0)
}

/// `rbd wisp show`: the full wisp.
fn cmd_wisp_show(cli: &Cli, id: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let wisp = with_store_read(&where_out.data, |conn| {
        show_wisp(conn, id, &where_out.prefix)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&wisp).to_json());
    } else {
        print_wisp(&wisp);
    }
    Ok(0)
}

/// `rbd wisp close`: one transaction; closing a closed wisp writes nothing.
fn cmd_wisp_close(cli: &Cli, id: &str, reason: Option<String>) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let reason = opt_read_text(reason)?;
    let now = now_rfc3339_millis();
    let digest = with_store_write(&where_out.data, |conn| {
        close_wisp(conn, id, &where_out.prefix, reason.as_deref(), &now)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&digest).to_json());
    } else {
        println!("closed {}", digest.id);
    }
    Ok(0)
}

/// `rbd wisp promote`: one transaction; the text form is `<wisp> -> <issue>`.
fn cmd_wisp_promote(cli: &Cli, id: &str) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let now = now_rfc3339_millis();
    let outcome: PromoteOutcome = with_store_write(&where_out.data, |conn| {
        promote_wisp(conn, id, &where_out.prefix, &now)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&outcome).to_json());
    } else {
        println!("{} -> {}", outcome.wisp, outcome.issue);
    }
    Ok(0)
}

/// `rbd wisp delete`: without `--yes` it is a usage error (exit 2) and
/// nothing is touched.
fn cmd_wisp_delete(cli: &Cli, id: &str, yes: bool) -> Result<u8, Error> {
    if !yes {
        return Err(Error::Usage(
            "wisp delete removes a wisp and its note; pass --yes to confirm".to_string(),
        ));
    }
    let where_out = resolved(cli)?;
    with_store_write(&where_out.data, |conn| {
        delete_wisp(conn, id, &where_out.prefix)
    })?;
    if cli.json {
        println!("{}", Envelope::success(&()).to_json());
    } else {
        println!("deleted {id}");
    }
    Ok(0)
}

/// `rbd wisp gc`: a dry run under the shared lock unless `--force` takes the
/// exclusive lock and deletes the candidates.
fn cmd_wisp_gc(cli: &Cli, age_text: &str, abandoned: bool, force: bool) -> Result<u8, Error> {
    let age = parse_age(age_text)?;
    let where_out = resolved(cli)?;
    let now = now_rfc3339_millis();
    let outcome: GcOutcome = if force {
        with_store_write(&where_out.data, |conn| {
            wisp_gc(conn, age, age_text, abandoned, true, &now)
        })?
    } else {
        with_store_read(&where_out.data, |conn| {
            wisp_gc(conn, age, age_text, abandoned, false, &now)
        })?
    };
    if cli.json {
        println!("{}", Envelope::success(&outcome).to_json());
    } else {
        print_gc(&outcome);
    }
    Ok(0)
}

/// Parse a `wisp gc --age` value: `<n>m`, `<n>h` or `<n>d`; anything else is
/// a usage error (exit 2).
fn parse_age(text: &str) -> Result<std::time::Duration, Error> {
    parse_wisp_age(text)
}

/// The free-text argument helper for an optional flag: `-` reads stdin.
fn opt_read_text(value: Option<String>) -> Result<Option<String>, Error> {
    match value {
        Some(text) => Ok(Some(read_text(&text)?)),
        None => Ok(None),
    }
}

/// A free-text argument: `-` reads all of stdin as UTF-8, keeping any trailing
/// newline as given (section 1); anything else is the text itself.
fn read_text(arg: &str) -> Result<String, Error> {
    if arg != "-" {
        return Ok(arg.to_string());
    }
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|err| Error::Unexpected(format!("cannot read stdin: {err}")))?;
    Ok(text)
}

/// The first line of `text`, at most `limit` characters.
fn first_line(text: &str, limit: usize) -> String {
    text.lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(limit)
        .collect()
}

/// `rbd merge-driver`: git calls it as `rbd merge-driver %O %A %B %P`. It
/// prints nothing on success; any failure exits 6 naming the note and leaves
/// `%A` untouched (design 2.6), so git leaves the path unmerged.
fn cmd_merge_driver(base: &Path, ours: &Path, theirs: &Path, path: &Path) -> Result<u8, Error> {
    run_merge_driver(base, ours, theirs, path)?;
    Ok(0)
}

/// `rbd sync`: sync the store with its remote (design section 3). The text
/// form prints the counts of the one sync; `--json` carries the same counts.
/// `--dry-run` (design section 9) reports what a sync would do and writes
/// nothing in `data/`.
fn cmd_sync(cli: &Cli, dry_run: bool) -> Result<u8, Error> {
    let where_out = resolved(cli)?;
    let options = SyncOptions::from_store(&where_out.store, &where_out.data, &actor(cli))?;
    if dry_run {
        let outcome = sync_dry_run(&options)?;
        if cli.json {
            println!("{}", Envelope::success(&outcome).to_json());
        } else {
            print_dry_run(&outcome);
        }
        return Ok(0);
    }
    let outcome = sync_store(&options)?;
    if cli.json {
        println!("{}", Envelope::success(&outcome).to_json());
    } else {
        print_sync(&outcome);
    }
    Ok(0)
}

/// `rbd convert-from-bd`: one conversion under the exclusive lock (contract
/// `docs/design/convert-from-bd.md` section 1). `--report` is checked first, so
/// an existing path is exit 2 before the store is resolved or any input is
/// read; then the report is printed (text, or the success envelope with
/// `--json`), then `--report` is written. Preflight failure prints the report
/// as well and is exit 6; every other failure propagates unchanged.
fn cmd_convert_from_bd(
    cli: &Cli,
    from: Option<&str>,
    bd_dir: Option<&Path>,
    dry_run: bool,
    skip_invalid: bool,
    report: Option<&Path>,
) -> Result<u8, Error> {
    if let Some(path) = report {
        if std::fs::symlink_metadata(path).is_ok() {
            return Err(Error::Usage(format!(
                "--report {} already exists; pass a path that does not exist yet",
                path.display()
            )));
        }
    }
    let where_out = resolved(cli)?;
    let input = match from {
        Some("-") => ConvertInput::Stdin,
        Some(path) => ConvertInput::File(PathBuf::from(path)),
        None => ConvertInput::Bd {
            dir: match bd_dir {
                Some(dir) => dir.to_path_buf(),
                None => std::env::current_dir().map_err(|err| {
                    Error::Unexpected(format!("cannot read the current directory: {err}"))
                })?,
            },
        },
    };
    let request = ConvertRequest {
        data: where_out.data.clone(),
        prefix: where_out.prefix.clone(),
        input,
        dry_run,
        skip_invalid,
        actor: actor(cli),
    };
    let outcome = convert_from_bd(&request)?;
    if cli.json {
        println!("{}", Envelope::success(&outcome.report).to_json());
    } else {
        print_conversion_report(&outcome.report, outcome.blocked);
    }
    if let Some(path) = report {
        write_conversion_report(path, &outcome.report, !dry_run && !outcome.blocked)?;
    }
    Ok(if outcome.blocked { 6 } else { 0 })
}

/// Write the conversion report to `path`, which must not exist yet (create-new):
/// the pretty JSON plus a trailing newline. A failed write is exit 1, with
/// `path`, `os_error` and `committed` in `error.details`; the message says when
/// the conversion itself had already been committed, so the loss is only the
/// report file.
fn write_conversion_report(
    path: &Path,
    report: &ConversionReport,
    committed: bool,
) -> Result<(), Error> {
    let json = format!(
        "{}\n",
        serde_json::to_string_pretty(report).expect("the conversion report serialises")
    );
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| report_write_error(path, &err, committed))?;
    file.write_all(json.as_bytes())
        .map_err(|err| report_write_error(path, &err, committed))
}

/// The exit 1 failure for a `--report` write: `path`, `os_error` and whether
/// the conversion itself was committed, in the error detail and the message.
fn report_write_error(path: &Path, err: &std::io::Error, committed: bool) -> Error {
    let message = if committed {
        format!(
            "the conversion itself was committed, but the report could not be written to {}: {err}",
            path.display()
        )
    } else {
        format!(
            "the report could not be written to {}: {err}",
            path.display()
        )
    };
    Error::Unexpected(message).with_details(serde_json::json!({
        "path": path.display().to_string(),
        "os_error": err.to_string(),
        "committed": committed,
    }))
}

/// `rbd mcp`: serve MCP on stdout, so `--json` has no meaning here and is
/// refused before the store is resolved (exit 2). A missing store exits 3
/// with the message on stderr and stdout still empty.
fn cmd_mcp(cli: &Cli) -> Result<u8, Error> {
    if cli.json {
        return Err(Error::Usage(
            "`rbd mcp` speaks MCP on stdout; --json does not apply".to_string(),
        ));
    }
    rbd_mcp::run(&rbd_mcp::StartOptions {
        dir: cli.dir.clone(),
        actor: cli.actor.clone(),
    })
}

/// The `list` digest line: `{id} {status} p{priority} {type} {title}`.
fn digest_line(digest: &Digest) -> String {
    format!(
        "{} {} p{} {} {}",
        digest.id, digest.status, digest.priority, digest.type_, digest.title
    )
}

/// Print one `list` digest line.
fn print_digest_line(digest: &Digest) {
    println!("{}", digest_line(digest));
}

/// Print one issue's edges: one line per edge type that has any, in the
/// canonical type order, with `out:` and `in:` ids.
fn print_edges(edges: &Edges) {
    for &name in rbd_core::EDGE_TYPES {
        let sides = edges
            .sides(name)
            .unwrap_or_else(|| unreachable!("{name} has a slot in Edges"));
        let mut line = String::from(name);
        if !sides.outbound.is_empty() {
            line.push_str(&format!(" out: {}", join_edge_ids(&sides.outbound)));
        }
        if !sides.inbound.is_empty() {
            line.push_str(&format!(" in: {}", join_edge_ids(&sides.inbound)));
        }
        if line != name {
            println!("{line}");
        }
    }
}

/// The ids of edge entries joined with `, `.
fn join_edge_ids(refs: &[EdgeRef]) -> String {
    refs.iter()
        .map(|edge| edge.id.as_str())
        .collect::<Vec<_>>()
        .join(", ")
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

/// The text form of `sync` (design section 3): the notes added, changed and
/// removed, the records merged and the validation fixes, then whether the
/// branch was pushed.
fn print_sync(outcome: &SyncOutcome) {
    let pushed = if outcome.pushed {
        "pushed"
    } else {
        "not pushed"
    };
    println!(
        "sync: added {} changed {} removed {} merged {} fixes {}; {}",
        outcome.added, outcome.changed, outcome.removed, outcome.merged, outcome.fixes, pushed
    );
}

/// The text form of `sync --dry-run` (design section 9): one report line.
fn print_dry_run(outcome: &DryRunOutcome) {
    println!(
        "would: {}; ahead {}, behind {}, uncommitted {}, both sides changed {}",
        outcome.would,
        outcome.ahead,
        outcome.behind,
        outcome.uncommitted.len(),
        outcome.both_sides_changed.len()
    );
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

/// The text form of `show`: one `label: value` line per set property, then
/// the body sections.
fn print_full(issue: &FullIssue) {
    println!("id: {}", issue.id);
    println!("title: {}", issue.title);
    println!("status: {}", issue.status);
    println!("priority: {}", issue.priority);
    println!("type: {}", issue.type_);
    if let Some(value) = &issue.assignee {
        println!("assignee: {value}");
    }
    if !issue.labels.is_empty() {
        println!("labels: {}", issue.labels.join(", "));
    }
    if let Some(value) = &issue.parent {
        println!("parent: {value}");
    }
    println!("created_by: {}", issue.created_by);
    println!("created_at: {}", issue.created_at);
    println!("updated_at: {}", issue.updated_at);
    if let Some(value) = &issue.closed_at {
        println!("closed_at: {value}");
    }
    if let Some(value) = &issue.close_reason {
        println!("close_reason: {value}");
    }
    if let Some(value) = &issue.external_ref {
        println!("external_ref: {value}");
    }
    if let Some(value) = &issue.claimed_by {
        println!("claimed_by: {value}");
    }
    if let Some(value) = &issue.claimed_at {
        println!("claimed_at: {value}");
    }
    if let Some(text) = &issue.description {
        println!("\n{text}");
    }
    for (name, value) in [
        ("design", &issue.design),
        ("acceptance", &issue.acceptance),
        ("notes", &issue.notes),
    ] {
        if let Some(text) = value {
            println!("\n## {name}\n\n{text}");
        }
    }
    if let Some(comments) = &issue.comments {
        for comment in comments {
            println!();
            print_comment(comment);
        }
    }
}

/// The text form of one gate: `<id> <state> <type> <issue>`, then
/// ` timeout=<duration>` and ` await_id=<json-quoted>` when the gate carries
/// them (`await_id` last), then `: <first line of the reason>` when the gate
/// has one (section 3).
fn print_gate(gate: &Gate) {
    let mut line = format!("{} {} {} {}", gate.id, gate.state, gate.type_, gate.issue);
    if let Some(timeout) = &gate.timeout {
        line.push_str(&format!(" timeout={timeout}"));
    }
    if let Some(await_id) = &gate.await_id {
        let quoted = serde_json::to_string(await_id).expect("a JSON string always serialises");
        line.push_str(&format!(" await_id={quoted}"));
    }
    if let Some(reason) = &gate.reason {
        line.push_str(&format!(": {}", first_line(reason, 80)));
    }
    println!("{line}");
}

/// The text form of one comment: `<created_at> <author>: <first line>`, then
/// the full text indented by two spaces (section 2).
fn print_comment(comment: &Comment) {
    let first = comment.text.lines().next().unwrap_or("");
    println!("{} {}: {}", comment.created_at, comment.author, first);
    for line in comment.text.lines() {
        if line.is_empty() {
            println!();
        } else {
            println!("  {line}");
        }
    }
}
/// The text form of `wisp show`: one `label: value` line per set property,
/// then the body sections.
fn print_wisp(wisp: &Wisp) {
    println!("id: {}", wisp.id);
    println!("title: {}", wisp.title);
    println!("status: {}", wisp.status);
    println!("priority: {}", wisp.priority);
    println!("type: {}", wisp.type_);
    if let Some(value) = &wisp.assignee {
        println!("assignee: {value}");
    }
    if !wisp.labels.is_empty() {
        println!("labels: {}", wisp.labels.join(", "));
    }
    println!("created_by: {}", wisp.created_by);
    println!("created_at: {}", wisp.created_at);
    println!("updated_at: {}", wisp.updated_at);
    if let Some(value) = &wisp.closed_at {
        println!("closed_at: {value}");
    }
    if let Some(value) = &wisp.close_reason {
        println!("close_reason: {value}");
    }
    if let Some(value) = &wisp.external_ref {
        println!("external_ref: {value}");
    }
    if let Some(text) = &wisp.description {
        println!("\n{text}");
    }
    for (name, value) in [
        ("design", &wisp.design),
        ("acceptance", &wisp.acceptance),
        ("notes", &wisp.notes),
    ] {
        if let Some(text) = value {
            println!("\n## {name}\n\n{text}");
        }
    }
}

/// The text form of `wisp gc`: the candidate ids, then a summary line.
fn print_gc(outcome: &GcOutcome) {
    for id in &outcome.candidates {
        println!("{id}");
    }
    let noun = if outcome.candidates.len() == 1 {
        "wisp"
    } else {
        "wisps"
    };
    if outcome.dry_run {
        println!("dry run: would delete {} {noun}", outcome.candidates.len());
    } else {
        println!("deleted {} {noun}", outcome.deleted.len());
    }
}

/// The text form of `stats`: one `key: value` line per top-level field, the
/// nested counts as `name=count` pairs (`by_type`'s types in key order).
fn print_stats(counts: &Stats) {
    println!(
        "issues: open={} in_progress={} blocked={} deferred={} closed={} total={}",
        counts.issues.open,
        counts.issues.in_progress,
        counts.issues.blocked,
        counts.issues.deferred,
        counts.issues.closed,
        counts.issues.total
    );
    println!("ready: {}", counts.ready);
    println!("blocked_by_reasons: {}", counts.blocked_by_reasons);
    let pairs: Vec<String> = counts
        .by_type
        .iter()
        .map(|(type_, count)| format!("{type_}={count}"))
        .collect();
    if pairs.is_empty() {
        println!("by_type:");
    } else {
        println!("by_type: {}", pairs.join(" "));
    }
    println!("gates_pending: {}", counts.gates_pending);
    println!("comments: {}", counts.comments);
    println!("memories: {}", counts.memories);
    println!(
        "wisps: open={} closed={}",
        counts.wisps.open, counts.wisps.closed
    );
}

/// The text form of `doctor`: one `<status> <check>: <message>` line per
/// check, in report order, then a summary line.
fn print_doctor(report: &DoctorReport) {
    for check in &report.checks {
        let fixed = if check.fixed { " (fixed)" } else { "" };
        println!(
            "{} {}: {}{fixed}",
            check.status.as_str(),
            check.check,
            check.message
        );
    }
    let summary = &report.summary;
    println!(
        "summary: {} ok, {} warn, {} error, {} fixed",
        summary.ok, summary.warn, summary.error, summary.fixed
    );
}

/// The text form of the conversion report: one line per report key, in contract
/// section 8 order (maps as `k=v` pairs joined by `,`, or `none` when empty;
/// lists as their length), then one line per problem class with the first five
/// ids and `(+n more)`, then the last line. `blocked` is what the outcome says
/// rather than the report: preflight failure and a `--skip-invalid` conversion
/// both leave problems listed.
fn print_conversion_report(report: &ConversionReport, blocked: bool) {
    println!("mode: {}", report.mode);
    println!(
        "source: {} records={} prefixes={}",
        report.source.kind,
        report.source.records,
        list_or_none(&report.source.prefixes)
    );
    println!(
        "created: issues={} wisps={} gates={} comments={} memories={} molecules={} molecule_steps={} edges=BLOCKS={} WAITS_FOR={} PARENT_OF={} RELATED={} DISCOVERED_FROM={}",
        report.created.issues,
        report.created.wisps,
        report.created.gates,
        report.created.comments,
        report.created.memories,
        report.created.molecules,
        report.created.molecule_steps,
        report.created.edges.blocks,
        report.created.edges.waits_for,
        report.created.edges.parent_of,
        report.created.edges.related,
        report.created.edges.discovered_from
    );
    println!(
        "existing_skipped: issues={} wisps={} gates={} comments={} memories={} edges={}",
        report.existing_skipped.issues,
        report.existing_skipped.wisps,
        report.existing_skipped.gates,
        report.existing_skipped.comments,
        report.existing_skipped.memories,
        report.existing_skipped.edges
    );
    println!(
        "skipped: infra={} by_type={} orphan_gates={} unknown_type={}",
        report.skipped.infra.total,
        pairs_or_none(&report.skipped.infra.by_type),
        report.skipped.orphan_gates.len(),
        report.skipped.unknown_type
    );
    println!(
        "gates: await_type={} rbd_type={} degraded={}",
        pairs_or_none(&report.gates.by_await_type),
        pairs_or_none(&report.gates.by_rbd_type),
        report.gates.degraded
    );
    println!(
        "dropped: edges=dangling={} wisp={} identity={} self={} duplicate={} fields={} labels={} comments={} metadata_keys={}",
        report.dropped.edges.dangling,
        report.dropped.edges.wisp,
        report.dropped.edges.identity,
        report.dropped.edges.self_edge,
        report.dropped.edges.duplicate,
        pairs_or_none(&report.dropped.fields),
        report.dropped.labels,
        report.dropped.comments,
        pairs_or_none(&report.dropped.metadata_keys)
    );
    println!(
        "notes: blocked_to_open={} in_progress_unclaimed={} extra_parent={} cycle_downgraded={} unknown_status={} unknown_dep_type={} memory_key_changed={} empty_title={} heading_escaped={}",
        report.notes.blocked_to_open,
        report.notes.in_progress_unclaimed,
        report.notes.extra_parent,
        report.notes.cycle_downgraded.len(),
        pairs_or_none(&report.notes.unknown_status),
        pairs_or_none(&report.notes.unknown_dep_type),
        report.notes.memory_key_changed.len(),
        report.notes.empty_title,
        report.notes.heading_escaped
    );
    println!(
        "minted: count={} by_reason={}",
        report.minted.count,
        pairs_or_none(&report.minted.by_reason)
    );
    println!("templates: {}", report.templates);
    println!("problems: {}", report.problems.len());
    println!("conflicts: {}", report.conflicts.len());
    for (code, ids) in problem_classes(report) {
        let shown: Vec<&str> = ids.iter().take(5).copied().collect();
        let more = if ids.len() > 5 {
            format!(" (+{} more)", ids.len() - 5)
        } else {
            String::new()
        };
        println!("{code}: {}{more}", shown.join(", "));
    }
    println!("{}", conversion_last_line(report, blocked));
}

/// The problem ids of the report grouped by code, one group per class in
/// report order (the report is already sorted by code then id).
fn problem_classes(report: &ConversionReport) -> Vec<(&str, Vec<&str>)> {
    let mut classes: Vec<(&str, Vec<&str>)> = Vec::new();
    for problem in &report.problems {
        match classes.iter_mut().find(|(code, _)| *code == problem.code) {
            Some((_, ids)) => ids.push(problem.id.as_str()),
            None => classes.push((problem.code, vec![problem.id.as_str()])),
        }
    }
    classes
}

/// The documented last line of the text report: what happened to the store and
/// the next step (`rbd sync`), or why nothing was written.
fn conversion_last_line(report: &ConversionReport, blocked: bool) -> String {
    let dropped = report.problems.len();
    if blocked {
        format!("nothing written; {dropped} preflight problems")
    } else if report.mode == "dry_run" {
        "dry run; nothing written".to_string()
    } else if dropped > 0 {
        format!("converted ({dropped} records dropped); run rbd sync to publish")
    } else {
        "converted; run rbd sync to publish".to_string()
    }
}

/// A list joined by `,`, or `none` when it is empty.
fn list_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(",")
    }
}

/// A map as `k=v` pairs joined by `,`, or `none` when it is empty.
fn pairs_or_none(map: &BTreeMap<String, usize>) -> String {
    if map.is_empty() {
        "none".to_string()
    } else {
        map.iter()
            .map(|(key, count)| format!("{key}={count}"))
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// The text form of one conflict record: `<at> <kind> <id>`, then the record's
/// set fields (`field=`, `kept=`, `lost=`, `detail=`).
fn print_conflict(record: &ConflictRecord) {
    let mut line = format!("{} {} {}", record.at, record.kind, record.id);
    if let Some(field) = &record.field {
        line.push_str(&format!(" field={field}"));
    }
    if !record.kept.is_null() {
        line.push_str(&format!(" kept={}", record.kept));
    }
    if !record.lost.is_null() {
        line.push_str(&format!(" lost={}", record.lost));
    }
    let empty_detail =
        record.detail.is_null() || record.detail.as_object().is_some_and(|map| map.is_empty());
    if !empty_detail {
        line.push_str(&format!(" detail={}", record.detail));
    }
    println!("{line}");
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

#[cfg(test)]
#[allow(dead_code)]
mod commit;

fn main() -> ExitCode {
    let json = std::env::args().any(|arg| arg == "--json");
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            report(&err, json);
            ExitCode::from(err.exit_code())
        }
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn color_flag_parses_the_three_choices() {
        let cli = Cli::try_parse_from(["rbd", "--color", "never", "stats"]).expect("parse");
        assert_eq!(cli.color, text::ColorChoice::Never);
        let cli = Cli::try_parse_from(["rbd", "--color", "always", "stats"]).expect("parse");
        assert_eq!(cli.color, text::ColorChoice::Always);
        let cli = Cli::try_parse_from(["rbd", "stats"]).expect("parse");
        assert_eq!(cli.color, text::ColorChoice::Auto);
    }
}
