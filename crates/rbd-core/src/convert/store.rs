use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use relate::Connection;

use crate::body::escape_body_text;
use crate::error::{Error, Result};
use crate::issues::{list_of_strings, opt_str, run, text, texts};
use crate::lock::{exclusive, sleep_short_random, LockDeadline};
use crate::store::{
    is_write_conflict, map_relate_error, open_within, refuse_unfinished_merge, OpenMode,
    WRITE_CONFLICT_RETRIES,
};

use super::edges::{ExistingGate, PlannedEdge, StoreState};
use super::gates::PlannedGate;
use super::plan::{plan, ConversionOutcome, Plan, PlannedComment, PlannedNote};
use super::reader::{parse_export, Record};

// --- store and process layer ------------------------------------------------

/// Where the bd export comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvertInput {
    /// Run `bd export --all --include-memories` in this directory.
    Bd {
        /// The working directory the bd command runs in.
        dir: PathBuf,
    },
    /// Read a saved export from this file.
    File(PathBuf),
    /// Read a saved export from standard input.
    Stdin,
}

/// One `rbd convert-from-bd` request: the store, its prefix, the input, the
/// two switches and the actor validation records carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertRequest {
    /// The store's data directory (relate's markdown vault).
    pub data: PathBuf,
    /// The store's issue id prefix, which decides which bd ids are valid.
    pub prefix: String,
    /// Where the export is read from.
    pub input: ConvertInput,
    /// Plan under a shared lock and write nothing.
    pub dry_run: bool,
    /// Drop problem records and their dependents instead of blocking.
    pub skip_invalid: bool,
    /// The actor validation records carry.
    pub actor: String,
}

// The `cfg(test)` atomicity seam: when set, `write_plan` fails after the
// issue and wisp writes with this message, so a test can prove the whole
// transaction rolls back.
#[cfg(test)]
thread_local! {
    static FAIL_AFTER_ISSUES: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

/// Set the `cfg(test)` atomicity seam for the current thread (`None` clears
/// it). Compile-time only: never an environment variable.
#[cfg(test)]
pub(crate) fn fail_after_issues(message: Option<&'static str>) {
    FAIL_AFTER_ISSUES.with(|cell| cell.set(message));
}

/// The program name `bd` is run by: `bd.exe` on Windows, `bd` elsewhere.
pub fn bd_program() -> &'static str {
    if cfg!(windows) {
        "bd.exe"
    } else {
        "bd"
    }
}

/// Run `bd export --all --include-memories` in `dir` and return its stdout.
///
/// This is the only bd command rbd ever runs (bd is read-only). A missing
/// `dir` is exit 3; a missing bd program is exit 2 with the documented hint;
/// a non-zero exit is exit 1 with the stderr text in `error.details`.
pub fn run_bd_export(dir: &Path) -> Result<String> {
    run_bd_export_with(dir, bd_program())
}

/// The body of [`run_bd_export`] with the program name as a parameter, so a
/// test can point it at a fake script.
fn run_bd_export_with(dir: &Path, program: &str) -> Result<String> {
    if !dir.is_dir() {
        return Err(Error::NotFound(format!(
            "bd directory {} not found",
            dir.display()
        )));
    }
    let output = match Command::new(program)
        .args(["export", "--all", "--include-memories"])
        .current_dir(dir)
        .output()
    {
        Ok(output) => output,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::Usage(
                "bd not found on PATH; pass --from <export.jsonl>".to_string(),
            ));
        }
        Err(err) => {
            return Err(Error::Unexpected(format!("cannot run {program}: {err}")));
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(
            Error::Unexpected(format!("{program} export failed: {}", output.status))
                .with_details(serde_json::json!({ "stderr": stderr })),
        );
    }
    decode(&output.stdout)
}

/// Decode export bytes as UTF-8, stripping one leading BOM. Invalid UTF-8 is
/// exit 6.
fn decode(bytes: &[u8]) -> Result<String> {
    let text = String::from_utf8(bytes.to_vec())
        .map_err(|err| Error::Validation(format!("the bd export is not valid UTF-8: {err}")))?;
    Ok(match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => text,
    })
}

/// Read the export text and its source kind: `bd_export` when bd was run,
/// `file` for a saved export (stdin included).
///
/// A missing `--from` file is exit 3; any other read error is exit 1 with the
/// path and OS error in `error.details`.
pub fn read_input(input: &ConvertInput) -> Result<(String, &'static str)> {
    match input {
        ConvertInput::Bd { dir } => Ok((run_bd_export(dir)?, "bd_export")),
        ConvertInput::File(path) => {
            let bytes = std::fs::read(path).map_err(|err| match err.kind() {
                // Only a file that is really gone is exit 3. Windows reports a
                // directory read as NotFound too, so check that the path does
                // not exist: a directory, or any other existing path that
                // cannot be read, is exit 1 with path and OS error in details.
                std::io::ErrorKind::NotFound if !path.exists() => {
                    Error::NotFound(format!("{} not found", path.display()))
                }
                _ => Error::Unexpected(format!("cannot read {}: {err}", path.display()))
                    .with_details(serde_json::json!({
                        "path": path.display().to_string(),
                        "os_error": err.to_string(),
                    })),
            })?;
            Ok((decode(&bytes)?, "file"))
        }
        ConvertInput::Stdin => Ok((read_export_stream(std::io::stdin())?, "file")),
    }
}

/// Read an export's bytes from a stream (stdin) and decode them as UTF-8,
/// stripping one leading BOM.
fn read_export_stream<R: Read>(mut reader: R) -> Result<String> {
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|err| Error::Unexpected(format!("cannot read the export: {err}")))?;
    decode(&bytes)
}

/// Read the store state the plan needs: existing note names, the wisp and
/// Issue `bd-id:` labels, each gate's issue and reason, the memories, the
/// Issue-to-Issue edges, the existing `PARENT_OF` parents and the blocking
/// precedence pairs.
fn read_state(conn: &mut Connection) -> Result<StoreState> {
    let mut state = StoreState {
        issue_ids: crate::validate::node_names(conn, "Issue")?
            .into_iter()
            .collect(),
        comment_ids: crate::validate::node_names(conn, "Comment")?
            .into_iter()
            .collect(),
        ..StoreState::default()
    };

    let wisps = run(
        conn,
        "MATCH (w:Wisp) RETURN w.name, w.labels ORDER BY w.name",
        BTreeMap::new(),
    )?;
    for row in &wisps.rows {
        let Some(name) = row.first().and_then(opt_str) else {
            continue;
        };
        for label in row.get(1).map(list_of_strings).unwrap_or_default() {
            if label.starts_with("bd-id:") {
                // Ordered by note name and first-one-wins, so a label two
                // wisps carry resolves to the same note every run.
                state.wisp_bd_ids.entry(label).or_insert(name.clone());
            }
        }
        state.wisp_ids.insert(name);
    }

    let issues = run(
        conn,
        "MATCH (i:Issue) RETURN i.name, i.labels ORDER BY i.name",
        BTreeMap::new(),
    )?;
    for row in &issues.rows {
        let Some(name) = row.first().and_then(opt_str) else {
            continue;
        };
        for label in row.get(1).map(list_of_strings).unwrap_or_default() {
            if label.starts_with("bd-id:") {
                // Ordered by note name and first-one-wins, as for wisps: a
                // repeated `bd-id:` label always maps to the same note.
                state.issue_bd_ids.entry(label).or_insert(name.clone());
            }
        }
    }

    let gates = run(
        conn,
        "MATCH (g:Gate) OPTIONAL MATCH (g)-[:GATES]->(i:Issue) \
         RETURN g.name, i.name, g.reason",
        BTreeMap::new(),
    )?;
    for row in &gates.rows {
        let Some(name) = row.first().and_then(opt_str) else {
            continue;
        };
        state.gate_ids.insert(
            name,
            ExistingGate {
                issue: row.get(1).and_then(opt_str).unwrap_or_default(),
                reason: row.get(2).and_then(opt_str),
            },
        );
    }

    let memories = run(
        conn,
        "MATCH (m:Memory) RETURN m.name, m.description",
        BTreeMap::new(),
    )?;
    for row in &memories.rows {
        let Some(key) = row.first().and_then(opt_str) else {
            continue;
        };
        state
            .memory_texts
            .insert(key, row.get(1).and_then(opt_str).unwrap_or_default());
    }

    let edges = run(
        conn,
        "MATCH (a:Issue)-[r]->(b:Issue) RETURN type(r), a.name, b.name",
        BTreeMap::new(),
    )?;
    for row in &edges.rows {
        let (Some(type_), Some(from), Some(to)) = (
            row.first().and_then(opt_str),
            row.get(1).and_then(opt_str),
            row.get(2).and_then(opt_str),
        ) else {
            continue;
        };
        state.edges.insert((type_, from, to));
    }

    let parents = run(
        conn,
        "MATCH (p:Issue)-[:PARENT_OF]->(c:Issue) RETURN c.name, p.name",
        BTreeMap::new(),
    )?;
    for row in &parents.rows {
        let (Some(child), Some(parent)) =
            (row.first().and_then(opt_str), row.get(1).and_then(opt_str))
        else {
            continue;
        };
        state.parent_of.entry(child).or_default().push(parent);
    }

    state.precedence = crate::deps::precedence_edges(conn)?;
    Ok(state)
}

/// Write one planned conversion inside the caller's transaction, in the
/// contract's order: issues and wisps, then gates and comments, then edges,
/// then memories. Returns every `(label, name)` node created, which
/// [`crate::validate::validate_store`] needs as its created set.
fn write_plan(conn: &mut Connection, plan: &Plan) -> Result<BTreeSet<(String, String)>> {
    let mut created = BTreeSet::new();
    for note in &plan.notes {
        write_note(conn, note)?;
        created.insert((note.label.to_string(), note.id.clone()));
    }
    #[cfg(test)]
    if let Some(message) = FAIL_AFTER_ISSUES.with(|cell| cell.get()) {
        return Err(Error::Unexpected(message.to_string()));
    }
    for gate in &plan.gates {
        write_gate(conn, gate)?;
        created.insert(("Gate".to_string(), gate.id.clone()));
    }
    for comment in &plan.comments {
        write_comment(conn, comment)?;
        created.insert(("Comment".to_string(), comment.id.clone()));
    }
    for edge in &plan.edges {
        write_edge(conn, edge)?;
    }
    for memory in &plan.memories {
        crate::memories::create_memory(conn, &memory.key, &memory.text, None)?;
        created.insert(("Memory".to_string(), memory.key.clone()));
    }
    Ok(created)
}

/// Push a property only when its optional value is set: a converted note
/// carries only the properties bd had (no "now" and no absent fields).
fn push_opt<'a>(props: &mut Vec<(&'a str, relate::Value)>, key: &'a str, value: &Option<String>) {
    if let Some(value) = value {
        props.push((key, text(value)));
    }
}

/// The `CREATE` clause's property assignment list (`key: $key`, comma-joined)
/// and the properties bound as query parameters, for one property slice.
fn props_clause(props: &[(&str, relate::Value)]) -> (String, BTreeMap<String, relate::Value>) {
    let assignments: Vec<String> = props
        .iter()
        .map(|(key, _)| format!("{key}: ${key}"))
        .collect();
    let bound: BTreeMap<String, relate::Value> = props
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect();
    (assignments.join(", "), bound)
}

/// Write one new node of `label` with the given properties, and, when
/// `metadata` is given, its converted flat metadata map as `meta.<key>`
/// properties through `SET n += $props` (the one `CREATE` form both notes
/// with metadata and without go through).
fn create_node(
    conn: &mut Connection,
    label: &str,
    props: &[(&str, relate::Value)],
    metadata: Option<&BTreeMap<String, String>>,
) -> Result<()> {
    let (assignments, mut bound) = props_clause(props);
    let metadata_clause = match metadata {
        Some(metadata) => {
            bound.insert(
                "props".to_string(),
                relate::Value::Map(Arc::new(crate::metadata::diff_props(
                    &BTreeMap::new(),
                    metadata,
                ))),
            );
            " SET n += $props"
        }
        None => "",
    };
    run(
        conn,
        &format!("CREATE (n:{label} {{{assignments}}}){metadata_clause}"),
        bound,
    )?;
    Ok(())
}

/// Write one Issue or Wisp note with every property of its [`PlannedNote`].
fn write_note(conn: &mut Connection, note: &PlannedNote) -> Result<()> {
    let mut props: Vec<(&str, relate::Value)> = vec![
        ("name", text(&note.id)),
        ("title", text(&note.title)),
        ("status", text(&note.status)),
        ("priority", relate::Value::Int(note.priority)),
        ("type", text(&note.type_)),
        ("created_at", text(&note.created_at)),
        ("updated_at", text(&note.updated_at)),
    ];
    push_opt(&mut props, "assignee", &note.assignee);
    if !note.labels.is_empty() {
        props.push(("labels", relate::Value::List(Arc::new(texts(&note.labels)))));
    }
    push_opt(&mut props, "created_by", &note.created_by);
    push_opt(&mut props, "closed_at", &note.closed_at);
    push_opt(&mut props, "close_reason", &note.close_reason);
    push_opt(&mut props, "claimed_by", &note.claimed_by);
    push_opt(&mut props, "claimed_at", &note.claimed_at);
    push_opt(&mut props, "external_ref", &note.external_ref);
    // ADR 0023: the four body properties escape their marker lines at the
    // bind. The planner has already escaped them through the same function and
    // the escape is idempotent, so the text written is the escaped text either
    // way; these calls are what keeps this write path off the allowlist of
    // `tests/body_escape_chokepoint.rs`.
    if let Some(text) = &note.description {
        let escaped = Some(escape_body_text(text));
        push_opt(&mut props, "description", &escaped);
    }
    if let Some(text) = &note.design {
        let escaped = Some(escape_body_text(text));
        push_opt(&mut props, "design", &escaped);
    }
    if let Some(text) = &note.acceptance {
        let escaped = Some(escape_body_text(text));
        push_opt(&mut props, "acceptance", &escaped);
    }
    if let Some(text) = &note.notes {
        let escaped = Some(escape_body_text(text));
        push_opt(&mut props, "notes", &escaped);
    }
    let metadata = (!note.metadata.is_empty()).then_some(&note.metadata);
    create_node(conn, note.label, &props, metadata)
}

/// Write one Gate note and its `GATES` edge to the converted issue (no edge
/// properties): the typed gate fields through [`crate::gates::gate_field_values`]
/// (only when set, never as nulls) and the converted metadata through
/// `SET g += $props` when there is any.
fn write_gate(conn: &mut Connection, gate: &PlannedGate) -> Result<()> {
    let mut props: Vec<(&str, relate::Value)> = vec![
        ("name", text(&gate.id)),
        ("type", text(&gate.fields.type_)),
        ("state", text(gate.state)),
        ("reason", text(&gate.reason)),
        ("created_at", text(&gate.created_at)),
        ("updated_at", text(&gate.updated_at)),
    ];
    push_opt(&mut props, "checked_at", &gate.checked_at);
    push_opt(&mut props, "created_by", &gate.created_by);
    for (key, value) in crate::gates::gate_field_values(&gate.fields) {
        props.push((key, text(&value)));
    }
    let (assignments, mut bound) = props_clause(&props);
    bound.insert("issue".to_string(), text(&gate.issue));
    if gate.metadata.is_empty() {
        run(
            conn,
            &format!(
                "MATCH (i:Issue {{name: $issue}}) \
                 CREATE (g:Gate {{{assignments}}})-[:GATES]->(i)"
            ),
            bound,
        )?;
        return Ok(());
    }
    bound.insert(
        "props".to_string(),
        relate::Value::Map(Arc::new(crate::metadata::diff_props(
            &BTreeMap::new(),
            &gate.metadata,
        ))),
    );
    run(
        conn,
        &format!(
            "MATCH (i:Issue {{name: $issue}}) \
             CREATE (g:Gate {{{assignments}}})-[:GATES]->(i) \
             SET g += $props"
        ),
        bound,
    )?;
    Ok(())
}

/// Write one Comment note and its `ON` edge to the converted issue.
fn write_comment(conn: &mut Connection, comment: &PlannedComment) -> Result<()> {
    let props: Vec<(&str, relate::Value)> = vec![
        ("name", text(&comment.id)),
        ("author", text(&comment.author)),
        ("created_at", text(&comment.created_at)),
        // ADR 0023: a comment's text is its `description` body property, so
        // its marker lines are escaped at the bind (idempotent: the planner
        // escaped it through the same function).
        ("description", text(&escape_body_text(&comment.text))),
    ];
    let (assignments, mut bound) = props_clause(&props);
    bound.insert("issue".to_string(), text(&comment.issue));
    run(
        conn,
        &format!(
            "MATCH (i:Issue {{name: $issue}}) CREATE (c:Comment {{{assignments}}})-[:ON]->(i)"
        ),
        bound,
    )?;
    Ok(())
}

/// Write one Issue-to-Issue edge with its `created_at`, optional `created_by`
/// and optional `metadata`.
fn write_edge(conn: &mut Connection, edge: &PlannedEdge) -> Result<()> {
    let mut props: Vec<(&str, relate::Value)> = vec![("created_at", text(&edge.created_at))];
    push_opt(&mut props, "created_by", &edge.created_by);
    push_opt(&mut props, "metadata", &edge.metadata);
    let (assignments, mut bound) = props_clause(&props);
    bound.insert("from".to_string(), text(&edge.from));
    bound.insert("to".to_string(), text(&edge.to));
    run(
        conn,
        &format!(
            "MATCH (a:Issue {{name: $from}}), (b:Issue {{name: $to}}) \
             CREATE (a)-[:{}{{{assignments}}}]->(b)",
            edge.type_,
        ),
        bound,
    )?;
    Ok(())
}

/// Run one conversion: read and parse the export, then either plan the dry
/// run under the shared lock or write the whole plan in one transaction under
/// the exclusive lock.
///
/// Preflight problems without `--skip-invalid` block the conversion: the
/// outcome carries `blocked: true` and nothing is written. In a conversion any
/// [`crate::validate::validate_store`] record is a bug: the transaction rolls
/// back and the error carries the records in `error.details`.
pub fn convert_from_bd(request: &ConvertRequest) -> Result<ConversionOutcome> {
    let (text, kind) = read_input(&request.input)?;
    let records = parse_export(&text)?;
    if records.is_empty() {
        return Err(Error::Usage("the bd export is empty".to_string()));
    }
    if request.dry_run {
        return crate::store::with_store_read(&request.data, |conn| {
            let state = read_state(conn)?;
            let plan = planned(&records, &state, request, kind, "dry_run");
            let blocked = plan.blocked;
            Ok(ConversionOutcome {
                report: plan.report,
                blocked,
            })
        });
    }
    convert_write(request, &records, kind)
}

/// Plan the records and stamp the report's mode and source kind.
fn planned(
    records: &[Record],
    state: &StoreState,
    request: &ConvertRequest,
    kind: &str,
    mode: &str,
) -> Plan {
    let mut plan = plan(records, state, &request.prefix, request.skip_invalid);
    plan.report.mode = mode.to_string();
    plan.report.source.kind = kind.to_string();
    plan
}

/// The write path: mirror [`crate::store::with_store_write`], retrying a
/// relate write-write conflict the whole command up to
/// [`WRITE_CONFLICT_RETRIES`] times.
fn convert_write(
    request: &ConvertRequest,
    records: &[Record],
    kind: &str,
) -> Result<ConversionOutcome> {
    refuse_unfinished_merge(&request.data)?;
    let deadline = LockDeadline::start()?;
    let mut retries = 0;
    loop {
        match convert_once(request, records, kind, &deadline) {
            Ok(outcome) => return Ok(outcome),
            Err(err) if is_write_conflict(&err) && retries < WRITE_CONFLICT_RETRIES => {
                retries += 1;
                sleep_short_random();
            }
            Err(err) => return Err(err),
        }
    }
}

/// One attempt of the write path: exclusive lock, writable open, one
/// transaction, explicit checkpoint, close, release.
fn convert_once(
    request: &ConvertRequest,
    records: &[Record],
    kind: &str,
    deadline: &LockDeadline,
) -> Result<ConversionOutcome> {
    let guard = exclusive(&request.data, deadline)?;
    let mut store = open_within(&request.data, OpenMode::Writable, deadline)?;
    let mut conn = store.connect()?;
    conn.begin().map_err(map_relate_error)?;

    let state = match read_state(&mut conn) {
        Ok(state) => state,
        Err(err) => {
            let _ = conn.rollback();
            return Err(err);
        }
    };
    let plan = planned(records, &state, request, kind, "convert");
    if plan.blocked {
        // Preflight blocks the conversion: nothing is written, and the report
        // carries none of the counts it would have created. A blocked dry run
        // keeps them.
        let _ = conn.rollback();
        let mut report = plan.report;
        report.zero_blocked_counts();
        return Ok(ConversionOutcome {
            report,
            blocked: true,
        });
    }
    if plan.is_empty() {
        // Nothing new to create: a re-run leaves every file byte-identical, so
        // there is no commit and no checkpoint to rewrite the notes.
        let _ = conn.rollback();
        drop(conn);
        store.close()?;
        drop(guard);
        return Ok(ConversionOutcome {
            report: plan.report,
            blocked: false,
        });
    }
    match write_and_validate(&request.data, &mut conn, &plan, request) {
        Ok(outcome) => {
            if let Err(err) = conn.commit() {
                let _ = conn.rollback();
                return Err(map_relate_error(err));
            }
            drop(conn);
            store.checkpoint_explicit()?;
            store.close()?;
            drop(guard);
            Ok(outcome)
        }
        Err(err) => {
            let _ = conn.rollback();
            Err(err)
        }
    }
}

/// Write the plan in the caller's transaction and run validation over it with
/// the created set. Any validation record rolls the transaction back through
/// the caller and is returned in `error.details.records`.
fn write_and_validate(
    data: &Path,
    conn: &mut Connection,
    plan: &Plan,
    request: &ConvertRequest,
) -> Result<ConversionOutcome> {
    let created = write_plan(conn, plan)?;
    let at = crate::time::now_rfc3339_millis();
    let records = crate::validate::validate_store(
        conn,
        data,
        &request.prefix,
        &request.actor,
        &at,
        &created,
    )?;
    if !records.is_empty() {
        let count = records.len();
        return Err(Error::Unexpected(format!(
            "conversion validation reported {count} record(s); nothing was written"
        ))
        .with_details(serde_json::json!({ "records": records })));
    }
    Ok(ConversionOutcome {
        report: plan.report.clone(),
        blocked: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    // --- input sources and the bd subprocess ------------------------------

    #[test]
    fn bd_program_is_the_platform_name() {
        #[cfg(windows)]
        assert_eq!(bd_program(), "bd.exe");
        #[cfg(not(windows))]
        assert_eq!(bd_program(), "bd");
    }

    #[cfg(unix)]
    #[test]
    fn run_bd_export_with_a_fake_script() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("rbd-convert-fake-bd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create the temp dir");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/convert-from-bd/bd-export.jsonl");
        let fixture_text = std::fs::read_to_string(&fixture).expect("read the fixture");

        let ok = root.join("bd-ok.sh");
        // Single-quote the path for `sh`, escaping any `'` the temp path holds
        // (the shell's `'\''` idiom).
        let quoted_fixture = fixture.display().to_string().replace('\'', r"'\''");
        std::fs::write(&ok, format!("#!/bin/sh\ncat '{quoted_fixture}'\nexit 0\n"))
            .expect("write the ok script");
        std::fs::set_permissions(&ok, std::fs::Permissions::from_mode(0o755))
            .expect("make the ok script executable");
        let text =
            run_bd_export_with(&root, ok.to_str().expect("script path")).expect("run the fake bd");
        assert_eq!(text, fixture_text);
        assert!(!parse_export(&text).expect("parse the fixture").is_empty());

        let fail = root.join("bd-fail.sh");
        std::fs::write(&fail, "#!/bin/sh\necho boom >&2\nexit 3\n").expect("write the fail script");
        std::fs::set_permissions(&fail, std::fs::Permissions::from_mode(0o755))
            .expect("make the fail script executable");
        let err = run_bd_export_with(&root, fail.to_str().expect("script path"))
            .expect_err("the failing script is an error");
        assert_eq!(err.exit_code(), 1, "{err:?}");
        let stderr = err
            .details()
            .and_then(|details| details.get("stderr"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        assert!(stderr.contains("boom"), "{err:?}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_program_is_a_usage_error() {
        let dir = std::env::temp_dir();
        let program = if cfg!(windows) {
            "rbd-no-such-bd-program"
        } else {
            "/nonexistent/bd"
        };
        let err = run_bd_export_with(&dir, program).expect_err("a missing program");
        assert_eq!(err.exit_code(), 2, "{err:?}");
        assert_eq!(
            err.message(),
            "bd not found on PATH; pass --from <export.jsonl>"
        );
    }

    #[test]
    fn a_missing_bd_dir_is_exit_3() {
        let dir =
            std::env::temp_dir().join(format!("rbd-convert-missing-bd-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let err = read_input(&ConvertInput::Bd { dir: dir.clone() }).expect_err("missing bd dir");
        assert_eq!(err.exit_code(), 3, "{err:?}");
        assert!(
            err.message().contains(&dir.display().to_string()),
            "{}",
            err.message()
        );
    }

    #[test]
    fn the_export_is_read_as_utf8_with_a_bom_and_crlf() {
        let records = parse_export("\u{feff}{\"id\":\"bd-a\"}\r\n").expect("parse the BOM export");
        assert_eq!(records.len(), 1);
        assert!(matches!(&records[0], Record::Issue(issue) if issue.id == "bd-a"));
    }

    #[test]
    fn stdin_bytes_are_read_with_a_bom_and_crlf() {
        let bytes: &[u8] = b"\xef\xbb\xbf{\"id\":\"bd-a\"}\r\n";
        let text = read_export_stream(bytes).expect("decode stdin");
        assert_eq!(text, "{\"id\":\"bd-a\"}\r\n");
        let records = parse_export(&text).expect("parse the decoded stdin");
        assert_eq!(records.len(), 1);
        assert!(matches!(&records[0], Record::Issue(issue) if issue.id == "bd-a"));
    }

    #[test]
    fn a_missing_file_is_exit_3_and_an_unreadable_one_is_exit_1() {
        let missing =
            std::env::temp_dir().join(format!("rbd-convert-missing-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        let err = read_input(&ConvertInput::File(missing.clone())).expect_err("missing file");
        assert_eq!(err.exit_code(), 3, "{err:?}");

        let dir = std::env::temp_dir();
        let err = read_input(&ConvertInput::File(dir.clone())).expect_err("a directory is no file");
        assert_eq!(err.exit_code(), 1, "{err:?}");
        let details = err.details().expect("details");
        assert_eq!(details["path"], json!(dir.display().to_string()));
        assert!(
            details["os_error"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "{err:?}"
        );
    }

    #[test]
    fn an_empty_export_is_a_usage_error() {
        let root = std::env::temp_dir().join(format!("rbd-convert-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create the temp dir");
        let empty = root.join("empty.jsonl");
        std::fs::write(&empty, "").expect("write the empty export");
        let request = ConvertRequest {
            data: root.join("data"),
            prefix: "bd".to_string(),
            input: ConvertInput::File(empty),
            dry_run: false,
            skip_invalid: false,
            actor: "tester".to_string(),
        };
        let err = convert_from_bd(&request).expect_err("an empty export");
        assert_eq!(err.exit_code(), 2, "{err:?}");
        assert!(err.message().contains("empty"), "{}", err.message());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_json_is_exit_6_with_the_line() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/convert-from-bd/invalid-json.jsonl");
        let request = ConvertRequest {
            data: std::env::temp_dir().join(format!("rbd-convert-invalid-{}", std::process::id())),
            prefix: "bd".to_string(),
            input: ConvertInput::File(fixture),
            dry_run: false,
            skip_invalid: false,
            actor: "tester".to_string(),
        };
        let err = convert_from_bd(&request).expect_err("invalid json");
        assert_eq!(err.exit_code(), 6, "{err:?}");
        assert!(err.message().contains("line 2"), "{}", err.message());
    }

    #[test]
    fn the_metadata_round_trips_as_meta_properties() {
        let root =
            std::env::temp_dir().join(format!("rbd-convert-metadata-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("create the temp store");
        std::fs::write(
            data.join(crate::init::ONTOLOGY_FILE),
            crate::init::DATA_ONTOLOGY,
        )
        .expect("write the ontology");
        let export = root.join("export.jsonl");
        std::fs::write(
            &export,
            r#"{"id":"bd-meta1","title":"T","status":"open","issue_type":"task","created_at":"2026-12-28T18:00:00Z","metadata":{"review.verdict":"done"}}"#,
        )
        .expect("write the export");
        let request = ConvertRequest {
            data: data.clone(),
            prefix: "bd".to_string(),
            input: ConvertInput::File(export),
            dry_run: false,
            skip_invalid: false,
            actor: "tester".to_string(),
        };
        let outcome = convert_from_bd(&request).expect("the conversion succeeds");
        assert_eq!(outcome.report.created.issues, 1);

        let properties = crate::store::with_store_read(&data, |conn| {
            let rows = conn
                .query("MATCH (n:Issue {name: 'bd-meta1'}) RETURN properties(n)")
                .map_err(|err| Error::Unexpected(err.to_string()))?;
            Ok(rows.rows.first().and_then(|row| row.first()).cloned())
        })
        .expect("read the converted note");
        let properties = properties.expect("the note exists");
        let metadata = crate::metadata::from_properties(&properties);
        assert_eq!(
            metadata.get("review.verdict").map(String::as_str),
            Some("done")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn converted_gates_round_trip_their_type_timeout_and_await_id() {
        let root = std::env::temp_dir().join(format!("rbd-convert-gates-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("create the temp store");
        std::fs::write(
            data.join(crate::init::ONTOLOGY_FILE),
            crate::init::DATA_ONTOLOGY,
        )
        .expect("write the ontology");
        let export = root.join("export.jsonl");
        let export_text = [
            r#"{"id":"bd-aaa","title":"Gated","status":"open","issue_type":"task","created_at":"2026-12-28T18:00:00Z"}"#,
            r#"{"id":"bd-g1","title":"Timer","status":"open","issue_type":"gate","await_type":"timer","timeout":"30m","created_at":"2026-12-28T18:01:00Z","dependencies":[{"issue_id":"bd-aaa","depends_on_id":"bd-g1","type":"blocks","created_at":"2026-12-28T18:00:00Z"}]}"#,
            r#"{"id":"bd-g2","title":"Human","status":"open","issue_type":"gate","await_type":"human","created_at":"2026-12-28T18:02:00Z","dependencies":[{"issue_id":"bd-aaa","depends_on_id":"bd-g2","type":"blocks","created_at":"2026-12-28T18:00:00Z"}]}"#,
        ]
        .join("\n");
        std::fs::write(&export, export_text).expect("write the export");
        let request = ConvertRequest {
            data: data.clone(),
            prefix: "bd".to_string(),
            input: ConvertInput::File(export),
            dry_run: false,
            skip_invalid: false,
            actor: "tester".to_string(),
        };
        let outcome = convert_from_bd(&request).expect("the conversion succeeds");
        assert_eq!(outcome.report.created.gates, 2);

        let gates = crate::store::with_store_read(&data, |conn| {
            crate::gates::list_gates(conn, Some("bd-aaa"), true)
        })
        .expect("read the converted gates");
        let timer = gates
            .iter()
            .find(|gate| gate.type_ == "timer")
            .expect("the timer gate");
        assert_eq!(timer.timeout.as_deref(), Some("30m"));
        assert_eq!(timer.await_id, None);
        let human = gates
            .iter()
            .find(|gate| gate.type_ == "human")
            .expect("the human gate");
        assert_eq!(human.timeout, None);
        assert_eq!(human.await_id, None);

        // The human gate's note carries no `timeout` or `await_id` property at
        // all (no nulls), and the timer gate's note carries its timeout.
        let rows = crate::store::with_store_read(&data, |conn| {
            run(
                conn,
                "MATCH (g:Gate) RETURN g.name, g.type, properties(g)",
                BTreeMap::new(),
            )
        })
        .expect("read the gate notes");
        let props_of = |name: &str| -> BTreeMap<String, relate::Value> {
            let row = rows
                .rows
                .iter()
                .find(|row| row.first().and_then(opt_str).as_deref() == Some(name))
                .unwrap_or_else(|| panic!("gate {name} in the store"));
            match row.get(2) {
                Some(relate::Value::Map(map)) => map.as_ref().clone().into(),
                other => panic!("gate properties: {other:?}"),
            }
        };
        let human_props = props_of(&human.id);
        assert!(!human_props.contains_key("timeout"), "{human_props:?}");
        assert!(!human_props.contains_key("await_id"), "{human_props:?}");
        let timer_props = props_of(&timer.id);
        match timer_props.get("timeout") {
            Some(relate::Value::String(value)) => assert_eq!(value.as_ref(), "30m"),
            other => panic!("timer timeout: {other:?}"),
        }
        assert!(!timer_props.contains_key("await_id"), "{timer_props:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn converted_gate_metadata_round_trips_as_meta_properties() {
        let root =
            std::env::temp_dir().join(format!("rbd-convert-gate-meta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("create the temp store");
        std::fs::write(
            data.join(crate::init::ONTOLOGY_FILE),
            crate::init::DATA_ONTOLOGY,
        )
        .expect("write the ontology");
        let export = root.join("export.jsonl");
        let export_text = [
            r#"{"id":"bd-aaa","title":"Gated","status":"open","issue_type":"task","created_at":"2026-12-28T18:00:00Z"}"#,
            r#"{"id":"bd-g1","title":"Timer","status":"open","issue_type":"gate","await_type":"human","metadata":{"review.verdict":"done"},"created_at":"2026-12-28T18:01:00Z","dependencies":[{"issue_id":"bd-aaa","depends_on_id":"bd-g1","type":"blocks","created_at":"2026-12-28T18:00:00Z"}]}"#,
        ]
        .join("\n");
        std::fs::write(&export, export_text).expect("write the export");
        let request = ConvertRequest {
            data: data.clone(),
            prefix: "bd".to_string(),
            input: ConvertInput::File(export),
            dry_run: false,
            skip_invalid: false,
            actor: "tester".to_string(),
        };
        let outcome = convert_from_bd(&request).expect("the conversion succeeds");
        assert_eq!(outcome.report.created.gates, 1);

        let gates = crate::store::with_store_read(&data, |conn| {
            crate::gates::list_gates(conn, Some("bd-aaa"), true)
        })
        .expect("read the converted gate");
        assert_eq!(
            gates[0].metadata.get("review.verdict").map(String::as_str),
            Some("done")
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
