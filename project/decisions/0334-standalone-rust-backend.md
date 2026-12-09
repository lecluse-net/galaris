# 0334 — Standalone Rust backend

Status: Accepted

Galaris develops the new backend in `back-rust/` as an independent Rust application
using Axum and Tower. The Python backend remains the reference for external behavior
while Rust reaches parity by independently testable journeys. Modules retain the
`core`, `app` and `bridge` layers. Each module owns its Rust data models, privileges,
and DbAdmin contributions. Compiled model metadata supplies the target schema to
the Rust DbAdmin. Its PostgreSQL engine compares catalogues directly and exchanges
declarative DDL as JSON. Unicaen BddAdmin is the functional reference for this engine.
Rig Core is the target LLM integration.

Standard deployment uses fixed coexistence. The Rust `rust-backend` service serves
the qualified Dashboard, Onboarding, Incident, n8n setup and health routes. The
Python `backend` service keeps the other routes, WebSockets, workers and data mounts.
Public readiness requires both backends. On failure of a Rust route the proxy does
not retry on Python.

Only native Rust DbAdmin, using its coexistence catalogue, converges PostgreSQL schema,
migration actions, reference datasets and privileges. It runs from the candidate image
after application traffic stops and before either API starts. Exact-image bundles must
include both backends. Neither an old environment selector nor the Python entrypoint
can select another convergence engine. Historical fixture images can populate their
own databases using their original tooling. Recovery uses a verified pre-upgrade backup
and matching images and files, never an old backend on a migrated database.

Tests use an independent Compose project and disposable PostgreSQL, so qualification
can run concurrently with the live development stack.

Rust readiness checks PostgreSQL connectivity. Account cutover has its own HTTP
qualification with `make tests-rust-auth`. Both runtimes use the same persistent
signing key, account records, refresh-session families, and hashed API tokens.
The test populates these through Python before running Rust DbAdmin and switching
the client to Rust. It exercises continuation and revocation without reissuing
credentials. This journey does not qualify the whole application or a full schema rollback.

The Rust Socket.IO layer uses the same bearer authentication as REST. Subscriptions
and room membership only narrow the audience. The resource owners supply the policies
for selecting rooms and recipients from current PostgreSQL state. Native Messenger
publishes Chat message invalidations on transaction commit. It never publishes message
content through the notification channel. The Socket.IO test covers polling and
WebSocket, revoked sessions and API tokens, room grants and real message delivery.
Other real-time event producers require their own migration and qualification.

Console administration uses the same Connection records and encrypted SSH
credentials in both backends. The Rust backend verifies the configured SSH
host key before authentication. Embedded account management uses the existing
`ssh-executor` control socket and its reserved group. External native helpers
reuse the signed `galaris-exec` release protocol and the same credential
table, with a staged signing key committed before transfer. Code owns the
shared runtime lock and browser lease invalidation. The protected MCP dispatch
and Code browser proxy still require their own migration and qualification.

The executor reconciles its traversable public-key directory from the persistent
registry. SSH users never gain access to the private registry or host key.

File Share owns the HTTP projection of `console://`. It selects the agent's
active connection and keeps file privileges separate from Console
administration. Console owns SFTP, Git discovery, and the persistent operator
log. Its terminal-receipt reader uses SFTP only. It never uses the helper's poll
entry point, which may dispatch a prepared operation. The separately packaged
legacy cleanup adapter is used only for the old, per-SSH-account installation.
