//! `stats` (`docs/design/remaining-commands.md` section 6): the store's counts,
//! every one of them read inside the caller's single read transaction.
//!
//! `issues.*`, `ready`, `blocked_by_reasons` and `by_type` count `Issue` nodes
//! only: a wisp never appears in any of them (`wisps` is the one place wisps
//! are counted). `gates_pending` follows `gate list`: pending gates on closed
//! issues are excluded.

use std::collections::BTreeMap;

use relate::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::gates::list_gates;
use crate::issues::{opt_str, run, ListFilter};
use crate::readiness::{blocked_issues, ready_issues};

/// `Issue` counts by stored status, and the total number of `Issue` nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IssueCounts {
    pub open: i64,
    pub in_progress: i64,
    pub blocked: i64,
    pub deferred: i64,
    pub closed: i64,
    pub total: i64,
}

/// `Wisp` counts: `open` is every wisp that is not closed (the `wisp list`
/// rule without `--all`), `closed` the ones that are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WispCounts {
    pub open: i64,
    pub closed: i64,
}

/// The `stats` result (section 6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stats {
    pub issues: IssueCounts,
    pub ready: i64,
    pub blocked_by_reasons: i64,
    pub by_type: BTreeMap<String, i64>,
    pub gates_pending: i64,
    pub comments: i64,
    pub memories: i64,
    pub wisps: WispCounts,
}

/// Count the store inside the caller's read transaction.
///
/// `issues` is one query grouped by status, `total` every `Issue` node;
/// `ready` and `blocked_by_reasons` are the computed ready frontier and its
/// complement over open issues; `by_type` is one query grouped by type over
/// every issue (closed included); `gates_pending` is [`list_gates`] without
/// `--all` (pending gates whose issue is not closed); `comments` and
/// `memories` count their nodes; `wisps` splits the wisp nodes the way
/// `wisp list` does.
pub fn stats(conn: &mut Connection) -> Result<Stats> {
    let (statuses, total) = count_by(conn, "MATCH (i:Issue) RETURN i.status")?;
    let (by_type, _) = count_by(conn, "MATCH (i:Issue) RETURN i.type")?;
    let (wisp_statuses, _) = count_by(conn, "MATCH (w:Wisp) RETURN w.status")?;
    let wisp_closed = wisp_statuses.get("closed").copied().unwrap_or(0);
    let wisp_total: i64 = wisp_statuses.values().sum();

    Ok(Stats {
        issues: IssueCounts {
            open: statuses.get("open").copied().unwrap_or(0),
            in_progress: statuses.get("in_progress").copied().unwrap_or(0),
            blocked: statuses.get("blocked").copied().unwrap_or(0),
            deferred: statuses.get("deferred").copied().unwrap_or(0),
            closed: statuses.get("closed").copied().unwrap_or(0),
            total,
        },
        ready: ready_issues(conn, &ListFilter::default())?.len() as i64,
        blocked_by_reasons: blocked_issues(conn)?.len() as i64,
        by_type,
        gates_pending: list_gates(conn, None, false)?.len() as i64,
        comments: count_rows(conn, "MATCH (c:Comment) RETURN c.name")?,
        memories: count_rows(conn, "MATCH (m:Memory) RETURN m.name")?,
        wisps: WispCounts {
            open: wisp_total - wisp_closed,
            closed: wisp_closed,
        },
    })
}

/// Count the rows of one query by the value of its first column: one entry
/// per distinct value, and the number of rows returned. A row whose column
/// has no value counts toward the row total but has no entry.
fn count_by(conn: &mut Connection, query: &str) -> Result<(BTreeMap<String, i64>, i64)> {
    let rows = run(conn, query, BTreeMap::new())?;
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    for row in &rows.rows {
        if let Some(value) = row.first().and_then(opt_str) {
            *counts.entry(value).or_default() += 1;
        }
    }
    Ok((counts, rows.rows.len() as i64))
}

/// How many rows one query returns: the count of one label's nodes, asked for
/// by name so no aggregate function is needed.
fn count_rows(conn: &mut Connection, query: &str) -> Result<i64> {
    Ok(run(conn, query, BTreeMap::new())?.rows.len() as i64)
}
