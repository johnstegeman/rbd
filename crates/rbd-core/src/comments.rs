//! Comments (`docs/design/remaining-commands.md` section 2): a `Comment` note
//! `Comment/cmt-<8>.md` carrying `name`, `author`, `created_at` and the text
//! in the `description` body property, with an `ON` edge from the comment to
//! the issue (no edge properties). Two people commenting never touch the same
//! file.

use std::collections::BTreeMap;

use relate::Connection;
use serde::Serialize;

use crate::body::escape_body_text;
use crate::error::{Error, Result};
use crate::ids::{mint_short_id, random_nonce};
use crate::issues::{
    opt_i64, opt_str, params, resolve_issue_id_refusing_wisp, run, text as str_value, IdMode,
};

/// The longest comment text, in bytes.
pub const MAX_COMMENT_BYTES: usize = 65536;

/// The id kind of a Comment id: `cmt-<8>` (section 1).
const COMMENT_KIND: &str = "cmt";

/// How many ids `add_comment` tries before giving up: a collision retries
/// with a fresh nonce inside the transaction.
const ID_ATTEMPTS: u32 = 8;

/// One comment as `comment add`, `comment list` and `show --comments` return
/// it: the comment's id, the issue it hangs on, the author, the creation
/// timestamp and the full text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Comment {
    pub id: String,
    pub issue: String,
    pub author: String,
    pub created_at: String,
    pub text: String,
}

/// Add a comment to an issue inside the caller's write transaction.
///
/// The issue resolves with the write rules (the full id or an exact bare
/// hash); a Wisp id is exit 6 (`comments are for issues`)
/// (the check is shape-only, so a foreign-prefix `<x>-w-<hash>` id is
/// deliberately reported as a wisp too), and a missing issue
/// exit 3. Empty or whitespace-only text, and text over
/// [`MAX_COMMENT_BYTES`] bytes, is exit 6 — the check is on the text as it is
/// stored, after [`escape_body_text`] has escaped its marker lines (ADR 0023),
/// and the returned `Comment` carries that escaped text. A closed issue
/// accepts comments and nothing is set on the issue, so `updated_at` never
/// moves and a comment never causes an issue merge. A colliding id retries
/// with a fresh nonce up to [`ID_ATTEMPTS`] times, then exit 6.
pub fn add_comment(
    conn: &mut Connection,
    issue: &str,
    text: &str,
    actor: &str,
    now: &str,
) -> Result<Comment> {
    let issue_id =
        resolve_issue_id_refusing_wisp(conn, issue, IdMode::Write, "comments are for issues")?;
    // ADR 0023: a Comment's text is its `description` body property, so its
    // marker lines are escaped before the length check (the limit applies to
    // the text that is stored) and the escaped text is what the write binds
    // and what this call returns.
    let text = escape_body_text(text);
    let text = text.as_str();
    check_text(text)?;
    for attempt in 0..ID_ATTEMPTS {
        let id = mint_short_id(
            COMMENT_KIND,
            &issue_id,
            actor,
            now,
            &random_nonce(),
            attempt,
        );
        if comment_exists(conn, &id)? {
            continue;
        }
        run(
            conn,
            "MATCH (i:Issue {name: $issue}) \
             CREATE (c:Comment {name: $name, author: $author, created_at: $created_at, \
             description: $text})-[:ON]->(i)",
            params(&[
                ("issue", str_value(&issue_id)),
                ("name", str_value(&id)),
                ("author", str_value(actor)),
                ("created_at", str_value(now)),
                ("text", str_value(text)),
            ]),
        )?;
        return Ok(Comment {
            id,
            issue: issue_id,
            author: actor.to_string(),
            created_at: now.to_string(),
            text: text.to_string(),
        });
    }
    Err(Error::Validation(format!(
        "could not mint a comment id for {issue_id}: {ID_ATTEMPTS} attempts collided"
    )))
}

/// One issue's comments, ordered by `created_at`, then id.
///
/// The issue resolves with the read rules (abbreviations allowed); a Wisp id
/// is exit 6 (`comments are for issues`) and a missing issue exit 3.
pub fn list_comments(conn: &mut Connection, issue: &str) -> Result<Vec<Comment>> {
    let issue_id =
        resolve_issue_id_refusing_wisp(conn, issue, IdMode::Read, "comments are for issues")?;
    read_comments(conn, &issue_id)
}

/// Every comment attached to the resolved issue `issue_id`, ordered by
/// `created_at`, then id. A row whose `name` is missing reports an empty `id`
/// rather than being dropped.
pub(crate) fn read_comments(conn: &mut Connection, issue_id: &str) -> Result<Vec<Comment>> {
    let rows = run(
        conn,
        "MATCH (c:Comment)-[:ON]->(i:Issue {name: $issue}) \
         RETURN c.name, c.author, c.created_at, c.description",
        params(&[("issue", str_value(issue_id))]),
    )?;
    let mut comments: Vec<Comment> = rows
        .rows
        .iter()
        .map(|row| Comment {
            id: row.first().and_then(opt_str).unwrap_or_default(),
            issue: issue_id.to_string(),
            author: row.get(1).and_then(opt_str).unwrap_or_default(),
            created_at: row.get(2).and_then(opt_str).unwrap_or_default(),
            text: row.get(3).and_then(opt_str).unwrap_or_default(),
        })
        .collect();
    comments.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(comments)
}

/// How many comments hang on the resolved issue `issue_id`: one query over
/// `(c:Comment)-[:ON]->(i)`.
pub(crate) fn count_comments(conn: &mut Connection, issue_id: &str) -> Result<i64> {
    let rows = run(
        conn,
        "MATCH (c:Comment)-[:ON]->(i:Issue {name: $issue}) RETURN count(c) AS n",
        params(&[("issue", str_value(issue_id))]),
    )?;
    Ok(rows
        .rows
        .first()
        .and_then(|row| row.first())
        .and_then(opt_i64)
        .unwrap_or(0))
}

/// Every comment in the store with the issue it hangs on (an orphan comment,
/// one with no `ON` edge, has an empty `issue`), ordered by `created_at` then
/// id. `export` reads the whole store through this one query, so its comment
/// lines and per-issue counts come from the same source as `comment list`; a
/// row whose `name` is missing reports an empty `id` rather than being dropped.
pub(crate) fn all_comments(conn: &mut Connection) -> Result<Vec<Comment>> {
    let rows = run(
        conn,
        "MATCH (c:Comment) OPTIONAL MATCH (c)-[:ON]->(i:Issue) \
         RETURN c.name, i.name, c.author, c.created_at, c.description",
        BTreeMap::new(),
    )?;
    let mut comments: Vec<Comment> = rows
        .rows
        .iter()
        .map(|row| Comment {
            id: row.first().and_then(opt_str).unwrap_or_default(),
            issue: row.get(1).and_then(opt_str).unwrap_or_default(),
            author: row.get(2).and_then(opt_str).unwrap_or_default(),
            created_at: row.get(3).and_then(opt_str).unwrap_or_default(),
            text: row.get(4).and_then(opt_str).unwrap_or_default(),
        })
        .collect();
    comments.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(comments)
}

fn check_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(Error::Validation(
            "comment text must not be empty".to_string(),
        ));
    }
    if text.len() > MAX_COMMENT_BYTES {
        return Err(Error::Validation(format!(
            "comment text is {} bytes, over the {MAX_COMMENT_BYTES}-byte limit",
            text.len()
        )));
    }
    Ok(())
}

/// True when a `Comment` node already carries this name.
fn comment_exists(conn: &mut Connection, id: &str) -> Result<bool> {
    let rows = run(
        conn,
        "MATCH (c:Comment {name: $id}) RETURN c.name",
        params(&[("id", str_value(id))]),
    )?;
    Ok(!rows.rows.is_empty())
}
