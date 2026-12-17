<p align="right"><a href="../../fr/dev/process-engines.md">Français</a> · <strong>English</strong></p>

# Integrating an external process engine

The `back/app/process/` domain owns definitions and runs. The n8n integration provides a working Rust bridge example.

## 1. Choose the integration path

| Need | Path |
|---|---|
| Call software from an existing n8n workflow | Follow the [n8n guide](../n8n/README.md); no new Galaris engine is required. |
| Connect an external business workflow engine directly | Add a `bridge.<software>` implementing `ProcessEngine`. |
| Return an immediate result without durable business tracking | Expose an MCP tool in the relevant domain or bridge. |
| Perform a technical operation already owned by a domain | Keep its state in that domain; duration alone does not justify a Process. |

The definition represents a business workflow, even if the external service exposes it as
a single job. Standalone conversion, media generation and Lab evaluation retain their state
in their owning domains. Durable integration requires recovering a workflow's outcome after
interruption, through remote reads or replayable notifications.
A lost HTTP response does not prove that processing never started.

## 2. Responsibilities and identities

`app.process` owns definitions, runs, events, start jobs, transitions, Work waits and
retention. The bridge owns external protocol translation, remote authentication,
business validation and result normalization.
It must not create a second canonical state or mutate Process tables directly.

| Identifier | Current contract |
|---|---|
| `engine.code` / `Service.code` | The same stable code, such as `example`; the registry selects that engine. |
| `engine_process_id` / `workflow_id` | External operation; `workflow_id` is its public name in launch calls and URIs. |
| `ProcessDefinition.id` | Internal SQL identifier used by administrative CRUD. |
| `run.id` | Canonical Galaris execution UUID. |
| `run.engine_run_id` | External reference, unique per engine among recorded runs. |
| `run.correlation_id` | Stable delivery identity, passed to the software to deduplicate its effects. |
| `run.callback_token` | Per-run secret for callbacks and downloads; never a business result. |

The database enforces uniqueness of active definitions by `(service_id, engine_process_id)`.
However, personal calls resolve `workflow_id` within the agent's scope without an
engine argument. Choose distinct public identifiers across engines, preferably with a
prefix, to avoid ambiguous resolution. An active definition has a single `agent_id`
assignment, which can be empty; an agent cannot launch an unassigned definition.

Sources: [engine contract](../../../back/app/process/mod.rs),
[schemas](../../../back/app/process/mod.rs),
[models](../../../back/app/process/models.rs) and
[durable flow](../architecture/flows/process.md).

## 3. Implement the contract

Follow module registration in `back/modules.rs` and the public exports of
`back/bridge/n8n/mod.rs`. The engine describes its capabilities, timeouts and
cancellation policy. Process retains ownership of authorization and state
transitions. Keep discovery separate from authorization.

## 4. The n8n example

Read `back/bridge/n8n/engine.rs` and `client.rs` for the protocol translation.
Trace admission through `back/app/process/external_admission.rs` and
`external_dispatch.rs`. The bridge associates the local correlation with the
remote reference. If an acknowledgement is lost, check for the remote run
before resubmitting. Follow callbacks in `external_callback.rs` and cancellation
in `external_cancel.rs`. n8n declares `best_effort` cancellation. An accepted
request does not confirm physical termination.

## 5. Register, configure and assign

Declare the engine in Process and verify the Services advertised by
`engine_services.rs`. Use standard connection parameters for account credentials.
Check the agent’s grants and the user’s scope before every launch. Send only
authorized inputs and contracted file references. Never forward the entire
internal context or connection secrets.

## 6. Launch, recovery and network errors

Admission writes a `queued` run and a `ProcessStartJob` before any external effect.
It deduplicates by explicit key or, without one, by input fingerprint within
`PROCESS_IDEMPOTENCY_WINDOW_SECONDS` (300 seconds by default).
An explicit key is unique per agent and definition. Delivery correlation stays
the same when a job is recovered.

Workers acquire recoverable leases using SQL locks and handle up to four concurrent
starts per engine, spreading work across agents. Durable jobs survive restarts;
they do not guarantee that an external POST executed only once.
The remote service must deduplicate **before** any effect and retain its reference
and result. An in-memory idempotency ledger is insufficient.

Raise `ProcessEngineError(code, message, retryable=...)` for expected failures.
Classify validation/authentication errors as permanent and transient unavailability
according to the protocol. Recoverable starts use bounded backoff and
`PROCESS_START_MAX_RETRIES`. An effect submitted under deferred authorization with
a lost response can become `unknown` with `authorization_outcome_unknown`, instead
of being automatically replayed: its outcome must be reconciled.

Observation failure does not prove that the remote job failed. Polling retains its
recovery opportunities, adds diagnostics and can move to `unknown` after degradation.
`get_run` should be a repeatable read; if observing triggers further effects,
use appropriate authorization protections and durable checkpoints.
The bridge client must bound deadlines, response sizes and diagnostics.

## 7. Statuses, callbacks and cancellation

| Galaris status | Meaning |
|---|---|
| `queued` | Admitted; start or execution still pending. |
| `running` | Processing in progress. |
| `waiting` | Remote job waiting for an event or dependency. |
| `unknown` | Uncertain outcome or observation; not terminal. |
| `cancelling` | Stop requested; confirmation pending. |
| `success`, `error`, `cancelled` | Terminal; late observations cannot replace status or output. |

The effective matrix is in [state machines](../architecture/state-machines.md)
and `process_service.TRANSITIONS`. A callback can finish the run before the initial
POST response; the worker preserves that terminal. Polling reloads state under lock
after the remote call. Completion resolves any waiting Work, with idempotent
recovery of that resolution.

A service can send `POST /api/processes/runs/{UUID}/events` with
`Authorization: Bearer <run token>`. The configured
`PROCESS_N8N_CALLBACK_AUTH_HEADER` is also accepted despite its n8n-specific name;
when present, it takes precedence over Bearer. The adapter decides how to deliver
the URL and token to the software; `ProcessEngine` imposes no universal
network envelope.

```json
{
  "event_id": "job-42-completed",
  "status": "success",
  "engine_run_id": "job-42",
  "event_type": "conversion.completed",
  "output": {"result_uri": "https://processor.example/results/report.pdf"},
  "occurred_at": "2026-10-01T10:00:00Z"
}
```

Callbacks accept only `running`, `waiting`, `success`, `error` and
`cancelled`, although polling snapshots support additional statuses.
For errors, supply `error: {"code": "conversion_failed", "message": "..."}`.
Keep the same `event_id` when redelivering the same event: uniqueness is per run.
UUIDs and job references do not replace the token.
Engines must use callback URLs under `/api/processes/`.

Cancellation can be local for a job not yet submitted. Otherwise, the engine receives
the request; HTTP acceptance of a stop is not evidence of physical termination.
When cancellation is unavailable, the ordinary core can mark a run locally
`cancelled` with `remote_may_continue=true`. Integrated operations may reject
such cancellation and keep tracking instead. Work replacement remains blocked while
remote termination is uncertain. See [the Process flow](../architecture/flows/process.md).

## 8. Files and provenance

Inputs use `files=[{"uri": "https://source.example/report.txt",
"description": "Invoice source"}]`. A URI can also belong to an authorized
Galaris provider; it does not itself grant access.
The snapshot preserves the source URI and name. The bridge receives
`ProcessFileRef` objects with name, type, size, expiry and `download_url`.

The software downloads that URL using the run token through Bearer or the configured
header. Access is bound to the file, run and expiry and reuses the agent's authorized
context. The source is materialized on demand into a bounded temporary file,
deleted after the response. The current Process limit is 512 MiB per file;
TTL defaults to 3,600 seconds and is not automatically renewed on each attempt.
Never forward host paths or provider credentials.

Large outputs stay in an appropriate provider; JSON output retains their URIs and
metadata within sanitizer limits. See
[media and resources](../architecture/flows/media-resources.md).
If the software calls Galaris LLM or Agent gateways, supply ProcessRun correlation
according to [the Process flow](../architecture/flows/process.md) and Agent token
permissions: a callback token does not grant gateway access.

An execution started elsewhere can be attached through
`POST /api/processes/workflows/{workflow_id}/runs/{engine_run_id}/sync`.
The engine must then read the external reference without a pre-existing local checkpoint.
The service checks `raw.workflowId` when supplied; the bridge must also guarantee
that the job belongs to the expected operation and scope.

## 9. Verify the integration

| Guarantee to verify | Scenario |
|---|---|
| Isolation | Assigned agent allowed, other agent denied; discovery and reads without leaks. |
| Validation before effects | Invalid input, file or operation: no remote POST. |
| Remote deduplication | Same correlation, concurrent submissions and lost response: one business effect. |
| Recovery | Restart the worker after submission, before local receipt and after terminal commit before Work resumption. |
| Event ordering | Terminal callback before start response; redelivery; late observations preserve the terminal. |
| Degraded observation | Timeout, 429, invalid response, prolonged outage then recovery: no invented business success or failure. |
| Cancellation | Unsubmitted job, pending remote stop, confirmed stop, unavailable API and concurrent completion. |
| Files | Authorized URI, token download, wrong token/run, expiry, size limit and cleanup. |
| Operations | Health without launch, secret-free logs, correlatable references and accessible results. |

Replace the bridge's network boundary in tests with `httpx.MockTransport`.
Use Process DB tests for durable workflows, then exercise a complete synthetic job
with the actual software: source file, output, recovery and cancellation.
A health check or simulated transport does not validate that real integration.

```bash
make tests ARGS=process
make typecheck
make architecture-check
APP_ENV=dev make docs-prepare
git diff --check
```

The test command above checks existing references; add the new bridge's tests to the
selection. Consult
[the functional test catalogue](functional-tests.md) before duplicating a guarantee.
Before publication without CI, run `make validate` against final sources.
`APP_ENV=dev make docs-update` propagates prepared documentation to development shared
search; the normal `make update` deployment indexes prepared sources.

## 10. Current limitations and references

- The registry accepts multiple engines and the scheduler creates jobs per engine.
  The default engine setting remains restricted to `n8n`; a new engine is selected
  by its definition's Service rather than by changing that setting.
- `ProcessDefinition` has no engine connection/instance field.
  Multiple installations of the same software require an explicit bridge strategy
  and collision-free identities; there is no ready-made multi-instance setting.
- The catalogue does not publish per-definition input/output schemas. Describe
  input in the definition's description and validate it in the adapter.
- Discovery is neither authorization nor automatic import.
  Deleted definitions cannot be launched; their historical runs remain tracked.
- The n8n bridge selects the first webhook node and requires an execution reference;
  these are bridge-specific constraints, not `ProcessEngine` requirements.

Concrete references:
[n8n adapter](../../../back/bridge/n8n/engine.rs),
[workers](../../../back/app/process/mod.rs),
[Process service](../../../back/app/process/mod.rs),
recovery tests and
crash tests.
