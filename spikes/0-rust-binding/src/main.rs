//! Spike 0: can rbd link relate in-process from Rust?
//!
//! Throwaway proof-of-concept code. It is read, never extended.
//!
//! Subcommands:
//!   check                 steps 3-5 of the spike: create, reopen, ready query,
//!                         note shape, single-note rewrite, cross-process lock
//!   lock-hold <dir>       hold a writable open until stdin closes (child of `check`)
//!   lock-try <dir>        open a store and report whether it is storage-locked
//!   bench-build <dir> <n> create n issues with one edge each, then close
//!   bench-open <dir>      time a cold open + ready query, report peak RSS
//!   bench-update <dir>    time one property update and its close checkpoint

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use relate::{Database, Error, MarkdownBodyProperties, OpenOptions, SnapshotCodecKind, Value};

const BODY_PROPERTIES: &str = "description,design,acceptance,notes";

/// The ready query from the implementation spec, section 4.
const READY_QUERY: &str = "\
MATCH (i:Issue {status: 'open'})
WHERE NOT EXISTS { MATCH (b:Issue)-[:BLOCKS|WAITS_FOR]->(i) WHERE b.status <> 'closed' }
  AND NOT EXISTS { MATCH (:Gate {state: 'pending'})-[:GATES]->(i) }
RETURN i.name ORDER BY i.name";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match (args.first().map(String::as_str), args.get(1)) {
        (Some("check"), _) => check(),
        (Some("lock-hold"), Some(dir)) => lock_hold(Path::new(dir)),
        (Some("lock-try"), Some(dir)) => lock_try(Path::new(dir)),
        (Some("bench-build"), Some(dir)) => {
            bench_build(Path::new(dir), args[2].parse().expect("issue count"))
        }
        (Some("bench-open"), Some(dir)) => bench_open(Path::new(dir)),
        (Some("bench-update"), Some(dir)) => bench_update(Path::new(dir)),
        _ => {
            eprintln!(
                "usage: spike-rust-binding <check|lock-hold|lock-try|bench-build|bench-open|bench-update> [dir] [n]"
            );
            2
        }
    };
    std::process::exit(code);
}

fn open_options() -> OpenOptions {
    OpenOptions {
        snapshot_codec: Some(SnapshotCodecKind::Markdown),
        markdown_body_properties: Some(
            MarkdownBodyProperties::parse(BODY_PROPERTIES).expect("valid body properties"),
        ),
        ..OpenOptions::default()
    }
}

fn open(dir: &Path) -> Result<Database, Error> {
    Database::open_with(dir.to_str().expect("UTF-8 path"), open_options())
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rbd-spike-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

/// Steps 3-5: create, reopen, ready query, note shape, single-note rewrite,
/// cross-process lock.
fn check() -> i32 {
    let mut failures = 0;
    let mut report = |ok: bool, name: &str, detail: String| {
        println!("{} {name}: {detail}", if ok { "PASS" } else { "FAIL" });
        if !ok {
            failures += 1;
        }
    };

    let dir = scratch("check");
    let uri = dir.to_str().expect("UTF-8 path").to_string();

    // --- step 3: create two issues and one BLOCKS edge, close the store ---
    {
        let db = Database::open_with(&uri, open_options()).expect("open fresh markdown store");
        let mut conn = db.connect().expect("connect");
        conn.query_with_params(
            "CREATE (:Issue {name: $a, status: 'open', title: $ta, description: $da})",
            params(&[
                ("a", Value::String("rbd-a1b2".into())),
                ("ta", Value::String("First: with/slash & colon".into())),
                ("da", Value::String("The first issue.\nSecond line.".into())),
            ]),
        )
        .expect("create first issue");
        conn.query_with_params(
            "CREATE (:Issue {name: $b, status: 'open', title: $tb, description: $db})",
            params(&[
                ("b", Value::String("rbd-c3d4".into())),
                ("tb", Value::String("Second".into())),
                ("db", Value::String("The second issue.".into())),
            ]),
        )
        .expect("create second issue");
        conn.query_with_params(
            "MATCH (a:Issue {name: $a}), (b:Issue {name: $b}) \
             CREATE (a)-[:BLOCKS {reason: $reason, since: $since}]->(b)",
            params(&[
                ("a", Value::String("rbd-a1b2".into())),
                ("b", Value::String("rbd-c3d4".into())),
                ("reason", Value::String("x".into())),
                ("since", Value::Int(2020)),
            ]),
        )
        .expect("create BLOCKS edge");
        drop(conn);
        db.checkpoint_if_pending().expect("close checkpoint");
    }

    // --- step 4: the notes on disk ---
    let note = std::fs::read_to_string(dir.join("Issue").join("rbd-a1b2.md"));
    let expected_frontmatter = "\
---
type: Issue
name: rbd-a1b2
status: open
title: \"First: with/slash & colon\"
BLOCKS:
  - reason: x
    since: 2020
    target: \"[[Issue/rbd-c3d4]]\"
---"
    .to_string();
    match &note {
        Ok(text) => {
            let ok = text.starts_with(&expected_frontmatter);
            report(
                ok,
                "note shape Issue/rbd-a1b2.md",
                if ok {
                    "frontmatter matches the expected shape".to_string()
                } else {
                    format!("unexpected note:\n{text}")
                },
            );
            let body_ok = text.contains("The first issue.\nSecond line.");
            report(
                body_ok,
                "note body",
                "description is the note body".to_string(),
            );
        }
        Err(e) => report(false, "note shape Issue/rbd-a1b2.md", format!("{e}")),
    }
    let second = std::fs::read_to_string(dir.join("Issue").join("rbd-c3d4.md"));
    report(
        second
            .as_deref()
            .map(|t| t.contains("name: rbd-c3d4"))
            .unwrap_or(false),
        "note Issue/rbd-c3d4.md",
        "second issue has its own note".to_string(),
    );
    let index = dir.join("index.md").exists();
    let sidecar = dir.join(".relate").is_dir();
    report(
        index,
        "generated files",
        format!("index.md={index} .relate={sidecar}"),
    );

    // --- step 3 (cont.): reopen and run the ready query, typed values ---
    {
        let db = Database::open_with(&uri, open_options()).expect("reopen markdown store");
        let mut conn = db.connect().expect("connect");
        let result = conn.query(READY_QUERY).expect("ready query");
        let names: Vec<Value> = result.rows.iter().map(|row| row[0].clone()).collect();
        let ok = names == vec![Value::String("rbd-a1b2".into())];
        report(
            ok,
            "ready query",
            format!("rows={names:?} (rbd-a1b2 is open, rbd-c3d4 is blocked by it)"),
        );
        drop(conn);
        db.checkpoint_if_pending().expect("close checkpoint");
    }

    // --- step 4 (cont.): updating one issue rewrites only its note ---
    let before = snapshot_note_mtimes(&dir);
    {
        let db = Database::open_with(&uri, open_options()).expect("reopen for update");
        let mut conn = db.connect().expect("connect");
        conn.query_with_params(
            "MATCH (i:Issue {name: $a}) SET i.status = 'closed'",
            params(&[("a", Value::String("rbd-a1b2".into()))]),
        )
        .expect("update one issue");
        drop(conn);
        db.checkpoint_if_pending().expect("close checkpoint");
    }
    let after = snapshot_note_mtimes(&dir);
    let changed: Vec<&String> = after
        .keys()
        .filter(|k| {
            before
                .get(*k)
                .map(|v| v != after.get(*k).unwrap())
                .unwrap_or(true)
        })
        .collect();
    let ok = changed.len() == 1 && changed[0].ends_with("rbd-a1b2.md");
    report(
        ok,
        "one changed issue rewrites one note",
        format!("changed={changed:?}"),
    );

    // --- step 5: a second writable open from another process is locked ---
    let mut child = Command::new(std::env::current_exe().expect("current exe"))
        .arg("lock-hold")
        .arg(&uri)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn lock-hold");
    let mut ready = String::new();
    let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
    reader.read_line(&mut ready).expect("read READY");
    report(
        ready.trim() == "READY",
        "lock holder started",
        format!("child says {:?}", ready.trim()),
    );
    let attempt = open(&dir).map(|_| String::from("opened"));
    match &attempt {
        Err(Error::Locked(message)) => report(
            true,
            "second writable open",
            format!("Error::Locked({message:?})"),
        ),
        other => {
            report(false, "second writable open", format!("{other:?}"));
        }
    };

    // release the child
    drop(reader);
    let _ = child.stdin.as_mut().map(|s| s.flush());
    drop(child.stdin.take());
    let _ = child.wait();

    // and the lock is gone once the holder exits
    let reopened = open(&dir).is_ok();
    report(
        reopened,
        "lock released",
        "store reopens after the holder exits".to_string(),
    );

    if std::env::var_os("RBD_SPIKE_KEEP").is_some() {
        println!("kept {}", dir.display());
    } else {
        let _ = std::fs::remove_dir_all(&dir);
    }
    println!(
        "{} check: {} failed",
        if failures == 0 { "OK" } else { "BROKEN" },
        failures
    );
    if failures == 0 {
        0
    } else {
        1
    }
}

/// (path, (len, modified)) for every note under the vault. The generated views
/// (`index.md`, `log.md`) are regenerated wholesale at every checkpoint by design,
/// so they stay out of the note map.
fn snapshot_note_mtimes(dir: &Path) -> BTreeMap<String, (u64, Option<std::time::SystemTime>)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).expect("read dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            let name = path.to_string_lossy().to_string();
            if path.is_dir() {
                if !name.contains(".relate") {
                    stack.push(path);
                }
            } else if path.extension().map(|e| e == "md").unwrap_or(false) {
                let meta = entry.metadata().expect("metadata");
                let file = path.file_name().and_then(|f| f.to_str()).unwrap_or("");
                if current != dir || (file != "index.md" && file != "log.md") {
                    out.insert(name, (meta.len(), meta.modified().ok()));
                }
            }
        }
    }
    out
}

fn lock_hold(dir: &Path) -> i32 {
    let db = match open(dir) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("lock-hold: open failed: {e}");
            return 1;
        }
    };
    println!("READY");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    drop(db);
    0
}

fn lock_try(dir: &Path) -> i32 {
    match open(dir) {
        Ok(_) => {
            println!("UNLOCKED: the store opened");
            1
        }
        Err(Error::Locked(message)) => {
            println!("LOCKED: {message}");
            0
        }
        Err(e) => {
            println!("ERROR: {e}");
            1
        }
    }
}

/// Create `n` issues, each blocking the next, then close.
fn bench_build(dir: &Path, n: usize) -> i32 {
    let started = Instant::now();
    let db = open(dir).expect("open fresh store");
    let mut conn = db.connect().expect("connect");
    conn.begin().expect("begin");
    for i in 0..n {
        let name = format!("rbd-b{i:06}");
        let mut p = params(&[("name", Value::String(name.clone().into()))]);
        p.insert(
            "title".to_string(),
            Value::String(format!("Issue number {i}").into()),
        );
        p.insert(
            "description".to_string(),
            Value::String(format!("The body of issue {i}.").into()),
        );
        conn.query_with_params(
            "CREATE (:Issue {name: $name, status: 'open', title: $title, description: $description})",
            p,
        )
        .expect("create issue");
        if i > 0 {
            let blocker = format!("rbd-b{:06}", i - 1);
            conn.query_with_params(
                "MATCH (a:Issue {name: $a}), (b:Issue {name: $b}) CREATE (a)-[:BLOCKS]->(b)",
                params(&[
                    ("a", Value::String(blocker.into())),
                    ("b", Value::String(name.into())),
                ]),
            )
            .expect("create edge");
        }
    }
    conn.commit().expect("commit");
    drop(conn);
    let checkpoint = Instant::now();
    db.checkpoint_if_pending().expect("checkpoint");
    let checkpoint_ms = checkpoint.elapsed().as_secs_f64() * 1000.0;
    drop(db);
    println!(
        "built {n} issues in {:.2} s, close checkpoint {:.0} ms",
        started.elapsed().as_secs_f64(),
        checkpoint_ms
    );
    0
}

fn bench_open(dir: &Path) -> i32 {
    let started = Instant::now();
    let db = match open(dir) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("bench-open: {e}");
            return 1;
        }
    };
    let open_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut conn = db.connect().expect("connect");
    let q = Instant::now();
    let result = conn.query(READY_QUERY).expect("ready query");
    let query_ms = q.elapsed().as_secs_f64() * 1000.0;
    let issues = conn
        .query("MATCH (n:Issue) RETURN count(n)")
        .expect("count")
        .rows
        .first()
        .and_then(|row| match row[0] {
            Value::Int(v) => Some(v),
            _ => None,
        })
        .unwrap_or(-1);
    let peak = peak_rss_mb();
    println!(
        "issues={issues} open_ms={open_ms:.0} ready_ms={query_ms:.1} ready_rows={} peak_rss_mib={peak:.1}",
        result.rows.len()
    );
    drop(conn);
    drop(db);
    0
}

/// Open a built store, update one issue's status, and time the update and the
/// close checkpoint (the ordinary one-issue rbd command shape).
fn bench_update(dir: &Path) -> i32 {
    let opened = Instant::now();
    let db = match open(dir) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("bench-update: {e}");
            return 1;
        }
    };
    let open_ms = opened.elapsed().as_secs_f64() * 1000.0;
    let mut conn = db.connect().expect("connect");
    let write = Instant::now();
    let result = conn
        .query("MATCH (i:Issue {name: 'rbd-b000000'}) SET i.status = 'closed'")
        .expect("update one issue");
    let write_ms = write.elapsed().as_secs_f64() * 1000.0;
    drop(conn);
    let checkpoint = Instant::now();
    db.checkpoint_if_pending().expect("checkpoint");
    let checkpoint_ms = checkpoint.elapsed().as_secs_f64() * 1000.0;
    drop(db);
    println!(
        "open_ms={open_ms:.0} write_ms={write_ms:.2} checkpoint_ms={checkpoint_ms:.1} props_written={}",
        result.stats.properties_written
    );
    0
}

/// Peak resident set size of this process, in MiB.
fn peak_rss_mb() -> f64 {
    // SAFETY: getrusage fills the struct it is given and fails otherwise.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    if rc != 0 {
        return -1.0;
    }
    let raw = usage.ru_maxrss as f64;
    if cfg!(target_os = "macos") {
        raw / (1024.0 * 1024.0)
    } else {
        raw / 1024.0
    }
}
