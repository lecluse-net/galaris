# Backend persistence and background work

## Backend

- Use Axum, SQLx and the existing Rust domain interfaces. Keep PostgreSQL changes
  in the owning Rust module and exercise persistence with disposable PostgreSQL.
- A primary key is either an auto-incrementing integer or a UUID. A column whose name ends
  in `_id` is exclusively a real foreign key to another table's primary key, with the same
  type. Identifiers provided by an external system use an explicit name such as `external_id`,
  and never the `_id` suffix on a table that does not carry them as its primary key.
- Business logic belongs in domain functions/services; routers validate, authorize,
  and delegate.
- Protect endpoints with the existing RBAC mechanism and test denials as well as successes.
- Use `tracing` for the Rust server.

## Backend entity access and memory

Follow [decision 0349](../../../../_bmad-output/decisions/0349-domain-entity-stores.md).
Each domain supplies its entities through one low-level service facade. Reuse it across
HTTP, workers, tools and bridges. Keep SQL in the owning domain's persistence layer.
High-level code should rarely need SQL, even for searches over large collections.

- Cache small, bounded reference data and configuration in shared Rust memory by
  default. Load on first use, support forced reload and coalesce concurrent misses.
  Avoid catalogue preloads at startup and duplicate copies per user or session.
- Keep compact state and control signals for active executions independently of browser
  sessions. Persist durable transitions, recover on restart and release finished entries.
- Bound both entry count and retained bytes. Keep document, memory item and file lists,
  large payloads, histories and plaintext secrets out of shared stores.
- Publish only committed changes. Invalidate across instances and on listener recovery.
  Preserve transaction-local reads, authorization, revocation, lease checks and isolation.
  Never let a late load restore an obsolete value.
- During migration review every file and consumer of each module. Record cache scope,
  exclusions, bounds and before/after query counts in the
  [backend inventory](../../../../_bmad-output/audits/optimisation-generalisee/facades-backend.md).

## Waiting, signals and restart

Follow [decision 0348](../../../../_bmad-output/decisions/0348-worker-wakeups.md) for all background
work. Preserve existing behavior through interruptions, including Work and Process controls,
callbacks, stream replay and resumptions after a server crash.

- Persist state changes and wake conditions. Publish committed events to the shared
  listener. Subscribe before discovery, coalesce bursts and wake the affected jobs
  by identity. Sleep until a signal or the next real deadline.
- Reserve polling for a demonstrated need. Document what cannot emit a signal, the
  recovery bound, the cadence and when polling stops. Never scan an idle queue in a
  tight loop. A retry or lease deadline can use a timer without a periodic SQL query.
- Reconstruct pending work from durable state at startup and after a missed signal,
  listener reconnection or queue overflow. Recheck ownership, permissions and revision
  before acting. Replays must preserve terminal states and avoid duplicate effects.
- Exercise restart, lost and duplicate events, cancellation, pause and resume as applicable.
  Measure idle and active database calls. A lower query count must preserve recovery.
