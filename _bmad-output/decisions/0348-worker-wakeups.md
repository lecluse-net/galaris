# 0348 — Wake background workers on committed changes

Accepted on 2026-12-19.

## Context

Even empty Work and Process queues repeatedly opened transactions and
searched for jobs every second. Idle inference clients requested journal
pages several times per second while waiting for the first output.

## Decision

Reuse the server's PostgreSQL listener. Each worker subscribes before
discovery. A committed notice wakes subscribers independently. The server
coalesces bursts in memory and scans again on connection recovery. A local
deadline handles scheduled retries and lease expiry. A five-minute scan
covers older producers without notices. Standalone workers and a disconnected
listener temporarily use the previous discovery cadence.

Work keeps running jobs and subscriptions to their inference IDs in memory.
The native Process worker rotates up to 64 runnable IDs in memory. An
instance waiting for a Work or model decision leaves the runnable set
until its dependency changes. The worker rechecks state, permissions and
ownership in PostgreSQL before advancing. An invalidation cannot authorize
an action. Claims, terminal results and existing idempotency keys survive restarts.

For file-backed inference attempts, the writer publishes the durable sequence
to a bounded memory window after flushing the journal. Subscribers can replay
by attempt and sequence from disk. Control changes and committed results wake
readers independently of text. Nonempty pages retain access and stop checks.
Resuming observation never reissues the provider call.

No extra database objects, startup synchronization or external services are required.
