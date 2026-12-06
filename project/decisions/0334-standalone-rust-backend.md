# 0334 — Standalone Rust backend

Status: Accepted

Galaris develops the new backend in `back-rust/` as an independent Rust application
using Axum and Tower. The Python backend remains the reference for external behavior
while Rust reaches parity by independently testable journeys. Modules retain the
`core`, `app` and `bridge` layers. Each module owns its Rust data models, privileges,
and DbAdmin contributions. Compiled model metadata supplies the target schema to
the Rust DbAdmin. Its PostgreSQL engine compares catalogues directly and exchanges
declarative DDL as JSON. Unicaen BddAdmin is the functional reference for this engine.
The running Python backend uses its current DbAdmin implementation until the Rust
upgrade and rollback paths are qualified. Rig Core is the target LLM integration.

`BACK_MODE` selects the backend for the whole application instance. It defaults to
`python`. Both modes use the Compose service named `backend`. Make recreates the
backend on a change of mode. Tests use an independent Compose project and a disposable
PostgreSQL database, so qualification runs concurrently with the live development stack.

The initial Rust image serves HTTP health probes and checks PostgreSQL connectivity.
Its readiness describes this scope. Schema convergence, application APIs and the upgrade
and rollback path require separate qualification before a production cutover.
