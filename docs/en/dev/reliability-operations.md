<p align="right"><a href="../../fr/dev/reliability-operations.md">Français</a> · <strong>English</strong></p>

# Reliability operations

## Schema and topology

See [DbAdmin](dbadmin.md) and [decision 0073](../../../_bmad-output/decisions/0073-operational-schema-and-runtime-limits.md).
Run one active Rust server per installation. Parameter caches and realtime connections are not
distributed. `STAGED` and `DEGRADED` report discrepancies without preventing a usable app from starting.

## Budgets and retention

Advanced Work settings expose `WORK_ROOT_MAX_TOKENS`, `WORK_ROOT_MAX_COST` and
`WORK_ROOT_MAX_SECONDS` (0 disables each limit). They cover a root and its causal descendants,
including retries. Reservations estimate each active phase: a phase may exceed its reservation,
external harness accounting may be incomplete. Enabling `WORK_BUDGET_SHARE_GOAL` shares these
limits across all work items in the same Goal, starting with its first work. Archived work items remain
included; distinct Goals keep separate budgets.
These are admission controls, not provider billing caps. Raising or disabling a limit permits
resumption on the next scheduler pass, within the 60-second admission delay.

The **Usage and budgets** panel loads a snapshot when opened and supports manual refresh.
`GET /api/work/<uuid>/budget` uses the work's management scope. It exposes recorded lineage
usage, active phases, estimated reservations and remaining capacity after reservations.
A `null` limit or remainder means unlimited, never zero available. Viewing it enables no
budget and changes no lease or admission state. Expired leases release their reservations.

Default HTTP quotas (1,000/minute/IP and HTTP path, configurable under **Preferences → System**
through `HTTP_RATE_LIMIT_PER_MINUTE`) run after modular route resolution, before
authorization and field validation. Each login endpoint retains its explicit 10/minute/IP
quota. Storage remains local to the worker; quota tests explicitly enable it. Proxy-header
trust is a deployment concern: keep the backend behind its trusted proxy without untrusted
direct access.

`WORK_SCHEDULER_FAIRNESS_SECONDS` promotes old work items ahead of new requests. Zero preserves
existing priorities. `WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER` limits simultaneous phases across
all agents of an owner (0 disables it). Transaction locks protect lease reservations; expiry
releases capacity. Excess work items wait at least five seconds, preserving their phase and results.

`INCIDENT_TRACE_RETENTION_DAYS` defaults to zero. Positive values permit hourly batches of
at most 100 eligible diagnostic payloads. Incident rows remain available.

LLM stream events expire ten minutes after the call and its durable attempt, if any, have closed.
The periodic job works in batches of up to 5,000 events and saves the first useful output
timestamp before removing them. The durable terminal result remains available.

Diagnostic call details expire after seven days. Set `LLM_TRACE_RETENTION_DAYS` to 1 through 6
to shorten that period. Each pass processes up to 100 calls and keeps the first 500 characters
of each call's `prompt` field. Costs, tokens and durations stay in `llm_calls` and remain
available to reports after manual archiving. The call detail view keeps each
tool's name, status and available timestamps. Retention removes tool arguments and result contents.
Diagnostic details needed by active work items,
conversations, processes and inferences remain available while that work needs them. Retention
preview reports eligible calls without changing their data.

## Signals and diagnosis

`runtime_event_loop_lag_seconds` records event-loop lag.
`scheduler_periodic_*` metrics record maintenance duration and failures.
Readiness exposes `loop_lag_seconds` and `monitor_age_seconds` for diagnosis. A delayed tick
alone does not change readiness. A stopped supervisor makes the service unavailable.
When work waits despite available workers,
inspect leases, budgets and harness limits. Investigate repeated maintenance exceptions and
provider availability. Do not automatically replay external effects to clear a health signal.

Initial startup uses `work_objective_preparation_seconds`, `work_admission_seconds` and
`work_initial_queue_wait_upper_bound_seconds`. Histograms are emitted at the first claim when
the corresponding boundaries were recorded. Every Work source now records enqueue, while
conversation admission additionally measures preparation. The last interval includes
persistence before commit and any pause before the first claim: it is an upper bound, not
evidence of scheduler saturation. Retries and historical work items without measurements are excluded.
The previous `work_queue_wait_seconds`, based on `updated_at`/`created_at`, is no longer emitted;
update dashboards without mixing the two series. Work and round details retain these measurements
across restarts, independently of Logfire availability.

`Work.lifecycle_timing` separates queue time, leased processing, user pauses, external waits
and backoff, including a breakdown by phase. Historical work items recover processing timestamps
from `llm_calls`; a historical commit time cannot be reconstructed exactly without a recorded
trace. Dispatcher costs are projected from persisted calls even when a truncated response
forces a fallback decision. Repeated updates count one call once; subscriptions retain zero
billed cost. File writes to Messenger record a receipt after upload. Final notifications match
the exact URI and destination and do not resend an already delivered image.
Successful results from the common inference facades use the same accounting, preventing
objective preparation from replacing a known cost with a local estimate.

Conversation deliveries and Work/Process notifications in `UNKNOWN` can be resolved in the round
detail with evidence and edit privileges within the agent scope. Decisions are recorded per
attempt; active leases and stale attempts cannot be resolved. Resolution sends no message and
replays no work. Check the destination before marking delivered or skipped;
uncertainty does not justify automatic redelivery.

### Verification by transport

This inventory describes the implemented adapters, not every theoretical provider API feature.
Matching message text alone is never a receipt: legitimate sends may have identical content.
Preserve the remote identifier and destination when available.

| Transport | Send key reusable after restart | Available lookup | Handling `UNKNOWN` |
|---|---|---|---|
| Internal Chat | Local canonical journal; no send key in the Messenger contract | Persisted messages and round links | Verify the durable message and destination before resolving |
| Matrix | No: each call generates a fresh `txnId` | Paginated history and event identifiers | Verify remotely; do not call `send_to_room` to search for a receipt |
| Nextcloud Talk | No durable send key in the adapter | Paginated history; file lookup by unique DAV name | Verify remotely and record evidence |
| OneBot | No durable send key in the adapter | Recent history depending on implementation, without a durable cursor | Absence from a limited window does not justify resending |
| Telegram | No durable send key in the adapter | Local journal; no remote history through this adapter | Verify in the destination client |
| WhatsApp | No durable send key in the adapter | Local journal; no remote history through this adapter | Verify in the destination client |

Matrix deduplicates a given remote transaction, but generating a new key on each call does not
provide idempotent crash recovery. Current adapters offer no reliable lookup by a persisted send
key that would permit general automatic reconciliation. Human resolution preserves uncertainty
until evidence is available.

## Browser validation

`make tests-e2e ARGS='--repeat-each=3'` runs the same scenarios on Chromium, Firefox and
WebKit without automatic retries. The PWA test enables the real service worker and replaces
the shell in a volume dedicated to that run; other scenarios block workers to isolate their
contract. Each browser owns its Compose stack, database and PWA volume; the three stacks
run in parallel with one worker each. `--project=chromium` selects a single stack.
Group logs remain under `artifacts/e2e/galaris-e2e-group-<run>/`, with traces in the individual
stack directories. The E2E composition shortens conversation recovery polling to one second;
locks, leases, wakeups and execution remain real. Production polling is unchanged.
Components use four workers with browser contexts and HTTP fixtures isolated per test.
`make validate` retains every gate and runs each journey once on each of the three browsers.
`make validate-stability` repeats journeys three times per browser to detect instability.
Normal validation has a two-hour deadline and stability validation four hours: exceeding it stops tests, cleans up their environments
and reports an incomplete result. Set `VALIDATION_TIMEOUT_SECONDS` to explicitly adjust it.
Backend coverage alone took about 45 minutes on the 0.3 corpus; the deadline also includes
setup and the executor checks that follow the parallel suites.
Automatic CI keeps quick checks. Full suites require **Quality → Run workflow → full**
on GitHub or `FULL_FUNCTIONAL=true` in a manually started GitLab pipeline: 90 minutes for
backend and components, one E2E pass per browser (a four-hour ceiling), and stability
repetitions only on request. Sequential release-bundle qualification keeps its three-hour ceiling.
To verify recovery after interrupted deletion, run
`make tests ARGS=postgres_storage_purges_only_committed` on disposable PostgreSQL.
Validation runs backend, components
E2E and mutations concurrently after static checks. Mutations use their own disposable
source copies. It waits for every suite, propagates failures and
still rejects a changed snapshot.
`GALARIS_E2E_DEBUG=pw:browser make tests-e2e` enables browser process diagnostics.

On Linux, WebKit uses its official GTK port through Xvfb. Headless WPE build 2336
(Playwright 1.62.1) intermittently crashed during MFA input, including with tracing and
the card backdrop filter disabled. Its protocol reports `crashed: true`.
WPE has not been requalified with later versions. GTK retains the same actions, assertions and tracing; this coverage
does not replace testing on real Safari/iOS devices.

The shared E2E and Vue component runner and its browser image use matching Playwright 1.66.1 versions. This includes
the [WebKit service-worker offline fix](https://github.com/microsoft/playwright/pull/42894).
The PWA journey retains its offline loading, cache update and authenticated conversation
preservation assertions.

Chat catches up on missing HTTP projections while its visible response remains provisional,
then stops at convergence or store shutdown. Without notification permission, it neither
waits for a worker nor queries the native push service. Authorized subscriptions are still
restored.

### Mixed traffic on a disposable stack

`make tests-e2e ARGS='--project=chromium --config=agent-load.config.mjs agent-load.spec.mjs'`
runs the 30 and 50 user scenarios sequentially. Each user opens a Chromium session.
Three probes measure time to first visible text in Chat. The other sessions keep the
inbox open while the API handles conversations, Work creation, document reads and stops.
The model provider is simulated on the internal network.

All sessions share one IP. Chat clients wait three seconds between turns to allow
for timeline reads within the per-route quota. Document clients wait half a second
and retry a rate-limited read once after the server's delay. Latency includes that wait.

Setup respects the retry delay returned by the login service. The 90 second window
starts after subscription. Look for the `agent-load` attachment in the Playwright report
and the `AGENT_LOAD` line in the log. Compare percentiles and backlog at the end of the
window using the same build profile and comparable resources. Drain time is measured
separately. A value of `worker_slots: null` means Chat has no equivalent global limit.

In the report, `traffic.limited_routes` groups browser 429 responses by method
and path, excluding query parameters. `traffic.document_rate_limits` separately
counts rate-limited initial document reads by the API client.
`reads_per_chat_event` divides observed reads by the number of WebSocket chat
messages received during traffic and drain. This average includes reads caused by
other actions. Compare `completed_at_window_end` and `backlog_at_window_end`
with their post-drain values to track mission progress.

### Simulated provider credits

`make tests-e2e ARGS='--project=chromium provider-usage.spec.mjs'` uses the
disposable stack’s internal network. OpenRouter and ChatGPT names resolve to
the browser’s HTTPS simulator. The test server receives only the temporary
authority’s public certificate. A synthetic ChatGPT session exercises quotas
without running a real OAuth login.

## Release and rollback

### Publish sources

Only security gates source publication: `make release-check RELEASE_REF=<commit>` requires
successful Security for that exact commit, then a fresh scan of its committed sources.
HIGH/CRITICAL vulnerabilities, including unfixed findings, detected secrets and SAST errors
block publication. Security runs only source and image scans; restore and runtime tests
remain in optional functional qualification. Failed, cancelled or pending Quality does
not prevent source publication. Functional results remain visible without being reported
as passing.

After checking security for the final code, move prepared notes from `Unreleased` into a dated version
section in `CHANGELOG.md`, then prepare and commit the documentation. Advance `main` and push
the matching tag without a `v` prefix, for example `0.3.0`. The **Publish release** workflow
checks that format, extracts notes from the section and creates the GitHub release using the
repository token. An existing publication remains unchanged on retry; never move a published
tag. This publication provides source archives. Image qualification and deployment use the
separate procedure below. If automatic triggering did not occur, select **Run workflow** on
**Publish release** and enter the existing tag; no tag recreation or movement is required.

### Build and qualify images

`make build-release RELEASE_REF=<commit>` archives a commit and exports five production images:
Rust server, frontend, Browser, SSH and Code executors, to `artifacts/releases/<commit>`.
Uncommitted changes are excluded. Base images use digests;
system packages are resolved at build time. Promote the same images without rebuilding; a bitwise
reproducible rebuild is not promised.

An image rollback cannot undo destructive schema contraction. Verify schema compatibility first;
otherwise restore the database, files and keys together.

On standalone Rust installations, version 3 evidence binds the previous and candidate
Rust digests. Chromium, Firefox and WebKit connect to the bundle's frontend and
server. They reopen a pending approval, create a task and receive the Work result
through Socket.IO. The test checks the database effects and receipts. The bundle exports five production images in `images.tar.gz`.

The pipeline runs the Rust image's `galaris-backend release` CLI with networking
disabled. Rust handles all evidence generation and verification.

| Internal command | Role in the workflow |
|---|---|
| `record-upgrade` | After the migration and restore rehearsal, `make tests-upgrade` records image identities and test provenance in `UPGRADE_QUALIFICATION.json`. This invalidates any previous qualification of the bundle. |
| `check-upgrade` | Before running tests, `make tests-release` verifies convergence and restoration results and checks the image identities required by the bundle format. |
| `qualify` | After standalone server checks, browser workflows and image checks, `make tests-release` binds `QUALIFICATION.json` to the tested images and the digest of the upgrade evidence. |
| `promote` | Deployment, backup and restore verify the evidence, installed images and effective Compose configuration. |

Tests in `back/core/release/tests.rs` cover rejection of evidence changed
after qualification, replaced images and inconsistent Compose settings.
Diagnostics identify the affected setting without revealing its value.

To qualify Rust, pass immutable `UPGRADE_PREVIOUS_RUST_IMAGE` and
`UPGRADE_CANDIDATE_RUST_IMAGE` references and the bundle directory
`UPGRADE_EVIDENCE_DIR` to `make tests-upgrade`. After repeated synchronization
and rollback, run `make tests-release` with that directory in `RELEASE_DIR`.
`UPGRADE_FROM` remains a source regression test without image qualification.

### Publish and download a server bundle

On GitHub, open **Actions → Release artifact → Run workflow**, select the source reference,
enter the digest of the previously deployed Rust server. Select `publish_to_ghcr`. After
qualification, the workflow publishes the complete bundle to the
`ghcr.io/lecluse-net/galaris-server` OCI package. The job summary records the source commit
and exact `@sha256:…` reference. Desktop installers are published through
[GitHub Releases](https://github.com/lecluse-net/galaris/releases).

GitHub creates the GHCR package with private visibility. To allow anonymous downloads,
make the package public in GitHub Packages settings. For a private package, authenticate
ORAS before downloading.

From the checkout at the source commit shown in the summary, download the bundle into an
empty directory with [ORAS](https://oras.land/docs/installation/) and use the existing
deployment command. Replace `<DIGEST>` with the hexadecimal digest shown after `sha256:`.

```bash
oras pull 'ghcr.io/lecluse-net/galaris-server@sha256:<DIGEST>' --output artifacts/server-bundle
make update RELEASE_DIR=artifacts/server-bundle
```

Keep the complete `RELEASE_DIR` at its original path and the qualified Docker
images. `make update` checks the bundle before stopping services. `make save` and
`make restore` use the binary and PostgreSQL clients from the installed Rust
image. The reference image stays on the qualification host. Allow disk space
for both the archive and extracted images.

## Progress and pressure

Independent measurement jobs run every ten seconds. Labels contain only engine or notification
kind, never payloads, account identifiers or secrets. Initial staging thresholds:

| Metric | Initial threshold | Response |
|---|---|---|
| `process_oldest_pending_seconds` | > 60 s for 2 min | Inspect admission and engine availability; never resubmit an uncertain effect |
| `process_oldest_observation_seconds` | > 120 s for 2 min | Repair the connection and refresh the same run |
| `process_unknown_runs` | > 0 for 2 min | Distinguish observation failure from uncertain delivery |
| `runtime_event_loop_lag_seconds` | > 1 s for 1 min | Correlate CPU and I/O, reduce competing work and restore failed components |
| `work_oldest_ready_seconds` | > 60 s for 5 min | Inspect capacity and occupied agents |
| `work_expired_leases` | Nonzero for two samples | Inspect event loop, pool and scheduler recovery |
| `conversation_oldest_notification_seconds` | > 60 s for 5 min | Verify the destination and resolve with evidence |
| `buffered_io_reserved_bytes` | > 90% of 1 GiB for 5 min | Reduce buffered workload and inspect active operations |
| `db_pool_checked_out / db_pool_capacity` | > 90% for 1 min | Find long transactions before enlarging the pool |
| `db_pool_acquisition_seconds` | p95 > 0.5 s for 1 min | Inspect queueing, connection establishment, pre-ping and timeouts |
| `temporary_filesystem_free_bytes` | < 1 GiB | Free temporary storage before retrying transfers |

Observation age includes runs never observed. Work notification age uses its last update, not
a delivery percentile. The pool histogram measures acquisition including queueing, connection
establishment and pre-ping, labelled `acquired`, `timeout` or `error`. Hourly
`db_relation_storage_bytes` includes data, TOAST and indexes; `db_relation_estimated_rows`
uses catalogue estimates, without scanning payloads. Initial service objectives are HTTP/login p95
below one second excluding providers, admission p95 below 60 seconds excluding quota waits,
and no expired leases under nominal load. These require measurement on the target installation.

The historical concurrency scenario measured p95 latency, resident memory and
WebRTC frames received under load. Measure these again on the target Rust installation.

## Retention and media repair

`GET /api/processes/retention/preview` requires Process administration and global Agent scope.
It describes the next batch without mutation. Purges handle at most 500 runs and 500 events per
run per pass. Refresh tokens expired for seven days are purged in batches of 500; unexpired
tokens retain replay evidence. LLM accounting survives content-trace expiration. Active Work
causal components, unresolved result consumers and undelivered media bytes protect their runs.

`GET /api/processes/runs/<uuid>/export` provides an administrative diagnostic export scoped
to managed Agents. Events use `after_event`/`next_event` cursors and page sizes
10/20/50/100/500 (default 50). Named secrets and download capabilities are redacted, and
payloads remain sanitizer-bounded. This diagnostic export does not replace a complete
database/files backup. Disable retention during a multi-page export to prevent concurrent purging.

For uncertain media delivery, read `GET /api/multimedia/runs/<run>/deliveries`, verify the remote
destination and wait for `delivery_lease_until`. POST to
`/api/multimedia/runs/<run>/deliveries/<receipt>/resolve` with `attempt_number`, `evidence` and
`decision`: `attach` requires an accessible canonical URI whose SHA-256 matches the receipt;
`retry_absent` requires verified absence and no URI. A timeout is not absence evidence. Refresh
the same Process afterwards; repair never generates another media output. Resolution is audited
and idempotent for the same attempt and evidence. Terminal results remain immutable.

## Transfer budgets

Materialization takes a byte limit and a global deadline (120 seconds by default). HTTP counts
decoded bytes; SFTP and Messenger receive the same bound. Mail descriptors no longer download
attachments and may report unknown size. Entire MIME reads are limited by Mail policy and
`2 × requested bytes + 1,000,000` envelope bytes. A small attachment in a larger message can
therefore be rejected. Admission remains reserved until its IMAP thread finishes; a hard socket
read deadline of 120 seconds complements configured connection/operation timeouts.

SDK/base64 buffers use conservative envelopes within a shared 1 GiB budget, at most four
operations and one per operation identity. Multimedia engines reserve 800 MB, so effective
concurrency can be below four. Voice decoding uses the same admission and batches of 50 frames.
The Talk output track admits 100 frames of 20 ms before applying backpressure; barge-in
invalidates the old generation, including blocked producers. This does not cap total backend RSS.

## Consistent backups and recovery objectives

Stop admission and quiesce application and harness writers before capturing the database,
`/data`, keys and external runtime state. `pg_dump` alone cannot atomically snapshot files.
Archive image identities and keys with the protected backup. Initial objectives are zero RPO
for a frozen maintenance window and 15-minute RTO for a small installation, subject to rehearsal
with its real data volume. Scripts report drill duration, excluding incident detection and remote
backup transfer. Rollback restores the schema and files before using old code/images; never
assume an old image tolerates a schema contraction.

`make tests-restore` waits for two independent writers to complete ten document writes
each and record the expected content on disk. It stops the API before dumping and archiving.
Every restored object, SHA-256 and acknowledged write count is verified. Measured RPO applies
to that maintenance boundary; this does not promise atomic hot backup of external providers.

## Code checks

### Frontend loading and agent evaluation

Frontend builds print `frontend_build_bytes` using `scripts/report-build.mjs`: raw and gzip
bytes for eager static JS/CSS imports, separately from all chunks. The HTML editor is
asynchronous: reading a document should not initialize its editing engine. The measurement
excludes fonts and API calls. The service worker retains its full precache, so offline
installation downloads differ from the initial dependency graph.
On update, hashed URLs and Workbox content revisions let the worker reuse unchanged
assets. It installs new assets before replacing the previous worker and preserves offline
support. The first update from a version that renewed every revision may refill the
precache once. The `e2e/specs/pwa.spec.mjs` journey compares asset requests
and transferred bytes in Chromium for the same update with and without reuse.

`startup_by_locale` also includes the selected French or Chinese catalog: distinguish the
static import reduction from startup savings in each language. English remains available
as fallback. `localeCatalogs.ts` selects its messages at build time and generates the other
languages as JSON resources, also precached for offline use. `setLocale` and `applyUserLocale`
are asynchronous: await them before actions that depend on the language. Failed downloads
preserve the current interface and can be retried; late responses cannot replace a newer
selection or another session.

Initial graph budgets are 460,000 gzip bytes in English and 600,000 in French/Chinese.
`npm run build` prints measurements and a warning for each overrun without blocking
image packaging or `make update`. Quality CI and the local static gate run `npm run check:build-budgets`
against the same assets: this strict check fails on overruns. To reproduce locally,
build with `docker build --target build-stage --tag galaris-front-quality front`, then run
`docker run --rm galaris-front-quality npm run check:build-budgets`.
Compilation, typing, lint and invalid artifact errors remain blocking.
These budgets include the selected catalogue; fonts, APIs and precache downloads remain outside this measurement.
The `core/util/facade` surface exposes bootstrap primitives without loading the component
catalogue; the same instances remain available through the root interface.

`route_total_by_locale` measures the static shell and Chat home code, counting shared
assets once. Opening a conversation also loads its message timeline and, when needed,
the work panel. A direct link starts loading the timeline during room lookup.
When comparing versions, also measure the first conversation opening and browser
transfers. The 660,000 gzip byte limit applies to the combined English shell and
Chat route before deferred views. JSON catalogues are included in per-language
measurements and remain bounded by the startup budgets above. `packaged_assets` also
inventories fonts, images and public files, including the ten largest files; these disk sizes
represent neither actual traffic nor the precache alone. To measure cold transfers,
compare Chat home, the conversation opened from that page and the same conversation
opened via a direct link in fresh browser contexts. Keep the data and locale identical,
block service workers for the measurement and count API reads separately.
The legacy streaming scenario in `e2e/specs/chat.spec.mjs` relies on a simulated
`/api/__test` environment that the installed Rust server does not expose.

Socket.IO tries WebSocket first. It can fall back to HTTP long polling if a
proxy rejects the connection. A silent proxy causes the attempt to time out
after four seconds. Automatic recovery then starts with HTTP and the client's
usual timeout. Authentication, subscriptions and reconciliation after connection
loss remain active. Count `/socket.io/` requests separately from `/api/` calls
when comparing traffic. `e2e/specs/session-races.spec.mjs` exercises these paths
against the Rust server.

Chat home and the document library can redisplay a list once within 30 seconds
of leaving. Reopening always reads the server. A relevant event or loss of
connectivity invalidates the list. Consuming or expiring the snapshot releases
its subscriptions. The reader also checks its age in case the tab was suspended
or the clock moved backwards. Document icons stop listening for changes when
the last reader leaves.

Periodic file indexing, Work activity, home activity and Goal settings reads stop
in hidden tabs and resume on return. Events are still handled and a pending request
can finish. Server operations and live communications retain their own lifecycle.

Views tell the calendar and file location stores when they start and stop reading.
Each store retains up to eight inactive entries. The next request refreshes data
that is at least five minutes old, without a timer. A manual calendar refresh
checks the available connections before loading feeds. Connection changes invalidate
affected entries. Only active readers request them again immediately. Access denial
removes the affected data. Session and privilege changes prevent older responses
from restoring it. Routine token renewal preserves reads in the same session.

The topic keyword list occupies at most one 256 KiB memory entry for up to 60 seconds.
Local changes, explicit refresh, window focus and reconnection invalidate it.
Memory reuses the same agent's findings for up to ten seconds during pagination.
Concurrent project catalogue and mail approver directory readers share only the
pending request for their respective list.
The list of dismissed help topics is reused for one minute for the active account.
The next lookup refreshes it after a reconnection or window focus.
The Work panel waits for the initial message page to identify the correct boundary.
It remains available in rooms without messages. It reads the directory only when
work items are assigned to agents.

Home activity reads the managed agent catalogue when a displayed row references an agent.
Visible work items and calls share one Blob URL per agent. Removing an agent's last row
or closing the screen cancels the portrait read and releases its URL, even if the
response arrives late. Reopening reuses session images while the known revision
(`updated_at`) stays the same. The in-memory cache evicts the least recently used
entries above 64 entries or 16 MiB per scope. Unversioned portraits and missing
portraits expire 60 seconds after the server read. Local reuse cannot extend
that time. Mutations, session changes and privilege changes invalidate the
affected images. Chat and agent management use separate scopes. When the current
role's privileges change, other tabs in the session check their own access with
the server before reloading authorized portraits. The signal contains no permissions
or images. Receiving tabs do not rebroadcast it.
A privilege change cancels pending activity reads and rejects their obsolete responses.
Reads restart under the current privileges without waiting for the old response or
the next interval. Closing also cancels these reads.

Heavy readers, editors and previews exported by `core/util`, the Activity and Providers
& models panels, and several Preferences sections load when opened. `defineAsyncView`
preserves Vue props, events, slots and references. After a short wait it displays an
accessible loading state; exposed methods are called only once the real component is
available. Failures offer retry without reloading the page. Some browsers
retain failed module imports, so retry never forces navigation that could discard input.
The English fallback catalogue is merged at build time and immediately available.
French and Chinese load on demand. Each domain keeps its own freshness and context checks.

With `APP_ENV=dev` (passed to the frontend as `VITE_APP_ENV`), PWA caching is disabled,
including static builds. It is also disabled when using the Vite server. The worker
caches no resources and intercepts no requests; activation deletes old Workbox caches
for its scope without touching other caches. It remains registered for push notifications.

In development, Vite also serves `/sw.js` for browsers retaining an older production
worker. This URL returns the canonical worker compiled as a classic script with an empty
precache, then reopens controlled tabs at their current URLs. It preserves the worker
registration and push subscriptions; new pages then use `/dev-sw.js` and hot reload.
Without this compatibility, `/sw.js` returns Vite HTML, the worker update fails, and a
normal refresh can keep displaying the old screen. The browser test
`pwa-recovery.spec.mjs` reproduces this transition with an actual Chromium worker.

The monthly dashboard uses five SQL queries: totals for both months are grouped, agent
statistics are scoped before aggregation, and available months are combined in SQL.
The browser retains at most six visited months for 30 seconds and shares concurrent requests
for the same month. Refresh reads the server and invalidates cached comparisons. Session,
role or privilege changes clear data and discard late responses. The cache stays in memory;
LLM calls and live activity retain their contracts. Backend Dashboard tests,
`dashboardStore.test.mjs` and `dashboard.spec.mjs` cover these guarantees.

The [public Lab validation corpus](lab-reference-corpus.md) supports repeatable comparisons
of editorial constraints and result evidence.

### Composed guarantees and qualification

The versioned [initial operational objectives](operational-objectives.json)
define metrics, thresholds, duration, diagnosis and repair. Operators must configure these
alerts in their monitoring service; committing the file does not deploy remote alerts.
Local admission delay is separate from provider latency and is not a billing ceiling.

`make tests-rust-dbadmin` covers native schema transitions and recovery on disposable PostgreSQL.

Generic webhooks accept `Idempotency-Key` (1–255 characters). Replaying the same payload
for the same connection returns the original Work. Reusing that key with another payload
returns 409. Requests without a key remain distinct.

Memory revision endpoints accept `limit`/`offset`, default 50, maximum 500; subsequent pages
remain available in the UI. Document browsing does not load revision relationships and
deduplicates keyword facets in SQL. Conversation and Process owners release completed traces
to configured LLM retention while accounting, identity and errors survive. The scoped,
purge-authorized `GET /api/llm-calls/retention/preview` reports protection reasons without
exposing prompts. Existing `/api/llm-calls/history` and `/api/llm-calls/<uuid>` endpoints export
authorized traces before retention; pause retention during a multipage export.

The Python inventory and removal script for orphaned files has been retired.
A file absent from a document list may still be needed by revisions and pending writes.
Run `make tests ARGS=postgres_storage_orphan_page` to verify that storage protects
reservations on disposable PostgreSQL.

Set `UPGRADE_EVIDENCE_DIR=<bundle>` when running `make tests-upgrade` with immutable previous
and candidate images. Successful convergence and coordinated restoration produce
`UPGRADE_QUALIFICATION.json`. `make tests-release` requires it and writes `QUALIFICATION.json`,
bound to all image identities and the upgrade proof's digest. Promotion compares the installed
backend with the qualified previous image (or candidate for idempotent redeployment).
A new upgrade rehearsal invalidates old qualification markers. Fresh installations still
require the bundle's initialization tests.

`make lint` runs Ruff (all Pyflakes checks and loop-variable captures) and ESLint across
JavaScript, TypeScript and Vue in all three layers. Frontend builds also require lint;
invalid templates and prop mutations fail the gate. File-based routes keep `index.vue`
and `[id].vue` names. Strict typing remains enforced through `make typecheck`, including
Vite configuration and bridges.

Coverage thresholds and mutation checks for the former server are archived. See the [testing guide](testing.md) for current checks.

## Reproducible growth and volume measurements

The historical `test_retention_growth.py` scenario simulates 84 days of creation,
consumption and pruning. Weekly measurements include raw rows and logical bytes, archived
prompt bytes, retention reasons and PostgreSQL physical size. Raw trace volume stabilizes
while archived excerpts continue to accumulate. PostgreSQL reuses MVCC pages.
After consumption, pruning preserves identities,
tokens, costs and business results. Report: `artifacts/llm-retention-growth.json`.

The historical `test_library_performance.py` scenario compares a 50-document
page over 100 and 1,000 documents, with 10,000 and 100,000 revisions respectively. It bounds
SQL queries, Python allocations and time, checks ACLs and prevents revision loading during
projection. Report: `artifacts/memory-library-benchmark.json`. Python allocations are not
whole-process RSS.

The former Python/Atlas volume benchmark is historical. Use `make tests-rust-dbadmin` for native convergence and `make tests-backup` for backup and restore on an isolated database.
