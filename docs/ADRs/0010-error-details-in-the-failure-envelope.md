# 0010. An optional `details` object in the failure envelope

Status: accepted (step 5).

## Context

The failure envelope was `{"ok": false, "error": {"code", "message", "retryable"}}` (spec section 5). `claim` and `release` need to report facts a caller should not have to parse out of the message: who holds a claim and since when, the status that made an issue unclaimable, and the reasons an open issue is not ready (`docs/design/lock-and-claim.md` section 4 says "error names the owner and `claimed_at`" and "error carries the reasons"). There was nowhere in the envelope to put them, and changing the JSON output contract needs an ADR (AGENTS.md).

## Decision

`error` may carry an optional `details` object:

```json
{"ok": false, "error": {"code": "conflict", "message": "...", "retryable": false,
                        "details": {"claimed_by": "ada", "claimed_at": "2026-12-22T17:52:01.123Z"}}}
```

- `details` is omitted entirely when there is nothing to add. Every existing error serializes byte for byte as before, so existing consumers and tests are unaffected.
- Only these keys are defined, each appearing only on the error that names it:
  - `claim` and `release`, another holder (exit 4): `{"claimed_by": "<actor>", "claimed_at": "<UTC ms timestamp>"}` (`claimed_at` is null when the issue carries an owner without a timestamp).
  - `claim`, status not claimable (exit 6): `{"status": "<status>"}`.
  - `claim`, open but not ready (exit 6): `{"reasons": ["<id>", ...]}` — the reason ids, sorted and deduplicated, in the same shape as the digest's `blocked_by` entries (ids only: the reasons query of ADR 0006, inherited reasons included). `release` of a closed issue carries `{"status": "closed"}`.
- Text mode prints only the message. Where the owner matters there, the message names the owner and `claimed_at` itself (`issue rbd-a1b2 is claimed by ada (claimed at ...)`).
- In `rbd-core` the seven error kinds are unchanged; an error with details wraps its kind and a JSON value, and takes its exit code, code string, retryability, message and `Display` from the wrapped error.

## Evidence

- `crates/rbd-core/src/envelope.rs` tests: a details-free failure serializes to exactly the old bytes, and a failure with details carries them inside `error`.
- `crates/rbd-core/src/error.rs` tests: the wrapped kinds keep their code, exit number, retryability and message.
- `crates/rbd-cli/tests/lock_and_claim.rs`: the claim and release errors carry exactly the keys above.

## Consequences

- The envelope is additive: a consumer that ignores unknown keys keeps working; a consumer that wants the facts reads `error.details`.
- Adding a key to `details` is an extension of this record, not a new shape; removing one or moving facts into `message` needs a superseding ADR.
- The JSON serialization of an error without details stays pinned by a byte-exact test.
