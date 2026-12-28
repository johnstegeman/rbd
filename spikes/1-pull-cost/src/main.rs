//! Spike 1: what does relate do with notes that changed on disk?
//!
//! Throwaway proof-of-concept code. It is read, never extended.
//!
//! Subcommands:
//!   build <dir> <n>      create a vault of n issues (one edge each), close
//!   edit <dir> <k> <tag> change the `notes` property of k issues, close
//!   cycle <dir>          open, count, close; print timings, peak RSS and how
//!                        many notes were rewritten (content hash before/after)
//!   open <dir>           open only; print OK or the exact error
//!   dump <dir>           print every issue and edge (data comparison)
//!   hashes <dir>         print path and content hash of every note

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use relate::{Database, Error, MarkdownBodyProperties, OpenOptions, SnapshotCodecKind, Value};

const BODY_PROPERTIES: &str = "description,design,acceptance,notes";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match (args.first().map(String::as_str), args.get(1)) {
        (Some("build"), Some(dir)) => build(Path::new(dir), args[2].parse().expect("issue count")),
        (Some("edit"), Some(dir)) => edit(
            Path::new(dir),
            args[2].parse().expect("edit count"),
            args.get(3).map(String::as_str).unwrap_or("spike1"),
        ),
        (Some("cycle"), Some(dir)) => cycle(Path::new(dir), false),
        (Some("touch"), Some(dir)) => cycle(Path::new(dir), true),
        (Some("open"), Some(dir)) => open_only(Path::new(dir)),
        (Some("dump"), Some(dir)) => dump(Path::new(dir)),
        (Some("hashes"), Some(dir)) => hashes(Path::new(dir)),
        _ => {
            eprintln!(
                "usage: spike-pull-cost <build|edit|cycle|touch|open|dump|hashes> <dir> [n] [tag]"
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

fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn issue_name(i: usize) -> String {
    format!("rbd-b{i:06}")
}

fn description(i: usize) -> String {
    format!(
        "Issue number {i}. This is a realistic body: a short paragraph that an agent \
         wrote, describing the problem, the surrounding code and what done looks like. \
         It runs to a few lines so the note is the size of a real rbd issue note."
    )
}

/// Create `n` issues, each blocking the next, and close.
fn build(dir: &Path, n: usize) -> i32 {
    let started = Instant::now();
    let db = open(dir).expect("open fresh store");
    let mut conn = db.connect().expect("connect");
    conn.begin().expect("begin");
    for i in 0..n {
        let name = issue_name(i);
        let mut p = params(&[("name", Value::String(name.clone().into()))]);
        p.insert(
            "title".to_string(),
            Value::String(format!("Issue number {i}").into()),
        );
        p.insert(
            "description".to_string(),
            Value::String(description(i).into()),
        );
        conn.query_with_params(
            "CREATE (:Issue {name: $name, status: 'open', title: $title, description: $description})",
            p,
        )
        .expect("create issue");
        if i > 0 {
            conn.query_with_params(
                "MATCH (a:Issue {name: $a}), (b:Issue {name: $b}) CREATE (a)-[:BLOCKS]->(b)",
                params(&[
                    ("a", Value::String(issue_name(i - 1).into())),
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

/// Change the `notes` property of the first `k` issues and close.
fn edit(dir: &Path, k: usize, tag: &str) -> i32 {
    let db = open(dir).expect("open for edit");
    let mut conn = db.connect().expect("connect");
    conn.begin().expect("begin");
    for i in 0..k {
        conn.query_with_params(
            "MATCH (i:Issue {name: $name}) SET i.notes = $notes",
            params(&[
                ("name", Value::String(issue_name(i).into())),
                ("notes", Value::String(format!("edited by {tag}").into())),
            ]),
        )
        .expect("edit issue");
    }
    conn.commit().expect("commit");
    drop(conn);
    db.checkpoint_if_pending().expect("checkpoint");
    drop(db);
    println!("edited {k} issues ({tag})");
    0
}

/// Open, count issues, close. Reports timings, peak RSS and rewritten notes.
fn cycle(dir: &Path, mutate: bool) -> i32 {
    let before = note_hashes(dir);
    let started = Instant::now();
    let db = match open(dir) {
        Ok(db) => db,
        Err(e) => {
            println!("open_failed: {e}");
            return 1;
        }
    };
    let open_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut conn = db.connect().expect("connect");
    if mutate {
        // one ordinary edit, so the close checkpoint really writes
        conn.query_with_params(
            "MATCH (i:Issue {name: $name}) SET i.notes = $notes",
            params(&[
                ("name", Value::String(issue_name(0).into())),
                ("notes", Value::String("touched".into())),
            ]),
        )
        .expect("touch one issue");
    }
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
    drop(conn);
    let close = Instant::now();
    db.checkpoint_if_pending().expect("checkpoint");
    drop(db);
    let close_ms = close.elapsed().as_secs_f64() * 1000.0;
    let after = note_hashes(dir);
    let mut written = Vec::new();
    for (path, hash) in &after {
        if before.get(path) != Some(hash) {
            written.push(path.clone());
        }
    }
    let added = after.keys().filter(|p| !before.contains_key(*p)).count();
    let removed = before.keys().filter(|p| !after.contains_key(*p)).count();
    let peak = peak_rss_mib();
    let sample: Vec<String> = written.iter().take(3).cloned().collect();
    println!(
        "issues={issues} open_ms={open_ms:.0} close_ms={close_ms:.1} peak_rss_mib={peak:.1} \
         notes_before={} notes_after={} rewritten={} added={added} removed={removed} sample={sample:?}",
        before.len(),
        after.len(),
        written.len()
    );
    0
}

/// Open only and report.
fn open_only(dir: &Path) -> i32 {
    match open(dir) {
        Ok(db) => {
            let mut conn = db.connect().expect("connect");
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
            println!("OK issues={issues}");
            0
        }
        Err(e) => {
            println!("ERR {e}");
            1
        }
    }
}

/// Every issue and edge, sorted, as text lines.
fn dump(dir: &Path) -> i32 {
    let db = match open(dir) {
        Ok(db) => db,
        Err(e) => {
            println!("ERR {e}");
            return 1;
        }
    };
    let mut conn = db.connect().expect("connect");
    let issues = conn
        .query(
            "MATCH (i:Issue) RETURN i.name, i.status, i.title, i.description, i.notes \
             ORDER BY i.name",
        )
        .expect("dump issues");
    for row in &issues.rows {
        println!(
            "issue {}|{}|{}|{}|{}",
            text(&row[0]),
            text(&row[1]),
            text(&row[2]),
            text(&row[3]),
            text(&row[4])
        );
    }
    let edges = conn
        .query(
            "MATCH (a:Issue)-[r:BLOCKS]->(b:Issue) RETURN a.name, b.name ORDER BY a.name, b.name",
        )
        .expect("dump edges");
    for row in &edges.rows {
        println!("edge {}|{}", text(&row[0]), text(&row[1]));
    }
    0
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.to_string(),
        Value::Null => String::new(),
        other => format!("{other:?}"),
    }
}

fn hashes(dir: &Path) -> i32 {
    for (path, hash) in note_hashes(dir) {
        println!("{hash:016x} {path}");
    }
    0
}

/// Content hash (FNV-1a 64) of every note under the vault, excluding generated
/// views (`index.md`, `log.md`) and engine directories.
fn note_hashes(dir: &Path) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).expect("read dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            let name = path.file_name().and_then(|f| f.to_str()).unwrap_or("");
            if path.is_dir() {
                if name == ".relate" || name == ".git" {
                    continue;
                }
                stack.push(path);
            } else if path.extension().map(|e| e == "md").unwrap_or(false) {
                if name == "index.md" || name == "log.md" {
                    continue;
                }
                let bytes = std::fs::read(&path).expect("read note");
                let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
                for b in bytes {
                    hash ^= b as u64;
                    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                }
                out.insert(path.to_string_lossy().to_string(), hash);
            }
        }
    }
    out
}

/// Peak resident set size of this process, in MiB.
fn peak_rss_mib() -> f64 {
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
