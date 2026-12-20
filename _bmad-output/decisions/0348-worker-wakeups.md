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

Treat any stream frame that can trigger an external action as a handoff. Some
SDKs dispatch tools on the end of a content block. Persist the proposal and
the provider call outcome before releasing that boundary. Keep earlier text
streaming, bound any held suffix and discard incomplete proposals on interruption.
A pending approval releases the transaction and waits for a decision, cancellation
or expiry. Recheck the live grant when execution resumes.

No extra database objects, startup synchronization or external services are required.

## General waiting and recovery contract

Extended on 2026-12-20 to all backend domains.

Each wait has a durable condition, an event producer and a consumer. Record the
state change with its wakeup in the same transaction. Subscribe before inspecting
existing work. Route identifiers to bounded in-memory sets and merge repeated
signals. Recheck the latest state at admission. Wait for a signal, shutdown or
the nearest real deadline, including retries, delayed starts and expired leases.
Changing a deadline must wake a worker sleeping on the previous value.

Signals can be lost when a server stops. Rebuild only pending work on restart,
after a listener gap and when a bounded set overflows. Preserve pause, cancellation,
ownership fences, replay cursors and terminal results. A superseded or duplicate
notice cannot restart an operation. A cancelled handover must allow the previous
owner to resume discovery. No browser session is required for recovery.

Use periodic reads only for a documented need such as an external system without
notifications, writer compatibility, monitoring liveness or degraded recovery.
Specify the missing signal, interval, maximum detection delay and exit condition.
Keep the fallback bounded and return to event-driven waits when possible.
Measure quiet and active traffic independently. Exercise an abrupt stop, a committed
change while offline, reconnect, burst overflow, repeated delivery and rollback
before declaring the optimization complete.
