//! `doctor` (docs/design/remaining-commands.md section 7): the offline store
//! checks, read-only unless `--fix` asks for repairs.
//!
//! Without `--fix` the command takes the shared `.rbd/lock` and opens the
//! store read-only; it never does the writable open that rebuilds a missing
//! `.relate/` sidecar, so a missing sidecar is reported, not repaired. Every
//! check reports its own status and message: a check that finds a problem sets
//! its status and never fails the command. The only exit code other than the
//! error vocabulary is the report's own (6 when any check is `error`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use relate::Connection;
use serde::Serialize;

use crate::config::{Config, CONFIG_FILE};
use crate::conflicts::{append_conflicts, conflicts_path, read_conflicts, ConflictRecord};
use crate::deps::{
    dependency_cycle_message, find_cycles, find_two_parents, parent_edges, precedence_edges,
};
use crate::driver::read_note;
use crate::error::{Error, Result};
use crate::git::{first_tracked_symlink, git_stdout_allow_failure};
use crate::ids::label_shape_reason;
use crate::init::{
    merge_driver_command, register_merge_driver, DATA_GITATTRIBUTES, DATA_GITIGNORE, DATA_ONTOLOGY,
    ONTOLOGY_FILE, ONTOLOGY_VERSION,
};
use crate::issues::{opt_str, run};
use crate::lock::{self, LockDeadline};
use crate::store::{map_relate_error, open_store, open_within, OpenMode, Store};
use crate::time::parse_rfc3339_millis;
use crate::validate::{validate_store, CLAIM_LABELS, DURABLE_LABELS, GENERATED_VIEWS, NOTE_LABELS};
/// How many days an `in_progress` claim may stand before `stale_claims` warns.
pub const DEFAULT_STALE_DAYS: i64 = 14;

/// The checks in the order section 7 lists them, paired with whether `--fix`
/// repairs them. The report always carries all of them, in this order.
const CHECKS: [(&str, bool); 14] = [
    ("layout", false),
    ("ontology", true),
    ("git_config", true),
    ("merge_state", false),
    ("symlinks", false),
    ("sidecar", true),
    ("notes", false),
    ("links", true),
    ("graph", true),
    ("claims", true),
    ("stale_claims", false),
    ("orphans", false),
    ("locks", false),
    ("conflicts", false),
];

/// The status of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Error,
}

impl CheckStatus {
    /// The lowercase word the JSON and the text output use.
    pub fn as_str(self) -> &'static str {
        match self {
            CheckStatus::Ok => "ok",
            CheckStatus::Warn => "warn",
            CheckStatus::Error => "error",
        }
    }
}

/// One check's result: `{check, status, message, fixable, fixed}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub check: String,
    pub status: CheckStatus,
    pub message: String,
    pub fixable: bool,
    pub fixed: bool,
}

impl Check {
    fn new(check: &str, status: CheckStatus, message: String) -> Check {
        debug_assert!(
            CHECKS.iter().any(|(name, _)| *name == check),
            "{check} is not one of the doctor checks"
        );
        Check {
            check: check.to_string(),
            status,
            message,
            fixable: is_fixable(check),
            fixed: false,
        }
    }
}

/// True when `--fix` can repair the check named `check`.
fn is_fixable(check: &str) -> bool {
    CHECKS
        .iter()
        .find(|(name, _)| *name == check)
        .is_some_and(|(_, fixable)| *fixable)
}

/// The counts over a report's checks: `fixed` is the number of checks the run
/// actually repaired (zero without `--fix`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorSummary {
    pub ok: usize,
    pub warn: usize,
    pub error: usize,
    pub fixed: usize,
}

/// The whole `doctor` result: `{checks: [...], summary: {...}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorReport {
    pub checks: Vec<Check>,
    pub summary: DoctorSummary,
}

/// The inputs of one `doctor` run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoctorOptions {
    /// Repair what section 7 allows. Without it the run is read-only.
    pub fix: bool,
    /// How many days an `in_progress` claim may stand before `stale_claims`
    /// warns.
    pub stale_days: i64,
}

impl Default for DoctorOptions {
    fn default() -> DoctorOptions {
        DoctorOptions {
            fix: false,
            stale_days: DEFAULT_STALE_DAYS,
        }
    }
}

/// Run the offline checks against the store at `store` (the `.rbd` directory).
///
/// `store/config.yaml` gives the prefix and the data branch; the data work
/// tree is `store/data`. Without `opts.fix` the run takes the shared lock and
/// opens the store read-only, so a missing `.relate/` sidecar is reported, not
/// rebuilt. With `opts.fix` it takes the exclusive lock and repairs only what
/// section 7 allows — the ontology when it is missing or older, the git
/// configuration, a broken `.relate/` sidecar and the validation rules for
/// `links`, `graph` and `claims` — appending validation's records to
/// `conflicts.jsonl`. It never commits and never deletes a note file. `now` is
/// the clock `stale_claims` compares against, and `actor` is the actor those
/// records carry.
pub fn doctor(store: &Path, opts: &DoctorOptions, actor: &str, now: &str) -> Result<DoctorReport> {
    let data = store.join("data");
    let config = Config::load(store);

    // One wait deadline bounds the whole command.
    let deadline = LockDeadline::start()?;
    let _guard = if data.is_dir() {
        Some(if opts.fix {
            lock::exclusive(&data, &deadline)?
        } else {
            lock::shared(&data, &deadline)?
        })
    } else {
        None
    };
    if opts.fix && data.is_dir() {
        // `--fix` writes into the data work tree, so it has the refusal every
        // other write path has while a sync merge is unfinished.
        crate::store::refuse_unfinished_merge(&data)?;
    }

    let mut checks: Vec<Check> = vec![
        layout_check(&data, &config),
        ontology_check(&data, opts.fix),
        git_config_check(&data, opts.fix),
        merge_state_check(&data),
        symlinks_check(&data),
    ];

    // The sidecar check and the read-only open are the same act. A missing
    // `.relate/` is reported here and rebuilt only with `--fix`.
    let (sidecar, opened) = sidecar_check(&data, opts.fix, &deadline);
    checks.push(sidecar);

    let prefix = config.as_ref().ok().map(|config| config.prefix.as_str());
    checks.push(notes_check(&data, prefix));

    let had_store = opened.is_some();
    let mut connection = match &opened {
        Some(store) => Some(store.connect()?),
        None => None,
    };
    let mut graph = graph_checks(&mut connection, &data, opts.stale_days, now);
    drop(connection);
    if let Some(store) = opened {
        store.close()?;
    }

    // `--fix` runs the section 4 validation once, for the `links`, `graph`
    // and `claims` fixes, and then runs those checks again.
    if opts.fix && had_store {
        if let Some(prefix) = prefix {
            let validation_due = graph
                .iter()
                .any(|check| is_validation_check(&check.check) && check.status != CheckStatus::Ok);
            if validation_due {
                graph = validation_fix(
                    store,
                    &data,
                    prefix,
                    actor,
                    now,
                    &deadline,
                    opts.stale_days,
                    now,
                    graph,
                )?;
            }
        }
    }
    checks.extend(graph);

    checks.push(locks_check(&data));
    checks.push(conflicts_check(store));

    Ok(build_report(checks))
}

/// The five graph checks against one connection, in report order.
fn graph_checks(
    connection: &mut Option<Connection>,
    data: &Path,
    stale_days: i64,
    now: &str,
) -> Vec<Check> {
    vec![
        connection_check("links", connection, |conn| links_check(conn, data)),
        connection_check("graph", connection, graph_check),
        connection_check("claims", connection, claims_check),
        connection_check("stale_claims", connection, |conn| {
            stale_claims_check(conn, stale_days, now)
        }),
        connection_check("orphans", connection, orphans_check),
    ]
}

/// True for the three checks section 7 repairs through the validation rules.
fn is_validation_check(name: &str) -> bool {
    matches!(name, "links" | "graph" | "claims")
}

/// Run the section 4 validation once in a writable open, append its records to
/// `conflicts.jsonl` like sync does, and re-run the graph checks. A check that
/// was not `ok` before and is `ok` after is marked `fixed`.
#[allow(clippy::too_many_arguments)]
fn validation_fix(
    store: &Path,
    data: &Path,
    prefix: &str,
    actor: &str,
    at: &str,
    deadline: &LockDeadline,
    stale_days: i64,
    now: &str,
    before: Vec<Check>,
) -> Result<Vec<Check>> {
    let records = validate_once(data, prefix, actor, at, deadline)?;
    append_conflicts(store, &records)?;

    let opened = open_store(data, OpenMode::ReadOnly)?;
    let mut connection = Some(opened.connect()?);
    let mut after = graph_checks(&mut connection, data, stale_days, now);
    drop(connection);
    opened.close()?;
    for check in &mut after {
        if !is_validation_check(&check.check) {
            continue;
        }
        let was_ok = before
            .iter()
            .any(|previous| previous.check == check.check && previous.status == CheckStatus::Ok);
        if !was_ok && check.status == CheckStatus::Ok {
            check.fixed = true;
        }
    }
    Ok(after)
}

/// One validation pass in a writable open: the transaction, the explicit
/// checkpoint (so the repaired notes are written in relate's canonical form)
/// and the close. The records come back with `at`/`actor` set and `sync` empty.
///
/// `doctor --fix` holds the exclusive `.rbd/lock`, so this is the only rbd
/// writer; relate's write-write conflict against an outside relate writer
/// still retries the whole attempt like [`crate::store::with_store_write`].
fn validate_once(
    data: &Path,
    prefix: &str,
    actor: &str,
    at: &str,
    deadline: &LockDeadline,
) -> Result<Vec<ConflictRecord>> {
    let mut retries = 0;
    loop {
        match validate_once_attempt(data, prefix, actor, at, deadline) {
            Ok(records) => return Ok(records),
            Err(err)
                if crate::store::is_write_conflict(&err)
                    && retries < crate::store::WRITE_CONFLICT_RETRIES =>
            {
                retries += 1;
                crate::lock::sleep_short_random();
            }
            Err(err) => return Err(err),
        }
    }
}

/// One attempt of [`validate_once`]: writable open, one transaction, the
/// explicit checkpoint and the close.
fn validate_once_attempt(
    data: &Path,
    prefix: &str,
    actor: &str,
    at: &str,
    deadline: &LockDeadline,
) -> Result<Vec<ConflictRecord>> {
    let mut store = open_within(data, OpenMode::Writable, deadline)?;
    let records = {
        let mut conn = store.connect()?;
        conn.begin().map_err(map_relate_error)?;
        match validate_store(&mut conn, data, prefix, actor, at) {
            Ok(records) => {
                if let Err(err) = conn.commit() {
                    let _ = conn.rollback();
                    return Err(map_relate_error(err));
                }
                records
            }
            Err(err) => {
                let _ = conn.rollback();
                return Err(err);
            }
        }
    };
    store.checkpoint_explicit()?;
    store.close()?;
    Ok(records)
}

/// Run one graph check against the open connection, or report that it did not
/// run when the store did not open.
fn connection_check(
    name: &str,
    connection: &mut Option<Connection>,
    check: impl FnOnce(&mut Connection) -> Result<Check>,
) -> Check {
    let Some(conn) = connection.as_mut() else {
        return Check::new(
            name,
            CheckStatus::Error,
            "not checked: the store did not open".to_string(),
        );
    };
    match check(conn) {
        Ok(result) => result,
        Err(err) => Check::new(
            name,
            CheckStatus::Error,
            format!("cannot check {name}: {}", err.message()),
        ),
    }
}

/// The summary over the checks, in report order.
fn build_report(checks: Vec<Check>) -> DoctorReport {
    let count = |status: CheckStatus| checks.iter().filter(|check| check.status == status).count();
    let fixed = checks.iter().filter(|check| check.fixed).count();
    DoctorReport {
        summary: DoctorSummary {
            ok: count(CheckStatus::Ok),
            warn: count(CheckStatus::Warn),
            error: count(CheckStatus::Error),
            fixed,
        },
        checks,
    }
}

/// `layout`: `config.yaml` parses, the lock file is in place and `data/` is a
/// git work tree on the configured branch.
fn layout_check(data: &Path, config: &Result<Config>) -> Check {
    let mut problems: Vec<String> = Vec::new();
    let mut branch = None;
    match config {
        Err(err) => problems.push(err.message().to_string()),
        Ok(config) => {
            let lock = lock::lock_path(data);
            if !lock.is_file() {
                problems.push(format!("no lock file at {}", lock.display()));
            }
            if git_stdout_allow_failure(data, &["rev-parse", "--is-inside-work-tree"]).as_deref()
                != Some("true")
            {
                problems.push(format!("{} is not a git work tree", data.display()));
            } else {
                match git_stdout_allow_failure(data, &["symbolic-ref", "--short", "HEAD"]) {
                    Some(current) if current == config.branch => branch = Some(current),
                    Some(current) => problems.push(format!(
                        "{} is on branch {current}, {CONFIG_FILE} names {}",
                        data.display(),
                        config.branch
                    )),
                    None => problems.push(format!(
                        "{} is not on the configured branch {}",
                        data.display(),
                        config.branch
                    )),
                }
            }
        }
    }
    if problems.is_empty() {
        let branch = branch.unwrap_or_default();
        Check::new(
            "layout",
            CheckStatus::Ok,
            format!("{CONFIG_FILE}, the lock file and data/ on branch {branch} are in place"),
        )
    } else {
        Check::new("layout", CheckStatus::Error, problems.join("; "))
    }
}

/// `ontology`: `ontology.yaml` is present and its `# rbd-ontology: <n>` header
/// is this binary's version. `--fix` writes the current file when it is
/// missing, has no header or is older; a newer file is never written (it
/// belongs to a newer rbd: "upgrade rbd").
fn ontology_check(data: &Path, fix: bool) -> Check {
    let path = data.join(ONTOLOGY_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if fix {
                return write_ontology(&path, "was missing");
            }
            return Check::new(
                "ontology",
                CheckStatus::Error,
                format!("{ONTOLOGY_FILE} is missing; run `rbd doctor --fix`"),
            );
        }
        Err(err) => {
            return Check::new(
                "ontology",
                CheckStatus::Error,
                format!("cannot read {ONTOLOGY_FILE}: {err}"),
            );
        }
    };
    match parse_ontology_version(&text) {
        Some(version) if version == ONTOLOGY_VERSION => Check::new(
            "ontology",
            CheckStatus::Ok,
            format!("{ONTOLOGY_FILE} is version {version}"),
        ),
        Some(version) if version > ONTOLOGY_VERSION => Check::new(
            "ontology",
            CheckStatus::Error,
            format!(
                "{ONTOLOGY_FILE} is version {version}, newer than this build's {ONTOLOGY_VERSION}: upgrade rbd"
            ),
        ),
        Some(version) => {
            if fix {
                write_ontology(&path, &format!("was version {version}"))
            } else {
                Check::new(
                    "ontology",
                    CheckStatus::Error,
                    format!(
                        "{ONTOLOGY_FILE} is version {version}, older than this build's {ONTOLOGY_VERSION}; run `rbd doctor --fix`"
                    ),
                )
            }
        }
        None => {
            if fix {
                write_ontology(&path, "had no `# rbd-ontology: <n>` header")
            } else {
                Check::new(
                    "ontology",
                    CheckStatus::Error,
                    format!(
                        "{ONTOLOGY_FILE} has no `# rbd-ontology: <n>` header; run `rbd doctor --fix`"
                    ),
                )
            }
        }
    }
}

/// Write the canonical ontology file and report the check as fixed.
fn write_ontology(path: &Path, what: &str) -> Check {
    match std::fs::write(path, DATA_ONTOLOGY) {
        Ok(()) => {
            let mut check = Check::new(
                "ontology",
                CheckStatus::Ok,
                format!(
                    "{ONTOLOGY_FILE} {what}; written at version {ONTOLOGY_VERSION} by `doctor --fix`"
                ),
            );
            check.fixed = true;
            check
        }
        Err(err) => Check::new(
            "ontology",
            CheckStatus::Error,
            format!("cannot write {ONTOLOGY_FILE} at {}: {err}", path.display()),
        ),
    }
}

/// The `<n>` of the first line `# rbd-ontology: <n>`, `None` when the first
/// line is not that header.
fn parse_ontology_version(text: &str) -> Option<u32> {
    text.lines()
        .next()?
        .strip_prefix("# rbd-ontology:")?
        .trim()
        .parse::<u32>()
        .ok()
}

/// `git_config`: the merge driver points at this executable, `.gitattributes`
/// and `.gitignore` are the canonical files and `core.autocrlf` is false.
/// `--fix` re-asserts all four.
fn git_config_check(data: &Path, fix: bool) -> Check {
    let problems = git_config_problems(data);
    if problems.is_empty() {
        return Check::new(
            "git_config",
            CheckStatus::Ok,
            "the merge driver, .gitattributes, .gitignore and core.autocrlf are canonical"
                .to_string(),
        );
    }
    if !fix {
        return Check::new("git_config", CheckStatus::Error, problems.join("; "));
    }
    if let Err(err) = reassert_git_config(data) {
        return Check::new(
            "git_config",
            CheckStatus::Error,
            format!("cannot re-assert the git configuration: {}", err.message()),
        );
    }
    let remaining = git_config_problems(data);
    if remaining.is_empty() {
        let mut check = Check::new(
            "git_config",
            CheckStatus::Ok,
            "the merge driver, .gitattributes, .gitignore and core.autocrlf were re-asserted"
                .to_string(),
        );
        check.fixed = true;
        check
    } else {
        Check::new("git_config", CheckStatus::Error, remaining.join("; "))
    }
}

/// Every way the data repository's git configuration departs from the vault's.
fn git_config_problems(data: &Path) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    let want = merge_driver_command();
    match git_stdout_allow_failure(data, &["config", "--get", "merge.rbd.driver"]) {
        Some(got) if got == want => {}
        Some(got) => problems.push(format!("merge.rbd.driver is {got:?}, expected {want:?}")),
        None => problems.push(format!("merge.rbd.driver is not set; expected {want:?}")),
    }
    match git_stdout_allow_failure(data, &["config", "--get", "core.autocrlf"]) {
        Some(value) if value == "false" => {}
        Some(value) => problems.push(format!("core.autocrlf is {value:?}, expected false")),
        None => problems.push("core.autocrlf is not set, expected false".to_string()),
    }
    compare_vault_file(data, ".gitattributes", DATA_GITATTRIBUTES, &mut problems);
    compare_vault_file(data, ".gitignore", DATA_GITIGNORE, &mut problems);
    problems
}

/// Re-assert the merge driver, `core.autocrlf=false` and both canonical vault
/// files in the data repository.
fn reassert_git_config(data: &Path) -> Result<()> {
    register_merge_driver(data)?;
    write_vault_file(data, ".gitattributes", DATA_GITATTRIBUTES)?;
    write_vault_file(data, ".gitignore", DATA_GITIGNORE)?;
    Ok(())
}

/// Write one canonical vault file into the data work tree.
fn write_vault_file(data: &Path, name: &str, content: &str) -> Result<()> {
    let path = data.join(name);
    std::fs::write(&path, content)
        .map_err(|err| Error::Unexpected(format!("cannot write {}: {err}", path.display())))
}

/// Compare one vault file with its canonical text, recording a problem when it
/// is missing or differs.
fn compare_vault_file(data: &Path, name: &str, want: &str, problems: &mut Vec<String>) {
    match std::fs::read_to_string(data.join(name)) {
        Ok(text) if text == want => {}
        Ok(_) => problems.push(format!("{name} is not the canonical file")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            problems.push(format!("{name} is missing"));
        }
        Err(err) => problems.push(format!("cannot read {name}: {err}")),
    }
}

/// The `sidecar` check and, when the store opens, its read-only handle.
///
/// Without `fix` a missing or unreadable `.relate/` is reported and never
/// rebuilt. With `fix` the cache is deleted and rebuilt from the notes by a
/// writable open (`.relate/` holds no note file).
fn sidecar_check(data: &Path, fix: bool, deadline: &LockDeadline) -> (Check, Option<Store>) {
    let missing = !data.join(".relate").is_dir();
    if !fix {
        if missing {
            return (
                Check::new(
                    "sidecar",
                    CheckStatus::Error,
                    format!(
                        "the .relate sidecar at {} is missing; run `rbd doctor --fix`",
                        data.display()
                    ),
                ),
                None,
            );
        }
        return open_read_only_check(data);
    }
    if !missing {
        match open_store(data, OpenMode::ReadOnly) {
            Ok(store) => {
                return (
                    Check::new(
                        "sidecar",
                        CheckStatus::Ok,
                        "the .relate sidecar is present and the store opens read-only".to_string(),
                    ),
                    Some(store),
                );
            }
            // A store some other process holds open is not a broken sidecar:
            // never delete `.relate/` under it.
            Err(Error::Busy(message)) => {
                return (
                    Check::new(
                        "sidecar",
                        CheckStatus::Error,
                        format!(
                            "the store at {} is locked by something outside rbd: {message}",
                            data.display()
                        ),
                    ),
                    None,
                );
            }
            Err(_) => {}
        }
    }
    if let Err(err) = rebuild_sidecar(data, deadline) {
        return (
            Check::new(
                "sidecar",
                CheckStatus::Error,
                format!(
                    "cannot rebuild the .relate sidecar at {}: {}",
                    data.display(),
                    err.message()
                ),
            ),
            None,
        );
    }
    let (mut check, store) = open_read_only_check(data);
    if store.is_some() && check.status == CheckStatus::Ok {
        check.message = format!(
            "the .relate sidecar at {} was rebuilt from the notes by `doctor --fix`",
            data.display()
        );
        check.fixed = true;
    }
    (check, store)
}

/// The `sidecar` check over a read-only open of the store.
fn open_read_only_check(data: &Path) -> (Check, Option<Store>) {
    match open_store(data, OpenMode::ReadOnly) {
        Ok(store) => (
            Check::new(
                "sidecar",
                CheckStatus::Ok,
                "the .relate sidecar is present and the store opens read-only".to_string(),
            ),
            Some(store),
        ),
        Err(err) => (
            Check::new(
                "sidecar",
                CheckStatus::Error,
                format!(
                    "the store at {} does not open read-only: {}",
                    data.display(),
                    err.message()
                ),
            ),
            None,
        ),
    }
}

/// Delete the relate cache (`.relate/`) and rebuild it from the notes by a
/// writable open; no note file is touched.
fn rebuild_sidecar(data: &Path, deadline: &LockDeadline) -> Result<()> {
    let sidecar = data.join(".relate");
    if sidecar.is_dir() {
        std::fs::remove_dir_all(&sidecar).map_err(|err| {
            Error::Unexpected(format!("cannot remove {}: {err}", sidecar.display()))
        })?;
    }
    let store = open_within(data, OpenMode::Writable, deadline)?;
    store.close()?;
    Ok(())
}

/// `merge_state`: no sync merge is unfinished.
fn merge_state_check(data: &Path) -> Check {
    if data.join(".git").join("MERGE_HEAD").exists() {
        Check::new(
            "merge_state",
            CheckStatus::Error,
            "a sync merge is unfinished; run `rbd sync`".to_string(),
        )
    } else {
        Check::new(
            "merge_state",
            CheckStatus::Ok,
            "no merge is in progress".to_string(),
        )
    }
}

/// `symlinks`: no tracked note path is a symbolic link.
fn symlinks_check(data: &Path) -> Check {
    match first_tracked_symlink(data) {
        Ok(None) => Check::new(
            "symlinks",
            CheckStatus::Ok,
            "no tracked note path is a symbolic link".to_string(),
        ),
        Ok(Some(path)) => Check::new(
            "symlinks",
            CheckStatus::Error,
            format!(
                "{path} is tracked as a symbolic link; the data branch carries regular files only"
            ),
        ),
        Err(err) => Check::new(
            "symlinks",
            CheckStatus::Error,
            format!("cannot list the tracked paths: {}", err.message()),
        ),
    }
}

/// `notes`: every note parses, every id matches its label shape and no two
/// names collide case-insensitively in a label directory. The check reads the
/// work tree only; it needs no connection, so it runs even when the store does
/// not open.
fn notes_check(data: &Path, prefix: Option<&str>) -> Check {
    let mut problems: Vec<String> = Vec::new();
    let mut parsed = 0usize;
    let mut seen = 0usize;
    for label in NOTE_LABELS {
        let directory = data.join(label);
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                problems.push(format!("cannot read {}: {err}", directory.display()));
                continue;
            }
        };
        let mut files: Vec<String> = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                problems.push(format!("cannot list {}", directory.display()));
                continue;
            };
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if GENERATED_VIEWS.contains(&file_name.as_str())
                || !directory.join(&file_name).is_file()
            {
                continue;
            }
            if file_name.ends_with(".md") {
                files.push(file_name);
            }
        }
        files.sort();
        let mut by_lowercase: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for file_name in &files {
            by_lowercase
                .entry(file_name.to_lowercase())
                .or_default()
                .push(file_name.clone());
        }
        for group in by_lowercase.values() {
            if group.len() > 1 {
                problems.push(format!(
                    "case-only collision in {label}: {}",
                    group.join(", ")
                ));
            }
        }
        for file_name in &files {
            seen += 1;
            let name = &file_name[..file_name.len() - ".md".len()];
            if let Some(prefix) = prefix {
                if let Some(reason) = label_shape_reason(label, name, prefix) {
                    problems.push(format!("bad id {label}/{file_name}: {reason}"));
                }
            }
            let rel = format!("{label}/{file_name}");
            match read_note(&directory.join(file_name), Path::new(&rel)) {
                Ok(_) => parsed += 1,
                Err(err) => problems.push(format!("unparseable note {rel}: {}", err.message())),
            }
        }
    }
    if problems.is_empty() {
        Check::new(
            "notes",
            CheckStatus::Ok,
            format!("{parsed} of {seen} note(s) parse; ids and case are clean"),
        )
    } else {
        Check::new("notes", CheckStatus::Error, problems.join("; "))
    }
}

/// `links`: no stub node (a node with no note file), no edge whose target is a
/// stub, and no edge from a durable node to a `Wisp`.
fn links_check(conn: &mut Connection, data: &Path) -> Result<Check> {
    let mut stubs: Vec<String> = Vec::new();
    for label in NOTE_LABELS {
        for name in node_names(conn, label)? {
            if !has_note(data, label, &name) {
                stubs.push(format!("{label}/{name}"));
            }
        }
    }
    stubs.sort();

    let mut dangling: Vec<String> = Vec::new();
    for label in NOTE_LABELS {
        let rows = run(
            conn,
            &format!("MATCH (a)-[r]->(b:{label}) RETURN a.name, type(r), b.name"),
            BTreeMap::new(),
        )?;
        for row in &rows.rows {
            let Some(target) = row.get(2).and_then(opt_str) else {
                continue;
            };
            if has_note(data, label, &target) {
                continue;
            }
            let from = row.first().and_then(opt_str).unwrap_or_default();
            let type_ = row.get(1).and_then(opt_str).unwrap_or_default();
            dangling.push(format!("{from} -[{type_}]-> {label}/{target}"));
        }
    }
    dangling.sort();
    dangling.dedup();

    let mut wisp_edges: Vec<String> = Vec::new();
    for label in DURABLE_LABELS {
        let rows = run(
            conn,
            &format!("MATCH (a:{label})-[r]->(b:Wisp) RETURN a.name, type(r), b.name"),
            BTreeMap::new(),
        )?;
        for row in &rows.rows {
            let from = row.first().and_then(opt_str).unwrap_or_default();
            let type_ = row.get(1).and_then(opt_str).unwrap_or_default();
            let to = row.get(2).and_then(opt_str).unwrap_or_default();
            wisp_edges.push(format!("{label}/{from} -[{type_}]-> Wisp/{to}"));
        }
    }
    wisp_edges.sort();
    wisp_edges.dedup();

    if stubs.is_empty() && dangling.is_empty() && wisp_edges.is_empty() {
        return Ok(Check::new(
            "links",
            CheckStatus::Ok,
            "no stubs, dangling targets or durable-to-wisp edges".to_string(),
        ));
    }
    let mut parts: Vec<String> = Vec::new();
    if !stubs.is_empty() {
        parts.push(format!("{} stub node(s): {}", stubs.len(), listed(&stubs)));
    }
    if !dangling.is_empty() {
        parts.push(format!(
            "{} dangling target(s): {}",
            dangling.len(),
            listed(&dangling)
        ));
    }
    if !wisp_edges.is_empty() {
        parts.push(format!(
            "{} durable-to-wisp edge(s): {}",
            wisp_edges.len(),
            listed(&wisp_edges)
        ));
    }
    Ok(Check::new("links", CheckStatus::Error, parts.join("; ")))
}

/// `graph`: no cycle over `BLOCKS`, `WAITS_FOR` and `PARENT_OF`, and no issue
/// with two parents.
fn graph_check(conn: &mut Connection) -> Result<Check> {
    let cycles = find_cycles(&precedence_edges(conn)?);
    let two_parents = find_two_parents(&parent_edges(conn)?);
    if cycles.is_empty() && two_parents.is_empty() {
        return Ok(Check::new(
            "graph",
            CheckStatus::Ok,
            "no cycle over BLOCKS, WAITS_FOR and PARENT_OF and no issue has two parents"
                .to_string(),
        ));
    }
    let mut parts: Vec<String> = Vec::new();
    if !cycles.is_empty() {
        let shown: Vec<String> = cycles
            .iter()
            .map(|cycle| dependency_cycle_message(cycle))
            .collect();
        parts.push(format!("{} cycle(s): {}", cycles.len(), listed(&shown)));
    }
    if !two_parents.is_empty() {
        let shown: Vec<String> = two_parents
            .iter()
            .map(|(child, parents)| format!("{child} (parents: {})", parents.join(", ")))
            .collect();
        parts.push(format!(
            "{} issue(s) with two parents: {}",
            two_parents.len(),
            listed(&shown)
        ));
    }
    Ok(Check::new("graph", CheckStatus::Error, parts.join("; ")))
}

/// `claims`: the claim fields agree with the status (the normalisation rule:
/// `claimed_by` with status `open`, `in_progress` with no claim).
fn claims_check(conn: &mut Connection) -> Result<Check> {
    let mut problems: Vec<String> = Vec::new();
    for label in CLAIM_LABELS {
        let rows = run(
            conn,
            &format!("MATCH (n:{label}) RETURN n.name, n.status, n.claimed_by"),
            BTreeMap::new(),
        )?;
        for row in &rows.rows {
            let Some(id) = row.first().and_then(opt_str) else {
                continue;
            };
            let status = row.get(1).and_then(opt_str).unwrap_or_default();
            let claimed = row.get(2).and_then(opt_str).is_some();
            match (status.as_str(), claimed) {
                ("open", true) => problems.push(format!("{id} is open but carries a claim")),
                ("in_progress", false) => {
                    problems.push(format!("{id} is in_progress with no claim"))
                }
                _ => {}
            }
        }
    }
    problems.sort();
    if problems.is_empty() {
        Ok(Check::new(
            "claims",
            CheckStatus::Ok,
            "claim fields and status agree".to_string(),
        ))
    } else {
        Ok(Check::new(
            "claims",
            CheckStatus::Error,
            format!(
                "{} inconsistent claim(s): {}",
                problems.len(),
                listed(&problems)
            ),
        ))
    }
}

/// `stale_claims`: `in_progress` issues claimed more than `stale_days` before
/// `now` are a warning only (the owner decides what to do with them).
fn stale_claims_check(conn: &mut Connection, stale_days: i64, now: &str) -> Result<Check> {
    let Some(now_ms) = parse_rfc3339_millis(now) else {
        return Ok(Check::new(
            "stale_claims",
            CheckStatus::Error,
            format!("the check clock {now:?} is not an RFC 3339 millisecond timestamp"),
        ));
    };
    let threshold = i128::from(stale_days) * 86_400_000;
    let rows = run(
        conn,
        "MATCH (i:Issue) WHERE i.status = 'in_progress' RETURN i.name, i.claimed_at",
        BTreeMap::new(),
    )?;
    let mut stale: Vec<String> = Vec::new();
    for row in &rows.rows {
        let Some(id) = row.first().and_then(opt_str) else {
            continue;
        };
        let Some(claimed_at) = row.get(1).and_then(opt_str) else {
            continue;
        };
        let Some(claimed_ms) = parse_rfc3339_millis(&claimed_at) else {
            continue;
        };
        let age = now_ms as i128 - claimed_ms as i128;
        if age > threshold {
            stale.push(id);
        }
    }
    stale.sort();
    if stale.is_empty() {
        Ok(Check::new(
            "stale_claims",
            CheckStatus::Ok,
            format!("no in-progress claim is older than {stale_days} day(s)"),
        ))
    } else {
        Ok(Check::new(
            "stale_claims",
            CheckStatus::Warn,
            format!(
                "{} in-progress claim(s) older than {stale_days} day(s): {}",
                stale.len(),
                listed(&stale)
            ),
        ))
    }
}

/// `orphans`: a `Comment` with no `ON` edge, a `Gate` with no `GATES` edge.
fn orphans_check(conn: &mut Connection) -> Result<Check> {
    let comments = without_edge(conn, "Comment", "ON")?;
    let gates = without_edge(conn, "Gate", "GATES")?;
    if comments.is_empty() && gates.is_empty() {
        return Ok(Check::new(
            "orphans",
            CheckStatus::Ok,
            "no orphan comment or gate".to_string(),
        ));
    }
    let mut problems: Vec<String> = Vec::new();
    for id in &comments {
        problems.push(format!("Comment/{id} (no ON edge)"));
    }
    for id in &gates {
        problems.push(format!("Gate/{id} (no GATES edge)"));
    }
    Ok(Check::new(
        "orphans",
        CheckStatus::Warn,
        format!("{} orphan(s): {}", problems.len(), listed(&problems)),
    ))
}

/// `locks`: relate's `.relate.lock` and `.relate.writer` are its normal state
/// beside a healthy sidecar; they are leftovers only beside a missing `.relate/`.
fn locks_check(data: &Path) -> Check {
    let present: Vec<&str> = [".relate.lock", ".relate.writer"]
        .into_iter()
        .filter(|name| data.join(name).exists())
        .collect();
    if present.is_empty() || data.join(".relate").is_dir() {
        return Check::new(
            "locks",
            CheckStatus::Ok,
            "no leftover relate lock files".to_string(),
        );
    }
    Check::new(
        "locks",
        CheckStatus::Warn,
        format!(
            "leftover relate lock file(s) beside a missing .relate sidecar: {} (harmless)",
            present.join(", ")
        ),
    )
}

/// `conflicts`: the unreviewed entries in `conflicts.jsonl`, counted by kind.
fn conflicts_check(store: &Path) -> Check {
    match read_conflicts(store) {
        Ok(records) if records.is_empty() => Check::new(
            "conflicts",
            CheckStatus::Ok,
            "no unreviewed conflict records".to_string(),
        ),
        Ok(records) => {
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for record in &records {
                *counts.entry(record.kind.clone()).or_default() += 1;
            }
            let kinds: Vec<String> = counts
                .iter()
                .map(|(kind, count)| format!("{kind} {count}"))
                .collect();
            Check::new(
                "conflicts",
                CheckStatus::Warn,
                format!(
                    "{} unreviewed conflict record(s): {}",
                    records.len(),
                    kinds.join(", ")
                ),
            )
        }
        Err(err) => Check::new(
            "conflicts",
            CheckStatus::Warn,
            format!("cannot read conflicts.jsonl: {}", err.message()),
        ),
    }
}

/// Every record in the store's `conflicts.jsonl`, oldest first. A record file
/// with a damaged line is an error (`read_conflicts` is strict), never a
/// silently skipped entry. Reads take the shared lock like every other read.
pub fn doctor_conflicts(store: &Path) -> Result<Vec<ConflictRecord>> {
    let data = store.join("data");
    let _guard = if data.is_dir() {
        Some(lock::lock_shared(&data)?)
    } else {
        None
    };
    read_conflicts(store)
}

/// Truncate the store's `conflicts.jsonl`, returning how many non-empty lines
/// it held. The count does not parse the lines: a damaged record file is still
/// cleared (the `conflicts` check warns about it) rather than failing the
/// command. The file is left in place, empty.
pub fn clear_conflicts(store: &Path) -> Result<usize> {
    let data = store.join("data");
    let _guard = if data.is_dir() {
        Some(lock::lock_exclusive(&data)?)
    } else {
        None
    };
    let path = conflicts_path(store);
    let count = match std::fs::read_to_string(&path) {
        Ok(text) => text.lines().filter(|line| !line.trim().is_empty()).count(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => 0,
        Err(err) => {
            return Err(Error::Unexpected(format!(
                "cannot read {}: {err}",
                path.display()
            )))
        }
    };
    std::fs::write(&path, "")
        .map_err(|err| Error::Unexpected(format!("cannot truncate {}: {err}", path.display())))?;
    Ok(count)
}

/// The nodes of one label that have no outgoing edge of `edge` to any node.
fn without_edge(conn: &mut Connection, label: &str, edge: &str) -> Result<Vec<String>> {
    let all = node_names(conn, label)?;
    let linked: BTreeSet<String> = run(
        conn,
        &format!("MATCH (n:{label})-[:{edge}]->(t) RETURN n.name"),
        BTreeMap::new(),
    )?
    .rows
    .iter()
    .filter_map(|row| row.first().and_then(opt_str))
    .collect();
    Ok(all
        .into_iter()
        .filter(|name| !linked.contains(name))
        .collect())
}

/// Every node name of one label, sorted.
fn node_names(conn: &mut Connection, label: &str) -> Result<Vec<String>> {
    let rows = run(
        conn,
        &format!("MATCH (n:{label}) RETURN n.name"),
        BTreeMap::new(),
    )?;
    let mut names: Vec<String> = rows
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(opt_str))
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// True when `<data>/<label>/<name>.md` is a file.
fn has_note(data: &Path, label: &str, name: &str) -> bool {
    data.join(label).join(format!("{name}.md")).is_file()
}

/// The first few items of a finding list, with a `+N more` tail.
fn listed(items: &[String]) -> String {
    const SHOWN: usize = 3;
    if items.len() <= SHOWN {
        items.join(", ")
    } else {
        format!(
            "{}, +{} more",
            items[..SHOWN].join(", "),
            items.len() - SHOWN
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn the_check_table_is_the_order_and_fixability_of_section_7() {
        let names: Vec<&str> = CHECKS.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            vec![
                "layout",
                "ontology",
                "git_config",
                "merge_state",
                "symlinks",
                "sidecar",
                "notes",
                "links",
                "graph",
                "claims",
                "stale_claims",
                "orphans",
                "locks",
                "conflicts",
            ]
        );
        for (name, fixable) in CHECKS {
            assert_eq!(is_fixable(name), fixable, "{name}");
        }
    }

    #[test]
    fn the_ontology_header_is_read_from_the_first_line_only() {
        assert_eq!(parse_ontology_version("# rbd-ontology: 1\n"), Some(1));
        assert_eq!(parse_ontology_version("# rbd-ontology: 12"), Some(12));
        assert_eq!(
            parse_ontology_version("schema: x\n# rbd-ontology: 1\n"),
            None
        );
        assert_eq!(parse_ontology_version("# rbd-ontology: one\n"), None);
    }

    #[test]
    fn the_summary_counts_every_check_and_the_fixed_ones() {
        let checks = vec![
            Check::new("layout", CheckStatus::Ok, "fine".to_string()),
            Check::new("ontology", CheckStatus::Warn, "old".to_string()),
            Check {
                fixed: true,
                ..Check::new("git_config", CheckStatus::Ok, "repaired".to_string())
            },
            Check::new("sidecar", CheckStatus::Error, "missing".to_string()),
        ];
        assert_eq!(
            build_report(checks).summary,
            DoctorSummary {
                ok: 2,
                warn: 1,
                error: 1,
                fixed: 1,
            }
        );
    }

    #[test]
    fn findings_are_shortened_with_a_more_tail() {
        assert_eq!(listed(&[]), "");
        assert_eq!(listed(&["a".to_string(), "b".to_string()]), "a, b");
        let many: Vec<String> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(listed(&many), "a, b, c, +2 more");
    }

    static NEXT_STORE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    #[test]
    fn a_store_without_config_reports_a_layout_error() {
        // Store resolution requires config.yaml, so only a direct doctor call
        // can see a store directory without one.
        let root = std::env::temp_dir().join(format!(
            "rbd-doctor-unit-{}-{}",
            std::process::id(),
            NEXT_STORE.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).expect("create the store dir");
        let report = doctor(
            &root,
            &DoctorOptions::default(),
            "ada",
            "2026-01-01T00:00:00.000Z",
        )
        .expect("doctor runs");
        let layout = report
            .checks
            .iter()
            .find(|check| check.check == "layout")
            .expect("the layout check");
        assert_eq!(layout.status, CheckStatus::Error, "{layout:?}");
        assert!(
            layout.message.contains("config.yaml"),
            "{:?}",
            layout.message
        );
        let names: Vec<&str> = report
            .checks
            .iter()
            .map(|check| check.check.as_str())
            .collect();
        let expected: Vec<&str> = CHECKS.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, expected);
        let _ = std::fs::remove_dir_all(&root);
    }
}
