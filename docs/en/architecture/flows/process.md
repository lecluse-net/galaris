<p align="right"><a href="../../../fr/architecture/flows/process.md">Français</a> · <strong>English</strong></p>

# Service and Process Flow

Native inspection and `file_read` on the run URI share persisted operational evidence: activities,
waits, last activity and available commands. Runs, variables and attachments inherit the
parent Process's existing policy, including explicit delegation through the `process` connection.
Filtering precedes counts and pagination and covers children and metrics.
See [decision 0198](../../../../_bmad-output/decisions/0198-process-run-data-and-files.md).

The human `/processes/catalogue` combines native and external definitions. SQL applies rights,
search, engine and archive filters before counts and pagination. Only the requested page
receives counts and the latest run, without definitions or execution payloads. Native runs inherit
definition access; external runs retain launcher-agent scope. The human-reply counter counts
active runs with a pending Process question or a latest waiting human attempt, excluding
superseded attempts.

[Human activities](../../dev/native-processes.md) use messaging exclusively. Process persists
the wait and calls an injected port; Conversation sends a Messenger interaction, retrieves
the participant's pending requests, and interprets messages and files. The validated result
and response receipt are atomic; no Process form accepts human replies. See
[decision 0192](../../../../_bmad-output/decisions/0192-process-human-interactions-through-messaging.md).

For a free-form reply the server checks the attempt and recipient, then has
the model assess the answers to this request. An incomplete reply leaves the
request open. A human IF button directly records a choice. See
[decision 0353](../../../../_bmad-output/decisions/0353-process-execution-compatibility.md).

The native engine adds the [v2 data profile](../../dev/native-processes.md): one process-owned
`variables` registry shared by activities and loops, name-based `inputs`/`outputs` selections
where permitted on each step, process inputs derived from its root Start node, defaults at launch and validated partial updates. Only selected
inputs are transmitted and selected outputs can be integrated. Business values stay in `process_runs.data` and links in `process_run_files`,
without a Dataset. File references travel between
activities without transfers; bytes are requested only for explicit File Sharing
operations. Historical v1 remains interpreted under its original contract. Calculation phases
use the runner port and a fresh Monty worker. An Isolated Python activity uses the remote
supervisor over TLS. Galaris binds each declared MCP/REST capability to the invocation and
records its intent and receipt. The process test plan tracks qualification on a dedicated VM with `runsc`.

A tool call returns a structured output directly. Business workflows, such as those managed
in n8n, use a durable `ProcessRun` so the Agent can wait, resume, cancel, and analyze them
without keeping a request open. The `app.services` module refreshes the Service catalogue
directly without creating a Process.

To add third-party software, read the
[external engine integration guide](../../dev/process-engines.md).
The registry and workers support multiple engines simultaneously;
each definition selects its engine through its Service.

```text
Agent runtime
   → app.services / MCP toolset catalog
   → @mcp_tool tool
   → app.process (definition + run + event + startup job)
   → engine registry
      ├── bridge.n8n
      ├── Galaris process engine
      └── test fake engine
   → callback or periodic refresh
   → durable transition + sanitized output/error
   → resolution of any waiting work
```

## Agent Discovery

The MCP server discards arguments that have no effect in the call context before
validation. Chat calls `work_run` without delegation options, and `file_create`
gets its filename from an exact file URI. Scope and authorization use the applicable
arguments. Required parameters, ambiguous targets, and write preconditions still
undergo validation. A rejection before the tool runs lets the agent continue. On
retry, Claude compares applicable arguments and defaults. A call rejected before
it took effect can be submitted again under current permissions. In a Rig Core
or Claude work, the MCP server records a durable acknowledgement for non-idempotent
operations, including external MCP calls. It binds the record to the agent, work,
tool, and operation ID. The server commits it with the tool transaction when it
controls that transaction, or after receiving an MCP response without a protocol
error and before forwarding it. After an interruption, the harness checks the live
attempt authorization and looks for the acknowledgement before inference. The
acknowledgement confirms the response. The agent uses authorized reads to check
resource state. For calls authorized at the shared boundary, dispatch is recorded
in the transaction that checks the work item lease and consumes any human approval.
After the lease is replaced, the harness resumes the original tracked call whose
dispatch was never admitted. It reuses the operation ID and arguments, checks current
authorization, and finds any existing approval request before making another model request.
Tools that prepare
authorization within their domain follow their own recovery contract. Interrupted
reads and idempotent calls can be issued again. A
non-idempotent effect without evidence remains unresolved and blocks writes.
During the attempt, an already enabled `file_info` can read
metadata for the exact target of an uncertain `file_create`. The observation does
not establish a creation receipt.
When an MCP acknowledgement is missing, both harnesses can consult evidence supplied
by the connector. For Mail send, reply, and forward, the existing delivery journal
binds the operation to its account. A locally confirmed delivery is sufficient.
An uncertain delivery can be confirmed by its Message-ID in the same account's Sent
folder. Recovery verifies the account binding and current rights, then returns a
technical receipt. The normal send path adds the binding to an existing write with
zero extra SQL or network requests.
If a worker stops after creating a native Document or Dataset, Rig Core and Claude
look up the receipt for the first revision using the key committed with the resource.
Both harnesses compare applicable arguments and defaults if the model proposes that creation
again. The key binds the agent, work, and MCP operation. Recovery checks `file_create` and
current read access before returning the receipt and restoring a missing Work resource link.
A missing or inaccessible creation remains unresolved.
If a creation call reports an error while the worker is still active, the MCP server
checks the same receipt before responding. It returns the verified URI and retries the
Work resource link. A missing or inaccessible receipt leaves the creation unresolved
and the harness blocks another write.
The native creation and its pending Work link are committed together. If linking
keeps failing, the work item scheduler retries it under current access rights, even after
the work item finishes. Repair keeps the original URI and respects removed or replaced links.

For native v2 workflows, `process_prepare` keeps collected inputs in
`ConversationRound.process_preparations`, scoped to room/agent/participant. A
`conversation.process_inputs` inference proposes values, searches and questions; the controller
consults authorized Memory/files before asking for missing information. Types, dates, access
and MIME constraints are checked against the current definition. Every selected Start input
must be supplied or defaulted, regardless of `nullable`. Once execution is requested, a
`waiting` ProcessRun is created without a start job or business activity. Input collection
revalidates existing answers against the current definition. Operational state and the
agent's active work expose missing inputs. A complete dossier releases this same run to
`queued` after launch permission and a final check against the current definition.
Assessment is bound to the canonical message and participant: reads, type checks and verified
patches in that context are deterministic. URI metadata is shared within a batch and checked
again on the next call. An unambiguous single launch assessed with all final values freezes
permission without a second inference; later parameter changes retain the final scope check.
Later messages receive the pending dossier; cancellation, unrelated messages and late results
do not launch it. See [decision 0270](../../../../_bmad-output/decisions/0270-conversation-process-input-dossiers.md).

Before a new launch through `process_start_conversation`, Conversation freezes the requested
invocations in a permission bound to the actual admitted message. The server checks workflows,
parameters and execution counts; recovery reuses the same run. This check is not invoked for
an activity reply or a conversation without a launch. It receives the dossier's original
human request and the participant's recent actual runs to resolve "relaunch it". Occurrences
count identical launches requested within the current message, never historical executions. See
[decision 0195](../../../../_bmad-output/decisions/0195-conversation-process-launch-permissions.md)
for the limits of model-assisted interpretation and the covered tool surface.

The `process` Service groups discovery, launch and monitoring with native definition,
activity and debugging functions, subject to Process permissions. See the
[Process profile](../../dev/native-processes.md). The prompt inventory is produced from the same
projection as the MCP server; it therefore cites no function that is inactive, incompatible with
the runtime, disabled, or removed from the work item scope.

If `file_list`, `file_read`, and `process_start` are all authorized, the prompt adds the
identifiers, labels, and descriptions of only the definitions assigned to the Agent. Up to ten
definitions, they are all injected without semantic ranking. Beyond that, the current request
ranks the set with the configured multilingual vector model, and the prompt receives exactly the
first ten, with no exclusion threshold; a model failure or absence uses deterministic lexical
ranking. The `galaris` system Skill then explains the detailed workflow. The presence of the
package never constitutes authorization for a definition: `list_for_agent`, `get_for_agent`, and
`start_process` filter or revalidate the durable assignment.

File Sharing lists definitions under `galaris://processes/` and runs under
`galaris://processes/runs/`. The collections apply access checks before pagination.
Pass a returned URI to `file_read`. Native definitions use `galaris://processes/<code>`.
External workflows use `galaris://process/<workflow-id>`. The definition supplies the
`workflow_id` for `process_start` in a work item or `process_start_conversation` in Chat.

The conversational controller uses the same projection with its specialized launcher
`process_start_conversation`. The catalog is therefore injected when `file_list`,
`file_read`, and this launcher are actually visible. The specialized launcher forces
asynchronous execution, links the run to the round, and delegates its terminal notification to the
durable conversation link.
An assigned Process that matches the requested action has absolute priority over creating or
amending a work item. When more than ten definitions are assigned and uncertainty remains about the
projection, the model consults `file_list` and `file_read` before using a work item.

In the Chat interface, the executions sidebar does not traverse all historical runs in the room.
It starts from the oldest currently loaded message, resolves the visible rounds, then
collects their `ConversationProcessLink` objects and the runs linked to the work item tree derived from
those rounds.

Scheduled leaves retain the launch and analysis operations. When the plan selects
`process_start`, it also includes `file_list` and `file_read` for Process discovery.
The functions selected by the planner remain eager and the other authorized functions remain in the internal toolset
with `defer_loading` and become accessible through `search_tools`. The common MCP projection
continues to apply function disablements and runtime constraints before this
discovery.

The planner always receives the exhaustive name manifest. `app.services.catalog` derives its version
from the same effective MCP server. `app.services.tool_search_service` enriches this manifest with a
hybrid FTS + pgvector search over bounded public metadata. Embeddings are shared by definition
fingerprint, never by Agent; for each request, candidate fingerprints come exclusively from the
Agent's effective catalog, the runtime, and the work item.
An outdated vector record therefore grants no rights. Without a vector model or in the event of a
semantic failure, the search becomes lexical; the exhaustive manifest remains available.

Connection and parameter mutations trigger targeted reconciliation of affected catalogs.
A policy-only change is persisted and resolved without new remote discovery; search reconciles
newly visible definitions. The index stores definitions, not rights: the effective catalog and
permissions are recalculated at discovery and checked again at invocation.

The **Refresh tools** button on the Connections screen launches the complete administrative
reconciliation. A single operation:

1. creates any still-missing built-in internal connections;
2. rebuilds the effective catalog for each Agent and queries its MCP servers again;
3. reindexes public definitions and recalculates their embeddings;
4. deletes records that are no longer observed only if all Agents and all
   sources have responded.

An unavailable remote source makes the result partial and therefore prohibits global pruning.
Historical records may remain stored, but they remain ineligible as long as their
fingerprint does not belong to the current effective catalog. The former
`POST /connections/sync-integrated` endpoint is a deprecated alias; the current contract is
`POST /connections/refresh-tools`.

The `process` Service starts active for every agent with `personal` scope. Its
`process_admin_*` functions check the live scope on every call. Team and global management
require explicit delegation. Engine discovery and synchronization and external workflow binding
require `all`.

The Chat tools `chat_round_get` and `voice_turn_get` require an explicit function
grant and the management scope delegated on Services. They inspect the durable state, execution
trace and model calls of a complete text or voice turn within that scope.

The common tool boundary removes unknown keys from a closed schema before validation and
authorization. It adds a `galaris.tool-arguments/v1` warning without changing business output
or nested objects. Required parameters and invalid values remain enforced; human consent
covers the corrected call. See
[0164](../../../../_bmad-output/decisions/0164-tolerant-tool-arguments.md).

## Startup

1. The tool validates arguments and caller permissions; the bridge resolves engine
   secrets server-side without exposing them to the model.
2. `app.process` verifies the definition and builds a startup snapshot.
3. An explicit idempotency key or content fingerprint prevents duplicates within the
   configured window.
4. The server records the `queued` run and its start request in
   `process_runs` and `process_start_jobs` before the remote call.
5. The worker starts the engine with a `correlation_id` and callback token specific to the run.

## Progress and Completion

The Rust server hosts both the API and the background tasks. The native
scheduler keeps up to 64 run identifiers and their next deadlines in memory.
A committed change wakes the affected run or a run waiting for the updated
Work. A durable event wait releases its slot. On restart, reconnection or
overflow, the scheduler reads the next deadlines from the database.
Each transition verifies that the action is still possible under lock.

PostgreSQL relays committed notifications. The API verifies access for
each WebSocket recipient. HTTP and MCP read the persisted state.

An engine returns a snapshot through a callback or through `refresh_run`. Each event is added
to `process_run_events`, then the transition is validated by the common matrix. Payloads,
outputs, and errors pass through the sanitizer and its size limit.

The `success`, `error`, and `cancelled` states are terminal. A late callback is logged
but does not reopen the run. An external `event_id` makes redelivery idempotent. When a
Work is waiting for the Process, only entry into a terminal state resolves that wait.

Terminal output, errors, engine references, and metadata are also immutable, including
when a duplicate callback reports the same terminal status. After a remote call, the
service reloads the row under a lock before applying the snapshot, so an intervening
callback cannot be overwritten by stale ORM state.

## Correlation of LLM and Agent Calls

A Process that directly calls the OpenAI Chat Completions, OpenAI Responses, or
Anthropic LLM gateways must identify its `ProcessRun`. The contract accepts, in order of authority:

1. the canonical UUID in `X-Galaris-Process-Run-Id` or `galaris_process_run_id`;
2. the external pair `galaris_workflow_id` + `galaris_engine_run_id`, resolved by `app.process`
   under the caller's Agent scope;
3. the `process_run_id` fixed in the work item data when the Process triggered an Agent call and
   low-level LLM calls subsequently originate from that work item.

Each direct call carries `purpose=process.exec` and an `LLMCall.process_run_id` FK. An LLM call
belonging to the work item triggered by the Process cumulatively retains its work item, its attempt, and its
ProcessRun; its purpose remains `agent.exec`, because the work item owns the inference while the
ProcessRun expresses its provenance. The LLM service re-derives the ProcessRun from the work item for
both the internal harness and external runtimes and rejects a divergent explicit identifier.

Before contacting the provider, the API routes verify that the ProcessRun belongs to the token's
Agent scope and add the `llm.called` or `agent.called` observation event. The persistence service
verifies the existence of the ProcessRun and its consistency with the Agent again. The run details
then list all `LLMCall` objects carrying that `process_run_id`.

## Projection into Memory

Dream executes `memory.project_process` without an LLM and outside the execution path. An assigned
definition becomes a private, source-managed memory. Only the sanitized output of a
`success` run is retained in memory: the input, raw snapshot, errors, and secrets
are never projected. The output is filtered again and then limited to 12,000 characters.

The result carries a `result_of` link to its definition. The projection retains the 20 most recent
successes per Agent and Process; older ones are forgotten without affecting the canonical
`ProcessRun` objects. Deletions and reassignments are reconciled through idempotent Dream receipts.

## Cancellation

- A run that is still `queued` can be canceled locally along with its startup job.
- A remote run transitions to `cancelling`, then waits for the engine's `cancelled`, `success`, or
  `error` confirmation.
- A new request for a terminal state returns the existing state.

Runs in `cancelling` remain eligible for polling, including after a network failure during
the cancellation request. Every terminal path resolves its optional waiting Work.
The durable `await_resolved_at` marker is written only after resolving the child and
resuming its parent. A duplicate callback, refresh or periodic reconciliation can finish
this interrupted step without changing the terminal output or rerunning the Process.

## Calendar triggers

The Calendar bridge stores its cursor and all discovered receipts in one transaction.
Each receipt contains an encrypted action snapshot and uses a recoverable dispatch lease.
Each deadline uses a stable idempotency key and admits the selected Process or a work item when the
event has no Process. Calendar tools use `process_code` to schedule a native Process. The server
resolves the code within the agent's accessible Processes and stores the internal reference.
Recovery uses local receipts. See ADR 0067 for historical recovery limits and the
[Calendar flow](calendar.md) for admission and tracking.

## Files

File inputs for a Process are canonical `app.file_share` URIs and can therefore come from
the console, Nextcloud, Mail, Messenger, HTTPS, or another
authorized provider. The snapshot preserves this URI and the actual name provided by the source
metadata. The bridge receives a temporary download URL attached to the run; when it is called,
Galaris materializes the resource in a bounded manner and deletes it after the response. It
receives neither the provider secret nor an arbitrary host path, and no prior local copy is
required. See [Media and resources](media-resources.md).

Immediate `app.file_share` operations manipulate canonical URIs and stream with a
bounded size and timeout. They do not artificially create a `ProcessRun`. A provider that
exposes a genuinely asynchronous conversion, export, or transfer must instead create a durable
Process, return its result reference as a URI after success, and preserve the same
idempotency, cancellation, and terminal-state rules as the other engines.

## Entry Points to Read

- Engine contracts: `back/app/process/mod.rs`, `back/app/process/engine_services.rs`.
- Persistence and matrix: `back/app/process/models.rs`, `back/app/process/external_admission.rs`.
- Services: `back/app/process/mcp.rs` and `back/app/services/mod.rs`.
- n8n adapter: `back/bridge/n8n/engine.rs`.

## Stop evidence for replacement

The Process owner registers a blocker and coordinator with the work item owner.
`coordinate_replacement` stops runs in the admitted scope and polls cancelling runs.
A failure does not prevent attempts to stop the other runs. A logical terminal with
`remote_may_continue=true` still blocks the successor. Reading
`refresh_run(..., confirm_terminal_stop=True)` may confirm the exact remote run's physical
terminal later, without changing its logical status or immutable output and without replaying
the effect. Missing remote references, network errors and nonterminal responses retain
uncertainty. Process retains the observation receipt.
See [0170](../../../../_bmad-output/decisions/0170-execution-scope-and-durable-controls.md).
