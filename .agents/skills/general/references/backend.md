# Backend persistence and background work

## Backend

- Use Axum, SQLx and the existing Rust domain interfaces. Keep PostgreSQL changes
  in the owning Rust module and exercise persistence with disposable PostgreSQL.
- Follow the [schema conventions](directives.md#architecture) for new columns.
  Use an auto-incrementing integer or a UUID as the primary key. Reserve `_id` for
  real foreign keys of the same type as the referenced primary key. Give external
  references an explicit name such as `external_reference`. Preserve existing contracts.
- Business logic belongs in domain functions/services; routers validate, authorize,
  and delegate.
- Protect endpoints with the existing RBAC mechanism and test denials as well as successes.
- Use `tracing` for the Rust server.

## Backend entity access and memory

Keep SQL in the owning domain's persistence layer. Reuse its public interface
across HTTP, workers, tools and bridges, including for large searches
([0349](../../../../_bmad-output/decisions/0349-domain-entity-stores.md)).
SeaORM shares the SQLx pool. Keep atomic operations in the caller's transaction.
Decide with the user, module by module, which reads use RAM or PostgreSQL
([0356](../../../../_bmad-output/decisions/0356-seaorm-sqlx.md)).

- For [shared reference data](../../../../_bmad-output/decisions/0354-instance-reference-catalogues.md),
  use one service per concept. Load the complete index on first use, coalesce concurrent
  loads and support forced reload. Share it across the server instance and check each
  caller's rights separately. Keep large searches and pagination in PostgreSQL.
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
