//! `rbd stale`: issues not updated within N days (ADR 0019).
//!
//! A read-only query over the stored `status` and `updated_at` only. Rows are
//! the ADR 0015 digest plus `days_stale`; wisps and gates are separate note
//! types, so `MATCH (i:Issue)` never lists them.

use std::collections::BTreeMap;

use relate::Connection;
use serde::Serialize;

use crate::error::{Error, Result};
use crate::issues::{
    digest_from_list_row, label_values, labels_match, parent_map, run, Digest, LIST_QUERY,
};
use crate::time::parse_rfc3339_any_millis;

/// The default cutoff in days.
pub const STALE_DEFAULT_DAYS: i64 = 30;

/// The default row limit.
pub const STALE_DEFAULT_LIMIT: i64 = 50;

/// The statuses `--status` accepts (ADR 0019). `closed` is not one of them.
pub const STALE_STATUSES: &[&str] = &["open", "in_progress", "blocked", "deferred"];

/// The statuses listed when `--status` is not given: `deferred` is opt-in.
pub const DEFAULT_STALE_STATUSES: &[&str] = &["open", "in_progress", "blocked"];

/// One day in milliseconds.
const MS_PER_DAY: u128 = 86_400_000;

/// The `stale` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleFilter {
    /// The cutoff: an issue whose `updated_at` is at least this many days old
    /// is stale. Below 1 is exit 2.
    pub days: i64,
    /// One of [`STALE_STATUSES`], or `None` for [`DEFAULT_STALE_STATUSES`].
    pub status: Option<String>,
    /// The most rows to return; `total` counts every match. Below 1 is exit 2.
    pub limit: i64,
    /// AND labels, ADR 0015 grammar (a comma inside a value splits it).
    pub labels: Vec<String>,
    /// OR labels, ADR 0015 grammar.
    pub label_any: Vec<String>,
}

impl Default for StaleFilter {
    fn default() -> Self {
        StaleFilter {
            days: STALE_DEFAULT_DAYS,
            status: None,
            limit: STALE_DEFAULT_LIMIT,
            labels: Vec::new(),
            label_any: Vec::new(),
        }
    }
}

/// One stale row: the ADR 0015 digest plus the whole days since `updated_at`
/// (null when the stored timestamp is missing or unparseable).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StaleRow {
    #[serde(flatten)]
    pub digest: Digest,
    pub days_stale: Option<i64>,
}

/// The `stale` result: the cutoff, the status given (`null` when the default
/// set applied), the limit, the match count before the limit and the rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StaleReport {
    pub days: i64,
    pub status: Option<String>,
    pub limit: i64,
    pub total: usize,
    pub issues: Vec<StaleRow>,
}

/// List the stale issues: status in the chosen set, labels matching, and
/// `updated_at` at least `days` days before `now_millis` (the boundary is
/// inclusive). Oldest first, id as tie-break; an issue whose `updated_at` is
/// missing or unparseable sorts first with `days_stale` null. `total` is the
/// match count before the limit.
pub fn stale_issues(
    conn: &mut Connection,
    filter: &StaleFilter,
    now_millis: u128,
) -> Result<StaleReport> {
    if filter.days < 1 {
        return Err(Error::Usage(format!(
            "--days must be at least 1, got {}",
            filter.days
        )));
    }
    if filter.limit < 1 {
        return Err(Error::Usage(format!(
            "--limit must be at least 1, got {}",
            filter.limit
        )));
    }
    if let Some(status) = &filter.status {
        if !STALE_STATUSES.contains(&status.as_str()) {
            return Err(Error::Usage(format!(
                "unknown status {status:?}; expected one of {}",
                STALE_STATUSES.join(", ")
            )));
        }
    }
    let all_of = label_values(&filter.labels)?;
    let any_of = label_values(&filter.label_any)?;
    let statuses: Vec<&str> = match &filter.status {
        Some(status) => vec![status.as_str()],
        None => DEFAULT_STALE_STATUSES.to_vec(),
    };
    let cutoff = now_millis.saturating_sub(filter.days as u128 * MS_PER_DAY);

    let rows = run(conn, LIST_QUERY, BTreeMap::new())?;
    // Sort key: whether the timestamp parsed, then the timestamp, then the id.
    // An unparseable timestamp has `has_time == false` and sorts first.
    let mut picked: Vec<(bool, u128, StaleRow)> = Vec::new();
    for row in &rows.rows {
        let digest = digest_from_list_row(row);
        if !statuses.contains(&digest.status.as_str()) {
            continue;
        }
        if !labels_match(&digest.labels, &all_of, &any_of) {
            continue;
        }
        let parsed = parse_rfc3339_any_millis(&digest.updated_at);
        let days_stale = match parsed {
            Some(at) if at <= cutoff => Some(((now_millis - at) / MS_PER_DAY) as i64),
            Some(_) => continue,
            None => None,
        };
        let sort_at = parsed.unwrap_or(0);
        let row = StaleRow { digest, days_stale };
        picked.push((parsed.is_some(), sort_at, row));
    }
    picked.sort_by(|a, b| (a.0, a.1, &a.2.digest.id).cmp(&(b.0, b.1, &b.2.digest.id)));
    let total = picked.len();
    picked.truncate(filter.limit as usize);

    let mut issues: Vec<StaleRow> = picked.into_iter().map(|(_, _, row)| row).collect();
    let parents = parent_map(conn)?;
    let blocked_by = crate::readiness::blocked_by_map(conn)?;
    for row in &mut issues {
        row.digest.parent = parents.get(&row.digest.id).cloned();
        row.digest.blocked_by = blocked_by.get(&row.digest.id).cloned().unwrap_or_default();
    }
    Ok(StaleReport {
        days: filter.days,
        status: filter.status.clone(),
        limit: filter.limit,
        total,
        issues,
    })
}
