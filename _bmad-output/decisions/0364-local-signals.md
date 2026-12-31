# 0364 — Local signals

Accepted 2026-12-30. Supersedes [0341](0341-dream-event-delivery.md).

Use direct calls for ordinary processing within a module. Where modules need
to communicate without importing one another, the emitter owns a typed Events
instance and string constants of the form module.event_name. Subscribers use
the same constants. Dispatch takes a snapshot and invokes every subscriber
synchronously with a shared payload. Unsubscription affects future emissions.

There is no event database, queue, replay, priority or condition evaluation.
Startup wires subscriptions. The domain owns compatible actions and any saved
preferences. A subscriber can request work from Dream, which owns scheduling.
Durable business operations, cache coherence and interprocess notifications
retain their existing transaction boundaries. The retired pilot no longer
dispatches rules or pending deliveries.

## Agent lifecycle and skill assignments

On 2026-12-31, Agent adopted local signals for creation, profile changes and
archival through HTTP and delegated administration. Skill subscribes once at
startup. When an operation needs the catalogue lock before locking an agent
row, a preparation signal preserves that ordering.

These signals describe changes inside the caller's transaction. Subscribers
register their SQL effects synchronously on the event. Agent then awaits them
on the same connection before continuing. A failure propagates to the caller
and rolls back the operation. Only committed changes reach external observers.

## Agent creation and Goal

On 2026-12-31, the HTTP and delegated creation paths began emitting the same
creation signal after the agent and its team memberships are inserted. The
event identifies the new agent and the operator who created it. The operator
can differ from the assigned manager. Skill initializes assignments and Goal
provisions the weekly retrospective, tracking document and plan. Both use the
creation transaction. Agent has no dependency on Goal.

## Agent configuration and projections

On 2026-12-31, the Agent boundary was narrowed to agent records and their
configuration. Document handles access changes on creation, transfer, membership
changes, team retirement and archival. Memory queues profile changes and
invalidates team access in the same transaction. The batch signal for profiles
also covers title and group changes and runs after service provisioning on
creation. Subscribers run in registration order. A failed operation rolls back
the entire write.

The server supplies the profile and voice catalogue and portrait resolver.
LLM owns profile validation, label lookups and analysis model selection. FileShare
resolves external portrait resources and checks ownership with Document when
needed. Agent verifies the approved digest before publication. Inference owns
journal queries for document usage. Cross-module HTTP tests live in the server
suite, separate from Agent unit tests.

Services subscribes to `agent.created` for mandatory accounts in the original
transaction, including delegated creations. For HTTP creations only, Console
reserves its optional account on `agent.http_created` and returns a future
that the transaction owner runs after commit. Connection contributes its
cache invalidations on `agent.invalidating`. Services routes delegated account
requests to Connection. Agent retains profile, title and team operations
and checks the manager's access to the target.
