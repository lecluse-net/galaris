# 0349 — Domain facades and bounded server memory

Accepted on 2026-12-20.

## Context

Repeated settings reads, copies of reference data and independent SQL in consumers
make database load grow with the number of workers, clients and operations. A Rust
server can share the same objects across tasks for its lifetime. During an online
handover two processes can coexist, each with its own memory.

## Decision

The owning domain exposes one low-level service for reading, searching and changing
its entities. Reuse its public Rust API where it already exists. Keep queries and
materialization behind that boundary. HTTP handlers, application workflows, tools
and bridges supply identity and scope and use the same service. Keep indexed searches
and pagination in PostgreSQL for large sets. Pass the caller's transaction through
when consistency or locks depend on it. Avoid per-row lookups and unchanged writes.

Cache every small, bounded and safe representation by default. Populate on demand
on the first authorized read. Share immutable values or handles across callers,
coalesce misses and support explicit invalidation followed by a fresh read. A cache
must have an owner, key, size and lifetime bound, a list of writers, a recovery path
and a reason for any bypass. Count retained bytes as well as keys, including nested
objects. Never cache arbitrary request keys, failures or secrets. Bypass oversized
values. Use domain-specific stores without a new server, dependency or universal ORM.

Share canonical metadata once per database and process. Restrict private material
to the relevant principal, account and context. Resolve current rights on access.
Never reuse one user's authorized response for another. Keep connection state scoped
to its session. Evict inactive user entries and drop obsolete references on revocation.

Keep compact state, handles and control signals for all executing Works, Process runs
and other active jobs. Waiting jobs need only a durable reference and wake condition.
Bound live sets through existing admission limits, release terminal state and never
evict a live owner silently. Keep histories, document, memory and file collections,
media and stream bodies outside these stores. Preserve file replay and scheduled
recovery under [decision 0348](0348-worker-wakeups.md). Use committed events and
the next real deadline for waits across all domains. Document any necessary polling,
its recovery bound and exit condition. Test restart with pending work before relying
on the memory path.

## Consistency and recovery

PostgreSQL owns durable changes, revisions, uniqueness, leases and terminal results.
Commit before publishing or invalidating local values. Relay changes to other instances
through existing transactional notifications. Invalidate before waking consumers.
Discard obsolete loads, bypass disconnected caches and recover on resubscription.
Never use an invalidation as authorization. Preserve fresh transactional checks for
permissions, revocation, accounting, claims and irreversible effects. Direct maintenance
writes require an explicit invalidation or restart. Rebuild live execution state from
durable records after restart without loading the complete history or every catalogue.

When a discovery checks many tools against the same facts, group reads within
that discovery under the caller’s existing locks. Keep the scope narrower than
the transaction. A second discovery in the same transaction must see changes
made by its caller. Check permissions again at approval and execution. A
capacity hint can postpone work but cannot authorize a dispatch.

## Rust implementation

Each owner declares its immutable projection with `core::store::Store`. The loader
uses the application pool, outside any caller-owned transaction. Supply a closed
key space, a maximum number of slots, a byte budget **per slot** and a function
that charges the key and retained allocations. Oversize replies remain usable
by their callers. A full store evicts its oldest idle slot or serves an uncached
read when every slot is busy. Settings use the same generation boundary for
grouped scalar reads. An active execution keeps its own handles and deadlines
separately so catalogue eviction cannot discard work.

The existing PostgreSQL listener attaches these generations to the active
server pool. The settings and reference stores detach on disconnect. The first
reader after invalidation starts a new generation. A loader that completes on
a detached generation retries. Standby and draining pools bypass retention.

Register each writer, including cascades and imports. For typed facts,
`app::signals::Changes` coalesces the affected tables for the outer transaction.
For other writers, use `core::store::commit` or stage the notice inside the
transaction and invalidate locally after the custom commit succeeds.
PostgreSQL carries table names only. A successful DbAdmin convergence requests
a full reload on demand. A dry run and rolled-back operations publish nothing.
For maintenance, `core::store::invalidate(pool, tables)` affects one process.
The same table list in a transactional `reference.invalidate` notice reaches
the other listeners. An empty list means all reference stores.

## Adoption

Migrate one owner and its callers together. Inspect each source file, including SQL
resources, background tasks and adapters. Compare cold, warm and concurrent reads,
unchanged writes and retained memory on the same fixtures. Verify rollback, revocation,
forced reload, late responses, loss of notifications, isolation and restart where relevant.
The [inventory](../audits/optimisation-generalisee/facades-backend.md) distinguishes
candidate representations from verified migrations.
