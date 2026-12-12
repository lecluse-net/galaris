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

Standard deployment uses fixed coexistence. Nginx and Vite route the methods and
paths in `front/coexist-routes.conf` to `rust-backend`. These include account,
authorization, team, harness configuration, contact, topic, personal model
preferences and budget operations.
Python `backend` serves the remaining routes, WebSockets and background jobs.
It relays committed Memory invalidations from Rust after checking each recipient's
current access. The native indexing worker runs only in the standalone server.
During an update, Rust receives the same Memory and FileStore storage roots as
Python for durable deletion and cleanup. A private tmpfs owned by the runtime
UID holds temporary Claude workspaces. Both APIs mount the executor control
directory read-only and use its reserved group. The Rust service has no mount
for the executor registry, host keys or home directories.
Both database targets use the same provider catalogue. ChatGPT connections
are unique per assigned owner and share one admission limit across workers.
Other catalogue providers retain their global uniqueness. The transition keeps
the existing provider index migration and its postcondition.
Public readiness requires both backends. On failure of a Rust route the proxy does
not retry on Python.

An existing source installation can explicitly run the standalone application
with `make start-rust-only`. The override removes the Python API service and
assigns its frontend network aliases to the standalone Rust server. Both proxy
destinations then reach the same server, including Socket.IO and the public
readiness check. The installed Python image still supplies one-off preparation
commands for storage and configuration. Rust DbAdmin retains the coexistence
catalogue and signing key. The regular `make start` rebuilds the standard stack
through the update workflow. Immutable releases keep their paired images.

This option supports qualification of individual journeys. Finish active
Python jobs before switching. The native worker cannot take ownership of
arbitrary Python checkpoints or replay effects whose outcome is unknown.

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

The neutral execution contracts and inference stream live in `app.harness`.
Consumers import these contracts directly from `app.harness`.
An agent stream identifies the logical call, the admitted attempt and its local
sequence. A physical model call has its own identifier and accounting. A
standalone inference has no agent parent. Work and Conversation keep control
of authorization, business settlement and delivery. A provider tool proposal
does not attest that an effect occurred.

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
