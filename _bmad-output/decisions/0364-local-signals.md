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
