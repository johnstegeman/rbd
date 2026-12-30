//! `claim` and `release` (docs/design/lock-and-claim.md section 4, ADR 0009).
//!
//! Both run inside the caller's one write transaction, which holds the
//! exclusive `.rbd/lock` (see [`crate::store::with_store_write`]), so a claim
//! can never race a concurrent `dep add` or a second claimant: readiness is
//! evaluated inside the same transaction from the same reasons query as
//! `ready`.

use std::collections::BTreeMap;

use relate::Connection;
use serde::Serialize;

use crate::deps::resolve_endpoint;
use crate::error::{Error, Result};
use crate::issues::{opt_str, params, read_digest, run, text, Digest, IdMode, MOLECULE_TYPE};
use crate::readiness::reasons_map;

/// The actor a claim needs: `unknown` (the resolution fallback when neither
/// `--actor`, `RBD_ACTOR` nor a git user name is set) has no identity to own a
/// claim or make a repeat claim idempotent.
const UNKNOWN_ACTOR: &str = "unknown";

/// The commands named in a Wisp refusal.
const CLAIM_COMMANDS: &str = "claim and release commands";

/// The JSON data of `claim` and `release`: the digest of the updated issue
/// plus `changed`, which is `false` for the idempotent no-op success (a
/// repeat claim by the same actor, a release of an unclaimed issue).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaimResult {
    #[serde(flatten)]
    pub digest: Digest,
    pub changed: bool,
}

/// The claim fields of one issue, plus its type for the molecule-root refusal.
struct ClaimState {
    status: String,
    claimed_by: Option<String>,
    claimed_at: Option<String>,
    type_: String,
}

/// Claim an issue for `actor`, inside the caller's write transaction.
///
/// The observed states, in this order (design section 4):
/// no such issue is exit 3; a Wisp is exit 6; a molecule root is exit 6
/// (ADR 0018: a molecule is closed, not claimed, before any status rule); an
/// an `in_progress` issue claimed by this actor is an idempotent success
/// (`changed: false`, nothing written);
/// an `in_progress` issue claimed by another actor is exit 4 with `details`
/// `{claimed_by, claimed_at}`; any other status than `open` (closed,
/// `deferred`, `blocked`, or `in_progress` with no owner) is exit 6 "not
/// claimable" with `details` `{status}` — checked before the holder check, so
/// a closed issue that still carries another actor's claim is exit 6, not 4;
/// an `open` issue with a readiness reason is exit 6 with `details`
/// `{reasons}` (the reason ids, the shape of the digest's `blocked_by`); an
/// `open`, ready issue is claimed: `claimed_by`, `claimed_at` (now),
/// `status = in_progress` and `updated_at`.
pub fn claim_issue(conn: &mut Connection, id: &str, actor: &str, now: &str) -> Result<ClaimResult> {
    if actor.trim().is_empty() || actor == UNKNOWN_ACTOR {
        return Err(Error::Validation(
            "a claim needs a real actor: pass --actor or set RBD_ACTOR \
             (no git user name is configured)"
                .to_string(),
        ));
    }
    let id = resolve_endpoint(conn, id, IdMode::Write, CLAIM_COMMANDS)?;
    let state = read_claim_state(conn, &id)?;
    if state.type_ == MOLECULE_TYPE {
        return Err(Error::Validation(format!(
            "{id} is a molecule root: a molecule is closed, not claimed; \
             claim one of its steps"
        )));
    }

    if state.status == "in_progress" && state.claimed_by.as_deref() == Some(actor) {
        return finish(conn, &id, false);
    }
    // An `in_progress` issue is the only one another actor's claim keeps: any
    // other status that is not `open` is not claimable, whatever claim fields
    // it still carries (closing leaves them; `update --status` does not clear
    // them), and that refusal comes before the holder check.
    if state.status == "in_progress" {
        if let Some(owner) = state.claimed_by.as_deref() {
            return Err(holder_conflict(&id, owner, state.claimed_at.as_deref()));
        }
        return Err(not_claimable(&id, &state.status));
    }
    if state.status != "open" {
        return Err(not_claimable(&id, &state.status));
    }
    let reasons = reasons_map(conn)?.remove(&id).unwrap_or_default();
    if !reasons.is_empty() {
        let listed: Vec<String> = reasons
            .iter()
            .map(|reason| format!("{} {}", reason.kind, reason.id))
            .collect();
        let mut ids: Vec<String> = reasons.iter().map(|reason| reason.id.clone()).collect();
        ids.sort();
        ids.dedup();
        return Err(
            Error::Validation(format!("issue {id} is not ready: {}", listed.join(", ")))
                .with_details(serde_json::json!({ "reasons": ids })),
        );
    }

    run(
        conn,
        "MATCH (i:Issue {name: $id}) SET i.claimed_by = $actor, i.claimed_at = $now, \
         i.status = 'in_progress', i.updated_at = $now",
        params(&[
            ("id", text(&id)),
            ("actor", text(actor)),
            ("now", text(now)),
        ]),
    )?;
    finish(conn, &id, true)
}

/// Release the claim on an issue, inside the caller's write transaction.
///
/// A Wisp is exit 6; a closed issue is exit 6 (closing leaves the claim
/// fields; `reopen` clears them); an unclaimed issue is a no-op success
/// (`changed: false`); a claim held by this actor, or any claim with `force`,
/// clears `claimed_by` and `claimed_at` and sets `updated_at`, and sets
/// `status = open` only when the status is `in_progress` (a claim on a
/// deferred or blocked issue keeps its status); another actor's claim without
/// `force` is exit 4 with `details` `{claimed_by, claimed_at}`.
pub fn release_issue(
    conn: &mut Connection,
    id: &str,
    actor: &str,
    force: bool,
    now: &str,
) -> Result<ClaimResult> {
    let id = resolve_endpoint(conn, id, IdMode::Write, CLAIM_COMMANDS)?;
    let state = read_claim_state(conn, &id)?;
    if state.status == "closed" {
        return Err(Error::Validation(format!(
            "issue {id} is closed; reopen it before releasing a claim"
        ))
        .with_details(serde_json::json!({ "status": state.status })));
    }
    let Some(owner) = state.claimed_by.as_deref() else {
        return finish(conn, &id, false);
    };
    if owner != actor && !force {
        return Err(holder_conflict(&id, owner, state.claimed_at.as_deref()));
    }
    // Only an in-progress claim puts the issue back to `open`: a claim that
    // survives an `update --status deferred` (or `blocked`) keeps that status.
    let set_status = if state.status == "in_progress" {
        "i.status = 'open', "
    } else {
        ""
    };
    run(
        conn,
        &format!(
            "MATCH (i:Issue {{name: $id}}) SET {set_status}i.claimed_by = null, \
             i.claimed_at = null, i.updated_at = $now"
        ),
        params(&[("id", text(&id)), ("now", text(now))]),
    )?;
    finish(conn, &id, true)
}

/// The exit-6 "not claimable" refusal for a status other than `open`, with
/// `details` `{status}`.
fn not_claimable(id: &str, status: &str) -> Error {
    Error::Validation(format!(
        "issue {id} is not claimable: its status is {status}"
    ))
    .with_details(serde_json::json!({ "status": status }))
}

/// The exit-4 refusal naming the holder, with `details`
/// `{claimed_by, claimed_at}` (ADR 0010). Text mode prints only the message,
/// so the message names the owner and when they claimed it.
fn holder_conflict(id: &str, owner: &str, claimed_at: Option<&str>) -> Error {
    let message = match claimed_at {
        Some(at) => format!("issue {id} is claimed by {owner} (claimed at {at})"),
        None => format!("issue {id} is claimed by {owner}"),
    };
    Error::Conflict(message).with_details(serde_json::json!({
        "claimed_by": owner,
        "claimed_at": claimed_at,
    }))
}

fn read_claim_state(conn: &mut Connection, id: &str) -> Result<ClaimState> {
    let rows = run(
        conn,
        "MATCH (i:Issue {name: $id}) RETURN i.status, i.claimed_by, i.claimed_at, i.type",
        BTreeMap::from([("id".to_string(), text(id))]),
    )?;
    let row = rows
        .rows
        .first()
        .ok_or_else(|| Error::NotFound(format!("issue {id} not found")))?;
    Ok(ClaimState {
        status: row.first().and_then(opt_str).unwrap_or_default(),
        claimed_by: row.get(1).and_then(opt_str),
        claimed_at: row.get(2).and_then(opt_str),
        type_: row.get(3).and_then(opt_str).unwrap_or_default(),
    })
}

/// The result of a claim or release: the digest of the issue as it now
/// stands, and whether this command wrote anything.
fn finish(conn: &mut Connection, id: &str, changed: bool) -> Result<ClaimResult> {
    Ok(ClaimResult {
        digest: read_digest(conn, id)?,
        changed,
    })
}
