//! Test helper for the lock tests of docs/design/lock-and-claim.md section 6.
//! Not part of the product: it holds a lock, or writes and hangs before
//! closing the store, so a test can kill it mid-command.
//!
//! ```text
//! rbd-lock-helper hold <exclusive|shared> <data>
//! rbd-lock-helper write-and-hang <data> <title>
//! ```
//!
//! Each mode prints one line (`locked` or `written <id>`) and flushes it, then
//! sleeps until the parent kills it. Nothing is cleaned up on the way out: the
//! point is a process that dies before it releases the lock or closes the
//! store.

use std::io::{self, Write};
use std::time::Duration;

use rbd_core::{create_issue, lock_exclusive, lock_shared, now_rfc3339_millis, NewIssue, OpenMode};

/// Long enough for a test to kill the helper; far shorter than any CI timeout.
const HANG: Duration = Duration::from_secs(120);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("");
    match mode {
        "hold" => {
            let kind = args.get(1).map(String::as_str).unwrap_or("");
            let data = args.get(2).expect("usage: hold <exclusive|shared> <data>");
            let data = std::path::Path::new(data);
            let _guard = match kind {
                "exclusive" => lock_exclusive(data).expect("lock exclusive"),
                "shared" => lock_shared(data).expect("lock shared"),
                other => panic!("unknown lock mode {other:?}"),
            };
            announce("locked");
            hang();
        }
        "write-and-hang" => {
            let data = args.get(1).expect("usage: write-and-hang <data> <title>");
            let data = std::path::Path::new(data);
            let title = args
                .get(2)
                .cloned()
                .unwrap_or_else(|| "Killed writer".to_string());
            let _guard = lock_exclusive(data).expect("lock exclusive");
            let store = rbd_core::open_store(data, OpenMode::Writable).expect("open writable");
            let mut conn = store.connect().expect("connect");
            conn.begin().expect("begin");
            let issue = NewIssue {
                title,
                ..NewIssue::default()
            };
            let now = now_rfc3339_millis();
            let digest = create_issue(&mut conn, &issue, "rbd", "helper", &now).expect("create");
            conn.commit().expect("commit");
            drop(conn);
            // The store is never closed: no checkpoint runs before the kill, so
            // the next open has to recover the committed write from relate's
            // write-ahead log. `std::mem::forget` keeps the store's own drop
            // guard from checkpointing if the sleep ever ends naturally.
            announce(&format!("written {}", digest.id));
            std::mem::forget(store);
            hang();
        }
        other => panic!("unknown mode {other:?}"),
    }
}

fn announce(line: &str) {
    println!("{line}");
    let _ = io::stdout().flush();
}

fn hang() {
    std::thread::sleep(HANG);
}
