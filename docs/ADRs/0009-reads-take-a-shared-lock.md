# 0009. Reads take a shared `.rbd/lock`

Status: accepted (step 5 design).

## Context

Spec section 8 said reads take the lock briefly but that rbd does not depend on relate's read-only coexistence. Measured on relate 1.7.0: a read-only open that overlaps a writer's checkpoint made the writer's checkpoint fail (`rename source not found` under `.relate/checkpoint-journal/.staged`); the data was recovered each time, but the failures are real. Without readers the writer never failed.

## Decision

Readers take a shared lock on `.rbd/lock`, writers an exclusive one, both with the same 10 s bound (exit 5 on timeout). Readers run in parallel with each other. See `docs/design/lock-and-claim.md`.

## Consequences

- A reader waits while a writer is mid-command (tens of milliseconds to a few hundred).
- Claim requires the issue to be ready, evaluated inside the transaction; `release` needs `--force` for another actor's claim.
- Stores on network file systems are not supported.
