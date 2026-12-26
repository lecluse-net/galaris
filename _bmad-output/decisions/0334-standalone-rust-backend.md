# 0334 — Standalone Rust backend

Status: Accepted

Galaris develops the new backend in `back/` as an independent Rust application
using Axum and Tower. The Python backend remains the reference for external behavior
while Rust reaches parity by independently testable journeys. Modules retain the
`core`, `app` and `bridge` layers. Each module owns its Rust data models, privileges,
and DbAdmin contributions. Compiled model metadata supplies the target schema to
the Rust DbAdmin. Its PostgreSQL engine compares catalogues directly and exchanges
declarative DDL as JSON. Unicaen BddAdmin is the functional reference for this engine.
Rig Core is the target LLM integration.

The image build normalizes module SQL once against an isolated PostgreSQL 17
catalogue in public. This keeps PostgreSQL's interpretation of expressions,
constraints and routines without requiring CREATE SCHEMA on the installed
database for model comparison. The runtime verifies the packaged reference
against the model declarations and stages nullable columns in memory.
If the packaged reference is unusable, synchronization recompiles the models
in a rollback-only schema. Archive schemas remain the responsibility of individual
migrations.

Synchronization is unattended. It preserves local additions and reconciles managed
definitions against the live catalogue. A column that cannot become mandatory stays
nullable with a warning and is retried at the next synchronization. Datasets and
reconcilers retain their dependency ordering. Transfers must still prove that data
can be retired safely. Run logs record success and failure independently of the
transaction outcome. Online compatibility depends on the live model comparison.

The build reference does not pin the runtime PostgreSQL version. Embedded
installations use PostgreSQL 19 with the volume mounted at `/var/lib/postgresql`.
External deployments support PostgreSQL 17, 18 and 19. All require pgvector.
An offline update migrates managed 17 and 18 clusters with pg_upgrade in copy mode.
The old files remain on the same volume. An atomic rename publishes the completed
cluster before Compose activation and DbAdmin synchronization. The updater
does not change external database server versions.
The restore rehearsal exercises DbAdmin convergence and API access on all three versions.

Standard deployments use one Rust server for HTTP, Socket.IO and background
jobs. Both Vite and Nginx route directly to Rust. The proxy has no route
to a Python application. The offline Compose model retains historical
mount declarations for existing installations and migration diagnostics.
During an update, Rust receives the same Memory and FileStore storage roots as
Python for durable deletion and cleanup. A private tmpfs owned by the runtime
UID holds temporary Claude workspaces. Both APIs mount the executor control
directory read-only and use its reserved group. The Rust service has no mount
for the executor registry, host keys or home directories.
Both database targets use the same provider catalogue. ChatGPT connections
are unique per assigned owner and share one admission limit across workers.
Other catalogue providers retain their global uniqueness. The transition keeps
the existing provider index migration and its postcondition.
Public readiness checks Rust alone in a standard deployment. No request is
retried on Python.

Fresh source installations use `make start` after configuration.
The installer checks for an empty database, fresh storage and a new Compose
project. Rust DbAdmin prepares storage and verifies internal credentials
before opening the application. The Rust build reads its bundled skills
and service catalogue from `back/assets/`.

On an existing source installation, `make start` detects coexistence and
initiates the switch. The override removes the Python API service and
assigns its frontend network aliases to the standalone Rust server. Both proxy
destinations then reach the same server, including Socket.IO and the public
readiness check. The switch takes the installed Rust companion's numeric UID
and GID and validates the shared configuration and existing mounts with the
candidate Rust image. Missing storage or insufficient permissions stop the
switch before application shutdown. Legacy companions running as nobody
require their installed offline image to resolve the original data owner.
Rust DbAdmin retains the existing catalogue and signing key. Both `make start` and `make restart` identify the
installed standalone services by their deployment labels. They reuse those
containers and fail on an inconsistent deployment. Operators can rebuild
with `make update`. Immutable releases require standalone qualification.

Standalone backup and restore use the installed Rust server as the source
of database settings and the installed SSH executor as evidence of the
shared data root. The installed Rust image supplies the offline archive
commands and PostgreSQL clients. Resuming a backup restarts only the previously
running services without activating the Python API. Restores stay offline.

In standalone mode Rust also owns hourly reconciliation of legacy Chat
attachments. The standalone storage overlay gives the installed runtime
write access to the existing Chat volume.

This option supports qualification of individual journeys. Finish active
Python jobs before switching. The native worker cannot take ownership of
arbitrary Python checkpoints or replay effects whose outcome is unknown.

The standalone server publishes the public OpenAPI contract and Swagger UI
without a running Python application. The contract in
`back/core/http/openapi/public.json` starts from the reference API
at `7bd5bef2`. Changes to request or response formats must update this file
and the relevant consumer tests. At startup the server matches each operation
against the assembled router without invoking its handler. It removes missing
methods, mismatched path templates and unreferenced schemas before caching
the result. This check covers route availability only. Authorization,
persistence and response formats require separate functional tests.

Only native Rust DbAdmin, using its coexistence catalogue, converges PostgreSQL schema,
migration actions, reference datasets and privileges. It runs from the candidate image
after application traffic stops and before either API starts. Exact-image bundles must
include the qualified Rust image. Neither an old environment selector nor the Python entrypoint
can select another convergence engine. Historical fixture images can populate their
own databases using their original tooling. Recovery uses a verified pre-upgrade backup
and matching images and files, never an old backend on a migrated database.

DbAdmin derives work from the current schema and data. Action handoffs
live in memory for the transaction. The engine writes outcomes to logs and
keeps no run tables, action receipts or migration archive in PostgreSQL.
Full synchronization retires the legacy journal and `galaris_migration`.

Tests use an independent Compose project and disposable PostgreSQL, so qualification
can run concurrently with the live development stack.

Rust readiness checks PostgreSQL connectivity. Account cutover has its own HTTP
qualification with `make tests-rust-auth`. Both runtimes use the same persistent
signing key, account records, refresh-session families, and hashed API tokens.
Since [0343](0343-retire-python-server.md), an isolated client writes synthetic
records in that format before Rust DbAdmin runs. It exercises continuation and revocation without reissuing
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
