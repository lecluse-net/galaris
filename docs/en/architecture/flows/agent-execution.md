<p align="right"><a href="../../../fr/architecture/flows/agent-execution.md">Français</a> · <strong>English</strong></p>

# Agentic Execution Flow

The text controller delivers one reply turn. It cuts generated timestamped dialogue
outside quotations, removes those invented turns from reused context, and rejects
following tools before execution. The SDK supplies its existing bounded retry, without
a second intent classifier. The current request remains the admitted inbound message.
Replies are concise by default; requests for detail retain their scope.

Text rounds survive worker interruptions: graceful shutdown releases the lease after saving
history and receipts; abrupt stops recover the expired lease. Interruptions do not consume
execution retries. Already running tools drain for twenty seconds during shutdown; Docker
allows ninety seconds for the backend. A safe checkpoint resumes after effects. Journaled
responses are linked without resending; delivery without a receipt remains `UNKNOWN`.
See [conversation states](../state-machines.md) and
[0178](../../../../project/decisions/0178-conversation-worker-recovery.md).

A closed MCP transport keeps the in-flight call pending. The harness automatically
resumes reads and idempotent calls from the latest batch with their original arguments
and identities, before asking the model for another decision. Completed results remain
acknowledged; a non-idempotent effect without a receipt blocks recovery. Native
authorization and freshness checks still apply.

## Preparation and recovery under load

By default each worker runs up to four conversation rounds at once. It can
deliver a mission result even while all four rounds are busy. The combined
limit is five active rounds and deliveries. The worker takes turns serving
round, task and process notifications.
The worker wakes after a commit makes a delivery eligible. It checks the
database on startup and every thirty seconds to recover missed signals.

For Tasks, Rust orders the queue and binds each lease to a durable attempt
in the same PostgreSQL transaction. It reserves space by agent and owner,
checks lineage or Goal budgets, and renews only live leases. Scheduled
work remains in the background even when it has a delivery channel. The
host supplies Harness capacity and the automatic inference budget check.
Rust closes the attempt and releases its lease in one commit. After expiry
it preserves recorded successes and schedules bounded backoff only when the
action can be replayed. The queue does not admit a new attempt while the
previous lease is still pending settlement. Expired inline calls or ambiguous effects without
verified recovery are not replayed. The host supplies typed errors and
localized messages, and notifies dependents after commit.

Inline admission uses the same Rust locks and budgets. For a Process Tool
context, the transition to `EXEC`, the lease and the attempt commit together.
Suspension retains user holds. Settlement records the Task result and closes
the attempt in one transaction without reopening an existing terminal result.

Rust applies manual tree pause and resume in one transaction. A user pause
adds to existing wait reasons without replacing the checkpoint. Resume
removes the user hold and clears a plan wait only when its current child is
terminal. A quick resume does not withdraw the old attempt's stop request.
The local signal targets that exact lease after commit.

Rust also executes manual retries from the API or Chat. An outstanding lease
blocks a retry. A plan reopens unfinished branches without changing ordinary
successes. A delivery-only retry changes parent and child together and keeps
the existing receipt. Rust directly assesses checkpoints from the internal
Harness, embedded Claude, Hermes, the managed runtime, and the Rust Harness.
For the Rust Harness, Rust authenticates sealed Task journals and checks
their Task binding. For Deep, it checks the session and submission and
returns only the verdict and status. Reconciliation permits observing the
original operation without authorizing another send. The host still handles
third-party policies.

For the Rust Harness in Task, Chat and Deep, the loop checks the provider's
whole tool batch against saved receipts before requesting the first
dispatch. A closed turn must match exactly. Only the recorded tail can
finish a partially settled batch. Rust also uses the journal to decide
whether an unsubmitted inference may move to a new lease. The domains
still check live permissions and persist the receipts.

For mounted Task tools, Rust decides whether to verify a receipt,
reconcile a dispatch, await approval, or invoke the tool. Services reads
the committed facts via SQLx. An earlier dispatch claim takes precedence
over an old approval and prevents redispatch. The owning domain still
checks permissions and claims the operation atomically before an effect.

Chat and Deep share this settlement engine. A saved read is checked again
before replay. A started write whose receipt was lost is never dispatched
again. SQLx reads approvals in the exact round or submission context.
Rust refuses tool calls from invented turns detected by the reply filter
and acknowledges suspension while waiting for approval.

Text conversations in the Rust Harness mount their MCP catalog without
constructing a Pydantic AI toolset. When the catalog offers Process launch,
Rust adds evidence to provider requests using only accepted launch receipts
from the current turn. History, a dossier waiting for input, and a denied
approval do not prove a launch. Process still admits and creates the run.
Recovery reads the saved receipt without launching the Process again.

In the text Chat tool loop, a compatible fallback profile can take over
before the primary provider's stream opens. Rust keeps the fallback route
for the rest of the round. Recovery reads the checkpoint and the stream
that was actually selected. It retains messages, calls and settled receipts
without sending the primary provider's private reasoning to the fallback.
Both calls count against the same budget. An already opened stream never
switches to another provider.

For ordinary text Chat without attachments, a Rust-configured agent can
keep a compatible Chat Completions endpoint on the existing gateway's HTTP
transport. Rust decodes the stream and drives the tool loop. The checkpoint
binds the transport for each provider, and recovery reads the journal without
resubmitting the call. Provider accounts and tool permissions keep their
existing scope. This rule does not switch Voice, Deep, forced turns, or
screen and editor integrations.

“Reply without tools” uses the same fallback route. Rust admits one logical
reply without a tool catalog and at most two physical calls, within the
round's allowance. After interruption it replays a completed stream or starts
the previously enrolled fallback if no matching call has been submitted and
the new lease permits it. It does not resubmit an interrupted provider call.

In development, the Rust Harness can use OpenAI API directly with an API
key for text Chat, Task and Deep. In stateless Responses mode it passes the
encrypted state and matching receipts back to the same provider in order.
A reference to reasoning that was not stored is skipped. When switching
providers it retains messages, calls and receipts without forwarding the
primary provider's reasoning state. This route does not apply to ChatGPT
subscriptions.

OpenAI API and ChatGPT request controls, native text and native structured
requests read the OpenAI wire capabilities packaged in Rust. A ChatGPT
`:fast` variant retains the capabilities of its base model and the
restrictions of its endpoint. Older binaries and adapters that still use
the SDK keep their compatibility path.

Rust also provides the DeepSeek and OpenRouter wire capabilities. Direct
DeepSeek distinguishes permanent from disableable reasoning and retains
`reasoning_content` in tool turns. OpenRouter aliases and suffixes preserve
upstream model restrictions while using the gateway's reasoning field in
Chat Completions. Neither bridge imports Pydantic AI.

The Rust catalogue also owns endpoint controls for Anthropic, Gemini, Groq,
xAI, Cerebras and Cohere, and native Responses profiles for Groq, xAI and
Fireworks. Gateways without wire overrides use the neutral profile. The
bridge facade no longer passes any SDK type. Older executables and SDK
serializers use one compatibility adapter.

The inference facade and native paths for text, structured outputs and
recording tools load without importing Pydantic AI. They share result types
that are independent of the SDK. The compatibility adapter loads only for
executions that still use the SDK or to read history stored in its format.

In the Rust Harness, reply filtering runs before publishing fragments and
before delivery to Messenger. It removes echoed context, preserves quoted
code blocks, and does not treat an invented turn as authority for a tool
call. The original provider journal remains separate from the visible
reply and the next turn.

For Conversation rounds and Deep submissions, SQLx freezes the model and
reserves tools under the current lease. Recovery preserves stored limits
and usage. Concurrent reservations cannot consume the same last slot.
For Deep, the transaction still requires an access verdict from the Python
facades for the room, runtime and checkout before committing admission or
usage.

SQLx also claims rounds and submissions, renews live leases, and applies
recovery transitions. It closes the Chat attempt and opens its successor
in the same commit when recovery is safe. An accepted Messenger response
is attached without a second send. An uncertain effect remains blocked.
Rust authenticates checkpoints under the scheduler lock for Chat and the
Rust and embedded Claude Deep harnesses. Chat only resumes reconciliation
for an authorization wait. The Python facades still provide contact and
third-party driver verdicts and publish committed changes.

Text rounds encrypt an initial snapshot followed by up to 31 incremental records.
Each record authenticates its predecessor. A fresh process reconstructs the history
and can also read older single snapshots. For Tasks, Rust verifies the lease,
objective, and known run identity before committing the current checkpoint
and its full attempt archive together. After these checks, the native
writer encrypts the Task harness's private journal. Rust authenticates
it on recovery before returning receipts to the adapter. PostgreSQL reuses journal prefixes
when the revision matches. A concurrent change triggers a full write under
the current lease. Partial results and delivery receipts share this write
path. A second delivery start is rejected if its receipt already exists.

Ordinary Task run admission binds the attempt and run identity in one Rust
transaction. It preserves concurrent context updates and rejects an
objective changed during preparation. Existing host write transactions
remain in the host. Rust bounds semantic events and checks the lease and
run identity before updating the timeline or watchdog activity.

For a Task, both embedded harnesses write a checkpoint before the first inference
and persist a successful final result before handing it to the scheduler. If the
worker disappears during streaming, a new attempt resumes the same run according
to its recorded effects. If the final result is already available, the new
attempt applies it without calling the model again. [Recovery contract](../../../../project/decisions/0100-harness-capability-and-recovery-contract.md)

Conversations and Tasks have independent MCP preparation queues. The database
coordinates provider capacity. The scheduler reserves interactive capacity before
claiming background work. [LLM admission](../../../../project/decisions/0181-provider-llm-admission.md)

## Contact coordinate detection in the Dispatcher

Every Dispatcher result adds `contact_infos` alongside its existing fields. The list contains
email, phone, postal-address and messaging-identity occurrences detected locally in the complete
current message. Entries expose `type`, `value`, `normalized_value`, `start`, `end`, and optional
`country` and `platform`. Offsets refer to the scanned visible text after any HTML extraction.
The short routing history and sender metadata do not supply coordinates.

Detection covers human and AI messages, forced routes and `END` results. It adds no inference,
DNS or database query. Phone parsing uses the explicit country in `LOCALIZATION`; international
formats remain possible without a country. Emails receive syntax validation, numbers are
possible-length candidates, and postal addresses follow French/English patterns or explicitly
labeled postal blocks. These patterns guarantee neither universal coverage nor deliverability.

Metadata and caches are prepared at startup. The 3 ms objective concerns measured local
extraction; it is not a guarantee for unbounded messages, particularly long numeric blocks.
No silent limit truncates detection results. The router then queues durable per-coordinate work
in `app.contact`, independently from the reply, including `END` and **Reply now**. A coalesced round
scans all newly admitted messages; old history supplies context only. Dispatcher evaluations
remain side-effect-free.

The Contacts worker first checks the agent's private directory. Known coordinates finish without
an LLM call or contact mutation. Otherwise a structured ultra-low text call extracts the owner name
and literal evidence; the same profile's decision model selects an existing contact, creation,
ignore or unresolved identity. No tools or agentic loop participate. Saved coordinates come from
the detector, never generated model output. Unknown messaging platforms or unsupported names
prevent writes. Human and AI speaker names remain available without assigning forwarded details
to their sender automatically.

Context is bounded to fifty messages and roughly 32,000 history characters; centered coordinate
excerpts preserve long inputs. Unresolved identities remain in the journal without creating a
contact. Transient failures receive five attempts, expired leases resume, and interruption does
not consume failure budget. Owner evidence and the final decision are checkpointed separately
before application. Directory locking and fresh contact reads serialize concurrent work. Human
edits that invalidate a decision cause reconsideration. Forgetting a contact cancels its queued
old observations so they cannot recreate it.

Dream runs `contact.reconcile` while idle. The similarity threshold proposes pairs within one
private directory; an LLM decision must establish common identity. A matching name or shared family
number is insufficient. An explicit unresolved-identity choice prevents merging; provider scores
remain annotations rather than calibrated probabilities. Prepared decisions survive in
receipts; application rechecks both contacts before canonical merging preserves coordinates,
identities and history and rewires conversation and acquisition references.
`CONTACT_CAPTURE_ENABLED` controls capture; `MEMORY_DUPLICATE_SIMILARITY_THRESHOLD` controls Dream
candidate selection, defaulting to 92%. Memory acquisition, recall and duplicate or contradiction
findings use that same setting. LLM work remains outside the detection budget. See
[0255](../../../../project/decisions/0255-dispatcher-contact-coordinate-detection.md) and
[0256](../../../../project/decisions/0256-contact-acquisition-and-dream-reconciliation.md).

## Work organization

Only `messenger_send_message_to_user(..., wait_for_reply=True)` requests an immediate
`waiting_for_children` yield after colleague admission. The default `False` and `task_run`
allow independent work and more contributions before the end-of-turn wait.
Both embedded harnesses finish the tool batch before another model request. For Claude,
the gateway checks the attempt's checkpoint before admitting the next model call. A
replacement worker can apply the recorded wait without restarting the SDK. Managed network
runtimes block new actions, retain engaged calls' receipts and close the inference. Uncertain
effects retain their reconciliation path. Task then suspends
and resumes once with durable results, including replies received before suspension.
Managed images must be refreshed to consume this signal. See
[0260](../../../../project/decisions/0260-peer-wait-at-tool-boundary.md).

For a Task, the Dispatcher selects `direct`, `tracked` or `clarify` in its existing routing
inference. Simple actions stay direct. Long or complex work prepares its method and retains
milestones through `task_update`, including when one executor owns a coherent deliverable.
Independent outputs remain coordinated by the Planner; steps pass their organization to leaves.

Ambiguous intent triggers a durable question and suspension. The answer restarts routing with
the clarification. If the Dispatcher still requires clarification, another question suspends
the same Task while retaining earlier answers. Replies to an earlier round cannot resolve
the next one. A question that cannot be delivered, or expires unanswered, fails without work
or automatic retry. Inspectable technical unknowns do not require human clarification. `task_get`
exposes revision and tracking. Writes check ownership and phase, lock the Task and preserve
checkpoints. Routine updates apply by key to the saved plan. Version checks are available
for deliberate corrections or full replacement. The receipt explains omitted changes.
Milestone progress is declarative. Completion relies on verified resources and the terminal
result. See [0171](../../../../project/decisions/0171-adaptive-task-organization.md).
Required milestones (`required=true`, the historical default) remain separate from optional
additions (`required=false`). An unavailable addition may be `skipped` with its reason when known;
its omission remains visible without counting as unfinished required work in progress.
An optional `blocked` milestone has the same effect on progress and completion.
When execution completes normally with no durable wait, a persisted required `blocked`
milestone produces the terminal phase `SUCCESS` and business outcome `BLOCKED`. The milestone
label, its reason when supplied, the report and completed effects are retained. The Planner
closes dependent steps and propagates the blocker to the parent plan. The milestone check is
deterministic.
Completion instructions also ask `direct` executors to record such blockers with
`task_update`, preserving the other milestones.
These instructions depend on model compliance; the guard applies to persisted milestones.
A rejected conditional document note therefore does not block the main reply; the executor
discloses the omission in its response. Tracking grants no write permission.
Changing required status or reopening a `done`/`skipped` milestone requires the current
revision and an explicit reason.

The internal harness applies `runtime.yaml` from effectively assigned skills: `loading: eager`
loads them on the first request in Tasks, text conversations and turn-based voice; the default
remains on demand in all three contexts. The deferred catalogue makes assigned skills
discoverable during a conversation. Services retain
their own permissions and restrictions. `galaris-knowledge` supplies this configuration and retains its
documentation access check. Execution depends on neither the agent's name nor its installation
marker. See the [product knowledge workflow](../../admin/product-knowledge.md).

Before each fresh execution, the facade checks the selected
provider's skill revision. Content and authorization changes are projected before
the driver starts, without interrupting an active Task. The receipt is invalidated
before copying; a failed projection prevents stale execution. Refresh requests are
persisted independently of the UI, and runtime status includes skill readiness.
A checkpoint continuation retains the skills and credentials of the remote
operation it reconciles.
See [0131](../../../../project/decisions/0131-harness-skill-reconciliation.md).

The shared harness validator holds the candidate result until the stream ends normally
and adapter cleanup completes. Messages are still forwarded immediately. An invalid
or stalled tail fails before any success is published;
`AgentDriverSpec.stream_close_timeout_seconds` bounds closure for every driver. See
[decision 0098](../../../../project/decisions/0098-harness-stream-acceptance.md).

Every harness, including the embedded implementation, has a policy in the harness
catalogue. Effective capabilities intersect implementation, configuration and the
selected target's verified capabilities. Checkpoint payloads are opaque to orchestration;
their driver decides whether recovery or objective amendment is safe. Cancellation
receipts distinguish a request from a confirmed stop. See
[0100](../../../../project/decisions/0100-harness-capability-and-recovery-contract.md).

An explicit retry is negotiated through `DriverCheckpointRetryPolicy`. A returned checkpoint
keeps its driver and runtime identity; `None` requests a new inference operation. Managed
network harnesses always choose a new operation: the facade archives the previous checkpoint,
clears the active identity and stale approvals, and preserves the Task and attempt history.
The driver revokes the old authority and confirms the actor is stopped or absent before
issuing fresh authority and submitting the same objective and parameters. Bounded previous
tool observations inform the new inference about existing effects. The internal harness
keeps its effect journal. Automatic recovery remains observation of the existing actor,
including older checkpoints marked `interrupted`; it never submits a replacement run.
See [0214](../../../../project/decisions/0214-explicit-task-retry-fresh-inference.md).

## Elementary inference

All managed external Harness local actions can receive human **Always allow this action type** consent,
limited to the agent, Harness and exact action name. `app.services` stores that consent and its
configuration fingerprint, then claims a separate one-use authorization for each operation.
Revocation blocks unconsumed dispatches; context, run and resource guards still apply.
The internal Harness is excluded from this mechanism.
See [0177](../../../../project/decisions/0177-runtime-action-type-consent.md).

Chat/Responses requests without an explicit budget use the served model's published output
capacity, within the estimated remaining context. Runtime discovery also covers existing
configured models; missing metadata does not block the call. Explicit short-call budgets
and rejection of incomplete results remain unchanged.
See [0139](../../../../project/decisions/0139-provider-output-capacity.md).

Internal Chat/Responses models use the durable inference facade in `app.llm`. Dispatcher
also uses the structured adapter with a frozen schema and validation context.
Admission is committed before the worker starts; its leases, events and results replace
neither Task attempts nor tool checkpoints. `LLMCall` remains the cost authority for physical
calls. The Lab Memory extraction pilot uses the same journal while preserving business retries.

Call supervision is asynchronous and limited to four updates per second, with no snapshot
queue. The latest change is flushed even if the provider pauses.
`llm_call.progress` carries changed metadata and output deltas without retransmitting
input context; a missing revision triggers an authorized snapshot read. Creation and
terminal events remain complete. Journal events are still committed before delivery;
text and protocol readers use distinct wakeups. See
[0207](../../../../project/decisions/0207-bounded-stream-supervision.md).

For an autonomous attempt, Rust checks the current lease and assigns the call
and inference cursors in the same journal transaction. The commit
acknowledgement wakes existing readers. A batch whose commit was not
acknowledged is not resent automatically.

The Rust cursor reads the status and journal page from one PostgreSQL snapshot.
Message streams, Chat/Responses transport, and retained provider replay share
this reader. A subscriber waiting for the next event does not reserve a connection.

Rust claims and renews the worker lease. Inference commands, completion, and
recovery lock the current attempt before changing its result or receipts.
The previous lease cannot modify an inference after it has resumed.

Rust stores the validated request with its first attempt and reads their state
from one snapshot. Provider permit maintenance does not reclaim an expired
permit while its physical call is still running.

For a standard provider, Rust reserves capacity, checks the inference lease,
resolves the budget owner from stored provenance, and enforces spending limits.
It commits the call, the permit, and the initial request journal entry in one
transaction. Capacity waiters hold no transaction. For a Task, Rust locks the
attempt again, checks the admitted run and checkpoint waits, and counts the
request against the embedded run's quota. In the same transaction, a personal
subscription must be acknowledged and attributable to its owner. Archived
Mail ancestry cannot grant access and still prevents subscription use for
work originating from mail. For Chat, Voice, and Deep, Rust checks the
admitted model and attempt, then locks and revalidates the attempt after the
access check. A stop or checkpoint change during the check prevents the
reservation. The run quota and initial trace share the same commit.
Rust authenticates the latest checkpoint read under lock and refuses the
call if it awaits authorization or is invalid. The Rust recovery reader
also verifies the delta chain without rewriting existing records. For a
worker checkpoint, Rust checks the lease and driver under lock, seals the
record in the existing format, and acknowledges only after commit. A delta
extends only its exact parent. If that parent changed, Rust writes a full
snapshot. The host retains routing preflight, contact policy, Deep access,
and checkpoint projection.

Rust persists the provider receipt and physical-call progress. Ordinary
finalization commits the trace and releases the permit together. A late
response does not reopen a terminal call or replace a cost already attested
by the provider.

On provider failure, Rust writes the terminal trace, releases the permit,
and records the related incident in the same transaction. An incident
journal error rolls back to its savepoint without losing the call
finalization, and the journal failure is reported.

Reading an attempt returns messages followed by exactly one terminal result. Reconnection
continues from a cursor; `resume` creates a new attempt of the frozen request. The service
never replays tools. Synchronous and HTTP adapters request stop when cancelled; closing a
plain journal subscription leaves autonomous inference running. See the
[inference states](../state-machines.md) and
[0097](../../../../project/decisions/0097-durable-inference-lifecycle.md).

`prepare_inference` (or `POST /llm/openai/inferences?prepared=true`) stores the frozen request,
authority and configuration without calling a provider. `start` dispatches that identity;
changing the request requires a new identity. `expected_revision` is optional for existing
clients. Stale commands fail, while the same UUID returns its receipt before checking the
current revision. Reads expose `revision` and `deadline_at`. `deadline_seconds` starts at
admission and includes preparation, queuing, pauses and resumes; resuming cannot renew it.
Expiry retains partial output and costs and stops local transport without claiming physical
provider termination. Explicit replay creates another inference, preserves the original and
may duplicate billing. See [0170](../../../../project/decisions/0170-execution-scope-and-durable-controls.md).

Each physical Chat/Responses call also has an absolute deadline, fixed at admission by
`LLM_CALL_TIMEOUT_MINUTES` (30 minutes by default, configurable in Task preferences).
Partial text, reasoning and tool arguments do not reset this deadline. Without a terminal
result at expiry, the transport closes and the trace becomes an error; the durable inference
fails while retaining its journal and costs. Native decision calls also respect this limit
and their shorter deadlines. A terminal result already received remains terminal even if
the transport trailer stalls. Each new call gets its own budget; total Task duration is unbounded.

The Responses proxy completes only the missing function-argument suffix from
`response.function_call_arguments.done` or `response.output_item.done` before passing that
event to the SDK. Complete arguments and call identities remain intact. A final value
contradicting the streamed prefix fails the stream before tool execution. Trace and model
consume the same completed arguments.

## Task activity and provenance

Conversation claims the ready round directly without locking its Room, so a
concurrent Chat update cannot make it miss the admission wakeup. Concurrent
claims remain serialized on the round, and a successor stays queued while its
predecessor is processing. No polling or additional signal is introduced; the
existing recovery interval is unchanged. Chat recognizes the queued `FROZEN`
state before the first runtime events.

An authorization request suspends the call before its effect. Internal checkpoint v5 retains
Pydantic AI deferred requests and their identities; agreement resumes the same call without
a new model decision. Result v2 exposes `waiting_for_authorization` and exact request UUIDs.
The Task attempt releases its lease while waiting; text and voice rounds retain the same
disposition. Managed runtimes retain callbacks in a runtime actor and verify authorization
protocol support before starting an older SDK. Unknown outcomes prohibit automatic replay.
The result uses JSON-mode serialization before JSONB persistence, including approval-request
UUIDs; reloading preserves their identities.
See [0153](../../../../project/decisions/0153-common-action-authorizations.md).

Arguments answered by a `RetryPromptPart` remain complete; only calls with a successful
tool result are eligible for argument compaction. Explicit errors returned as results also
retain the arguments needed for correction. File mutations reject history omission markers.
Resumption also passes current context, including child results and new instructions,
without replaying completed effects. Each child result carries its own URI, including
when labels match. Parent wake-up and result-consumption markers are committed together.
Before delegation, explicit document references are checked for the recipient;
`document_access="write"` also requires write access. This check never shares a document.
Authorization decisions made through the API are reflected in the Chat interaction with
their effective resolution.

When admitting a Task from a conversation, successful Document creation receipts from the
current turn supplement preparation context, including after approval. The harness reads
them from its checkpoint; an agent's submission hint alone is insufficient. They identify
documents to continue without authorizing extra work: the current human request, scope,
resource ACLs and writing approval remain separate checks.
See [0250](../../../../project/decisions/0250-current-document-receipts-for-task-admission.md).

For document updates within a folder identified by context, preparation selects the folder URI;
each edit then checks live membership and permissions. If a context quote is paraphrased but
retains an independently verified target, the server replaces the paraphrase with that source URI.
The human-request quote must remain exact; submission hints alone cannot supply a target.
See [0206](../../../../project/decisions/0206-contextual-task-write-targets.md).

The common MCP boundary removes unknown top-level keys from a closed schema before validation
and authorization. Results add a `galaris.tool-arguments/v1` warning without ignored values;
the Pydantic AI projection delivers it to the model and retains it in the checkpoint.
Replaying that response does not repeat the effect. Required parameters, values, nested
objects and open or composed schemas retain their usual validation.
See [0164](../../../../project/decisions/0164-tolerant-tool-arguments.md).

After a text round is durably `SUCCEEDED`, the scheduler marks that round's LLM/tool incidents
as recovered, preserving errors and the aggregate pattern's review status. Approval waits,
interruption, supersession, lease loss, cancellation, failure and uncertain delivery remain
distinct from durable success.

Inferences and the Task/Conversation queues wake after commit. Internal and Chat/Responses
streams wait for new journal events using their cursor; pause and stop wake the executor
without waiting for its lease heartbeat (5 seconds). Recovery scans remain at 30 seconds
for LLM/Conversation and 15 seconds for Task, with earlier wakeups for persisted retries.
Maintenance jobs keep their own cadence. See
[0145](../../../../project/decisions/0145-committed-runtime-wakeups.md) for producers,
transaction guarantees and the limits of this local single-worker transport.

The internal harness returns structured tool errors to the model, including errors
whose effects remain uncertain. The model decides whether to verify, correct, continue
or stop. The v5 checkpoint distinguishes these acknowledged errors from calls interrupted
without a response; the stream still reports a tool failure without automatically failing
the Task. See [0103](../../../../project/decisions/0103-tool-errors-return-to-agent.md).

Scope rejections retain their `clarify` or `deny` decision in native MCP evidence and the
checkpoint. The model-facing result carries an `execution_scope_*` code and
`retryable=false`: changing arguments or tools cannot resolve this refusal. A missing target
requires an explicit root Task amendment; a stale scope requires re-reading and replanning.
The model may continue independently authorized work or report `BLOCKED`. The plan never
adds permissions, and this diagnostic does not automatically create a human wait.

The chat and task detail hydrate `POST /tasks/activity` on opening and reconnecting, then share
subscriptions to active runs. The common projection exposes operational state, requested or
acknowledged pauses, waits, the latest attempt and the next retry. `task_get` also exposes this
activity for active and terminal tasks. The terminal result remains authoritative, and the facade
rejects late events before publishing them.

Conversations display text fragments immediately. Task views wait for block completion
(`AIMessage.stream_complete`) before displaying text or reasoning; states and tool results
keep updating during execution. Legacy drivers without markers wait for the next operation
or terminal result, and call-based views wait for `completed_at`. Internal fragments remain
available to guards and checkpoints. See [0087](../../../../project/decisions/0087-task-activity-snapshots.md).

The visual `TaskAttempt.data.live_activity` checkpoint is limited to 40 messages of 4,000 characters,
without prompts. Service arguments and structured results each retain a preview of at most
4,000 bytes, with secret keys redacted and explicit truncation markers. The authorized Task
stream preserves the same details, including after reconnection. Rust assembles the
fragments and reloads the last committed snapshot on restart. Under lock it rejects
older sequences, lost leases, and updates after the terminal snapshot. An
independent JSONB write preserves effect receipts and checkpoints.
Custom Harnesses can select correlated LLM calls with `streams_ai_messages=false`;
built-in Harnesses retain their native messages. The frontend indicates the 500 loaded call limit
and never combines the two sources.

The detail shows the original demand preserved when new tasks are admitted, their provenance,
and recorded resources/receipts. Historical tasks are not retroactively rewritten.
Task and round details also show the initial startup of conversation-created Tasks: objective
preparation, admission after preparation, and an upper bound on waiting before the first claim.
`Task.data._startup_timing` stores the three observed UTC timestamps; `TaskAttempt.data.claimed_at`
stores the actual claim time independently of PostgreSQL transaction start time. Enqueue is
observed before INSERT/commit, so the following interval includes persistence and any pauses;
it does not prove scheduler saturation. Only attempt 1 counts. Retries and updates never reset
these measurements. Every ORM insertion also records enqueue in `Task.lifecycle_timing`, a
nullable column separate from business data. Phase, lease, pause and backoff changes accumulate
intervals by state and phase without changing scheduler decisions. The projection identifies
when observation began; a pause during an active lease remains processing until lease release.
Time after a backoff deadline counts as queue time again. For historical Tasks, the LLM facade
recovers actual persisted call timestamps, including preparation when the originating round
belongs unambiguously to one Task. It does not manufacture a claim time from `created_at` or
`updated_at`. Views present available intervals with their source instead of “not measured”
cells. Queries are batched over authorized Tasks. Calls also measure first useful output:
nonempty text or a tool call observed in the journal, excluding reasoning and internal decisions.
Task and Conversation separate time within LLM calls from unattributed time between calls;
concurrent calls count only once. Tasks also show time from admission and their first claim.
Missing journal or call-end evidence leaves the corresponding measurement unknown. These
server timings measure neither client rendering nor delivery to the recipient.
See [decision 0087](../../../../project/decisions/0087-task-activity-snapshots.md) for limits,
rehydration and the distinction from future generic effect authorization.

## Requester authority

An `openai-codex` connection represents a personal subscription and identifies its holder in
Galaris. Before any transport, the LLM facade cross-checks this holder against the durable
requester of the Task and its lineage. A Goal freezes the requester of its referent during its
configuration and passes it to each cycle. Children, delegations, Processes, and harnesses thus
retain the same authority without accepting an identifier declared by the runtime. On a
single-user instance, internal work without an explicit author may fall back to the sole holder;
this fallback never applies to Messenger origins. An inbound Mail journal entry in the Task lineage
blocks the ChatGPT subscription before transport, including for child Tasks. When access to the
ChatGPT subscription is refused, agent LLM calls that support failover can use a non-subscription
model from an active provider. The inference facade selects the same usage in the agent’s secondary
profile, or the shared default if the agent has no secondary profile. For Mail, the routing trace
drives the Task banner. With no compatible model, the subscription refusal is preserved.

This flow explains the common path of a task, independently of the concrete runtime. The text
control plane of `app.conversation` has a separate internal controller; real-time voice
conversations retain their specific path without a Task.

```text
Task PostgreSQL ── app.task scheduler/agent_adapter ──► AgentTaskPort
       │                                                │
       └──────────────► app.agent facade ◄──────────────┘
                              │
                 dispatcher + driver policy
                              │
                   optional planner
                              │
             shared context providers, fail-open
 governed history if required + current Working Set
                              │
              model and strategy resolved once
                              │
                 AgentRunRequest local
                  ├─ AgentRunControl local
                  └─ validated V1 envelope
                      ┌───────┴────────┐
                      ▼                ▼
       app.harness           app.harnesses
   Pydantic AI / Claude    Chat Completions
                         ├─ configured URL
                         ├─ bridge.deepseek_harness
                         └─ bridge.codex
                      └───────┬────────┘
                              ▼
              messages* + unique ExecutionResult
                              ▼
                application then durable persistence
```

## Decision Owners

| Decision | Owner |
|---|---|
| Phase, lease, attempt, pause, resumption | `app.task` |
| Available driver and descriptor | `app.agent` registry |
| EXEC/PLAN route and effort | `app.agent` dispatcher bounded by the selected harness policy |
| Planner activation | `DriverPipelinePolicy` |
| All LLM usage | Text level or specialized column of the effective profile, except for the durable reasoning override carried by the Task |
| Standard/high model | `app.agent` resolver, once per run |
| Direct adapter or internal Kanban in Hermes | `bridge.hermes.driver` |
| Conversational session | `app.messenger` journal projection |
| Durable memory recall | `app.memory`, ACL, and budget before the driver |
| Active work resources | Root Working Set owned by `app.task` |
| Adaptation to the Pydantic AI runtime | `app.harness` |
| Adaptation to network Harnesses | Shared `app.harnesses` client |
| DeepSeek Harness provisioning | `bridge.deepseek_harness` via `bridge.harness` |
| Claude Agent | Embedded SDK in `app.harness` |
| OpenAI Codex SDK provisioning | `bridge.codex` via `bridge.harness` |
| Historical adaptation to the Hermes runtime | `bridge.hermes` |
| Stream validation and result application | `app.agent` facade |
| Projection of a terminal result into a conversation | `app.conversation` |

`app.task` chooses neither the driver, the model, nor the activation of assistance features. A
driver does not recalculate these decisions after receiving the `AgentRunRequest`.
The Hermes driver rejects any `AgentRunRequest` without a `task_id`: conversational and voice
rounds without a Task explicitly select the internal harness before calling a driver.
The LLM proxy applies the same invariant to authenticated requests from a managed runtime. The MCP
handshake remains authorized before a Task, because the Hermes client initializes when the
container starts; the active Task is injected into the tool request context. MCP tokens explicitly
created by a user retain their generic contract.
Codex and DeepSeek Harness assignments provisioned with the `run_scoped_llm`
capability can run concurrent Tasks for one agent, subject to scheduler capacity and the
optional operator limit for the harness. The runtime attaches its Galaris
execution grant to each LLM request. The gateway validates the agent, assignment and active
attempt, then freezes the Task, run and attempt before inference admission. Missing,
stale or conflicting execution identity causes rejection.
Other external assignments have one slot. For those runtimes, fallback by `agent_id`
requires a single active Task from the local registry or its durable lease.
The scheduler counts unexpired leases under the agent's transaction lock. The internal
harness carries explicit `task_id` and `agent_run_id`. The LLM service derives the room's
round and Process from the Task. See [0304](../../../../project/decisions/0304-runtime-llm-call-attribution.md).
The embedded conversation controller retains the `conversation_round_id` on calls without a Task.
For a historical Claude round, an attempt credential binds the round, agent, model and run to the
local gateway. The gateway checks the attempt before sending the request to the provider.
The voice transcription and synthesis pipeline uses the same admission rule as Chat.
See [0327](../../../../project/decisions/0327-embedded-conversation-inference-origin.md).
Hermes operator configuration is owned by
`/api/hermes/configurations` and is no longer exposed by the generic Agent CRUD. Its presentation
remains a contribution from `front/bridge/hermes` to the Agent record tab and the
`Preferences > Harnesses` submenu, without an independent navigation entry.
The OpenAI-compatible Hermes target—URL, token, model, and published port—is internal data
generated by Galaris and belongs neither to this operator configuration API nor to its form.
The bridge must inject the effective model through the Galaris LLM gateway after all Hermes
overrides and remove direct provider credentials; this policy is not configurable per agent.
When an external Console connection is active, the same bridge resolves its effective parameters
through the public surface of `app.connection`, then projects them into Hermes's native terminal
backend after operator overrides. The decrypted private key and host trust remain in
instance-bounded files (`0600`); only their path appears in the Hermes environment. Instance-local
OpenSSH wrappers enforce the Galaris `known_hosts` for both `ssh` and `scp`. An embedded
connection does not modify the native terminal, and removing the external target restores the
previous values.

Operational monitoring is separate from this configuration. The Agents screen calls the generic
`/api/harnesses/agents/{id}/...` routes of `app.harnesses`. The facade resolves the driver's
contribution and exposes only the capabilities actually available. Hermes contributes its adapter
and uses exclusively the host manager `bridge.harness`. Each Hermes agent has its own instance and
container `<agent.code>-agent`; the status, logs, start, stop, update, and restart buttons do not,
however, depend on the Hermes name in the frontend.

The `app.harnesses` catalog merges two sources without conflating them: each bridge provider
supplied by the code has a global activation Param of type bool, while the `Harness` table is
reserved for reusable OpenAI Messages configurations and permits multiple occurrences.
They all share the same card grid, and each agent has at most one runtime `AgentHarness`
assignment. Activation makes a card selectable without hiding it when inactive. An OpenAI Messages
configuration, its secret, and its model are entered only on its catalog page, never on the Agent
record. Disabling a card or deleting an OpenAI Messages configuration destroys the assigned
runtimes and then switches their agents back to the internal harness; the operation remains
forbidden during a nonterminal Task.

Editing an agent never provisions a container. A Harness change first persists the new preference,
marks its runtime `absent`, and destroys the old runtime in the background after explicit
confirmation of data loss. The Agent card's `restart` and `update` actions are the only
recreation commands: they remove any existing instance, then reprovision it in the background. All
containerized providers use the single instance directory `<agent.code>` and the single container
name `<agent.code>-agent`, regardless of the selected Harness. Non-containerized OpenAI Messages
configurations become directly `ready` because they have no local runtime to build.

The Agent record checks nonterminal root Tasks before this change. When they are paused, it names
them, explains that forced termination will mark them as failed, and requests explicit confirmation
before executing that command and then resuming the save. Active Tasks are never terminated
automatically; they remain flagged as blockers until completion.

## Rust backend modules

Qualified native paths select the Rust loop before loading the legacy harness.
The MCP proxy revalidates permissions and the connection in both modes. Starting
with protocol 85, durable LLM transcript reads return JSON from the exact
attempt without reconstructing SDK objects or contacting the provider. Archives
retain opaque data. Reading a transcript does not authorize replaying an effect.

The Cargo workspace is rooted at `back/`. Each module keeps its Rust and Python
sources in the same directory during the migration.

| Module | Responsibility already implemented in Rust |
|---|---|
| `core` | Bounded JSON frames exchanged with the Python backend. |
| `app/agent` | Text Dispatcher validation and Planner generation, validation, blocked-step recovery, synthesis, and next-transition decisions. |
| `app/conversation` | Preparation and validation of Task objectives requested in Chat. |
| `app/harness` | Task and Chat loops, read tool calls, turn reconstruction from the journal, and direct answers for “Respond now”. |
| `app/llm` | HTTP transport, live and replayed Responses and Chat Completions SSE decoding, tool argument reconstruction, and bounded model-output validation and correction. |
| `back/main.rs` | Module composition in the `galaris-runtime` executable, alongside `back/main.py`. |

The owning Python services continue to admit LLM and MCP calls, enforce permissions,
manage persistence and leases, and publish run events. Backend images ship the same
executable. The Rust Harness paths described below can be enabled in development. `make tests-rust`
builds and tests the workspace with the toolchain pinned in the Dockerfile.

The Dispatcher and Planner use this loop for compatible OpenRouter and DeepSeek
models. With protocol 5, Rust builds Responses and Chat Completions requests,
assembles their streams and retains correction history. Each correction stays
attached to the same durable inference, run and Task attempt. An admitted
fallback provider receives the correction with its original tool call identity.
Rust checks plan bounds, work units and inventories, then selects the next
transition from stored state. The Task service applies the transition and
owns the lease and writes. The Python facades continue to enforce permissions
and delivery obligations.

The Rust Harness can run multiple MCP reads for a standard Task using OpenRouter
Responses or DeepSeek Chat Completions. The model receives the authorized tools and exact Document URIs cited
in the objective. Rust assembles the streamed arguments, validates the full batch
before its first MCP call, and enforces the run limits. The gateway binds each
request to the Task attempt. On recovery, the harness reopens recorded provider
streams and checks current permissions before replaying a read receipt. An
incomplete stream or a missing receipt stops recovery at that point.

Protocol 6 shares request construction, stream decoding and receipt submission
between Tasks and Chat. Task lookup and comparison from Chat on DeepSeek verify
the same targets and recovery permissions as on OpenRouter. For a text-only
“Respond now” turn with a compatible model and no configured fallback model,
the Rust Harness forwards conversation history and streams reasoning and text
events. After a restart it replays the exact completed inference. A newer
message interrupts the stream and prevents delivery of the superseded answer.

Protocol 7 runs ordinary text Chat turns with an entirely native MCP catalogue.
Rust builds OpenRouter Responses and DeepSeek Chat Completions requests, streams
reasoning and text, validates each batch of tool calls, and submits receipts with
their original call IDs. The MCP gateway still enforces permissions, human
approval and turn freshness before dispatching an action. The encrypted
checkpoint binds inferences and receipts to their exact arguments. Recovery
replays journaled streams and checks current read permissions and content before
reusing a read receipt. It reuses confirmed write receipts without issuing the
write again and stops on uncertain write outcomes. External MCP catalogs with
tools outside the read-only profile of protocol 15,
multimodal, editor and desktop turns, conversational process
launches and profiles with a configured fallback still use the SDK.

Protocol 8 also runs standard text Tasks with native MCP writes. A direct Task
with an execution scope receives native effects described by its Services and
their accompanying reads. A step with designated tools receives the authorized
functions for that step. Rust drives provider turns, streams reasoning and text,
validates each batch and stops at the exact call awaiting approval. The scheduler
releases the lease and later resumes the same run identity.

The encrypted checkpoint retains arguments, provider call IDs and receipts. The
Task port checks its lease and scope before dispatch. Recovery replays journaled
provider responses and checks the dispatch journal before attempting a write.
A missing Document or Dataset creation receipt can be recovered using the exact
operation identity and current access rights. Uncertain dispatched effects stop
recovery without a second dispatch. External MCP writes, prepared authorization,
Console and Process launches retain their dedicated paths.

Protocol 10 shares the native tool loop with Deep. In development the Rust
Harness handles text submissions on OpenRouter Responses and DeepSeek Chat
Completions with native conversational MCP tools. It keeps the canonical room
history and presents attachments by URI. Approvals remain bound to the exact
submission and suspend the ordered queue. Worker recovery replays confirmed
receipts under a fresh lease. An uncertain dispatched write prevents recovery.

Rust also selects how to recover inference slots in Chat, Deep and Task tool
loops. It replays a completed provider call. The last saved slot can start under
a fresh lease with its original inference identity when no provider inference
was registered and the slot has no tool receipts. An existing operation without
a complete recorded stream blocks recovery.

Protocol 13 manages skills in the shared Rust loop for text Chat, Deep and
Tasks. Rust adds eager guides to the system instructions and advertises the
exact IDs and descriptions of deferred guides for `load_capability`. After a
successful load, the next model request receives the guide and can use
`read_skill_file` to list files or read a section. These reads count against
the tool allowance. The Skill services check authorization and read files.
Recovery verifies package identity and the saved content before reuse.
Mounting a guide preserves the run's MCP scope.

Protocol 15 runs external MCP reads over HTTP or SSE through the Rust loop
for Chat, Deep and standard text Tasks. Chat uses this path when all of its
external tools declare read-only behavior. Deep mounts reads from its
conversation catalog. A Task receives the external reads explicitly selected
in its scope. Rust preserves the call name and ID and checks the receipt's
catalog source. The Services proxy checks permissions, connection settings,
current schema and lease before dispatch. Required human approval pauses
the run. Recovery rechecks permissions and content before returning a saved
read. Connection credentials and authorization metadata stay with Services.

Starting with protocol 17, the backend's Rust transport sends HTTP requests
and streams response bytes for the authorized MCP invocation. It preserves
session headers and forwards SSE chunks as they arrive. Closing the response
or client stops the process and its connection. The MCP SDK manages sessions,
interprets JSON-RPC messages, and applies its redirect policy. Rust bounds
responses, and the transport rejects requests outside the admitted origin.

Starting with protocol 21, Rust discovers the external Streamable HTTP tool
catalog in development. It negotiates with `server/discover` or opens a legacy
session with `initialize`, follows `tools/list` cursors, and closes the
discovery session when it has an identifier. It reads JSON replies and uses
the same SSE decoder as the LLM clients. Services checks permissions and
filters the catalog before exposing it to the agent. The SDK still handles
discovery for legacy SSE endpoints, OAuth, and custom network environments.

Agent MCP inventory and service connection tests no longer need the
Pydantic AI harness. Inventory uses Rust for compatible Streamable HTTP
catalogs in development. Administrative discovery and the conversation
catalog still borrow the caller's pinned HTTP client and bound the number
of pages, tools, and total bytes. OAuth and SSE still use the
harness-independent MCP client.

Starting with protocol 22, Rust also sends `tools/call` for authorized reads
on modern MCP Streamable HTTP servers. Services rechecks the connection,
permissions, and lease before dispatch. Rust relays matching progress
notifications and correlates the JSON or SSE reply. Services validates the
result and records the receipt. The SDK path for legacy sessions is chosen
before sending `tools/call`.

Starting with protocol 27, active signed version 3 provider profiles use the
Rust HTTP client for Chat Completions even outside development. The gateway
decodes raw Chat SSE with the Rust codec and preserves durable inference and
accounting receipts. The Rust Harness can select the same profiles for its
Chat tool loop.

On these Responses paths, protocol 4 shares the SSE decoder between HTTP
transport and recorded fragments. Rust fills missing tool arguments from the
provider's final value when it confirms the streamed prefix. The native worker
produces messages and requires a terminal result before the inference journal
can confirm success. The Python gateway still owns accounting and transaction writes.

## Nominal Sequence

1. The scheduler claims an eligible task with a durable lease and creates a `TaskAttempt`.
2. The adapter converts the ORM model into an agentic contract without exposing SQLAlchemy to the
   driver.
3. The dispatcher builds the route/effort pairs declared by the selected harness, applies
   constraints, and calls a model only if multiple choices remain. One choice is deterministic;
   incompatible constraints fail even without a configured model. The decision and available
   choices are persisted. It distinguishes difficulty from decomposability:
   an explicit, bounded, mechanical, and easily verifiable operation remains `EXEC standard`,
   including when it uses multiple tools or applies an already-authorized destructive action.
   Risk determines the safeguards, not the effort. A genuinely complex, coherent deliverable
   produced through multiple research, construction, verification, and delivery passes remains
   `EXEC high`. `PLAN` requires multiple independently executable units of work whose durable
   results benefit from coordination, even with a shared goal, progress log, and sequential order.
   Each unit must be separately completable, verifiable, and recoverable; chapters and passes of
   the same document are insufficient, even when saved separately. If separation or the benefit
   of coordination is unclear, `EXEC high` is preferred. An explicit forced choice is honored
   without hidden reevaluation.
4. The planner runs when the dispatcher selects that route from the harness's
   capabilities. `EXEC high` runs directly. The
   planner receives all names from the effective MCP catalog, without a global cap, followed by a
   detailed hybrid top-k calculated after permission filtering. The catalog version is persisted
   with the plan, and each selected identifier is validated against it. The model tier and its
   `reasoning_effort` are two independent LLM profile settings: the pair is resolved and frozen in
   the run identity before entering the driver.
   The canonical scale is `none`, `low`, `medium`, `high`, `xhigh`, `max`; an absent value means
   “automatic.” The historical `minimal` value is normalized to `low` and is no longer emitted.
   Managed bridges and harnesses adapt this scale when their runtime uses different levels.
   A Task may nevertheless carry an explicit `reasoning_effort_override`, selected at Chat
   admission with `@effort`. This command directly implies `@task`, while `@task` alone retains
   the profile's reasoning effort. Both control tags are removed from visible text and their
   intent is carried in server metadata. The durable value takes precedence over every text level
   of the profile for constructing the objective, the dispatcher, the planner, the
   synthesis, and the executor. It is inherited by planned or delegated descendants; it changes
   neither the `standard`/`high` execution effort nor specialized image, audio, or vector usage.
   Once `PLAN` is selected—automatically for multiple genuinely decomposable units or explicitly
   by the creator—the planner produces the plan skeleton in a single pass. It prioritizes one
   complete workflow repeated per independent item: each file to process receives a Task that
   reads, transforms, writes, verifies and records its result. A unique coherent task stays one
   leaf, even when complex or explicitly routed to PLAN; its phases, chapters, components and
   implementation files are not autonomous units. Forcing PLAN changes orchestration, never
   the requested outcome into merely writing a plan.
   A leaf declared `item_work=mechanical` can group up to five known items for trivial
   deterministic operations with a simple batch check, without discovery. Substantial per-item
   work (`substantial` by default), larger batches or unknown sizes require decomposition.
   This rule does not change PLAN activation.
   For collections, a discovery Task prepares a complete bounded Dataset inventory. The server
   verifies its receipt and access rights, freezes the items and expands one Task per item in
   bounded waves. Workspaces and their documents remain sequential: ordering never requires
   merging an entire collection into one leaf. Retrying preserves successful items, the frozen
   inventory and effect journals, then resumes the failed item.
   See [0140](../../../../project/decisions/0140-progressive-plan-collections.md).
   This policy comes from the Markdown Param `ai.planner-system-prompt`, also copied into the
   Planner datasets in the Lab. The server separately adds the effective limits and the
   clarification-cycle and work-unit contracts, taking precedence over conflicting decomposition
   guidance; these safeguards are not experimental text.
   Each text mechanism reads its shared level from the agent's single effective profile:
   `ultra-low` for Dream, `low` for the dispatcher and rapid conversation, `standard` for the
   executor, and Goal tracking, and `high` for the high executor, planner, and Lab.
   `Agent.profile_id = NULL` selects the current profile; a populated identifier selects only that
   profile, and an empty column consults no other profile. The planner's model is reused for its
   final synthesis.
5. The registered providers compose the session, shared context, and their metadata. Messenger
   context is frozen at the position of the triggering message and inherited by every plan leaf;
   more recent messages therefore cannot retroactively modify an execution that has already been
   admitted. The canonical journal remains the source of truth. A Task originating from the
   conversational control plane retains the triggering message and its server metadata in
   `Task.data`, but no longer duplicates the complete history in `Task.messages`. If admission has
   already produced a standalone objective, the dispatcher receives that label and objective
   directly; providers no longer reread the Messenger, Memory, or historical continuity session
   consumed by that call. Room and interlocutor context remains deterministic in `Task.data` and
   `messaging_context`, while the Working Set and contributions from the plan, and
   harness may still enrich the current work. For other Tasks, the Memory provider receives
   structured identifiers so that a name included in the request can never serve as an identity
   boundary. For a human Task, recall combines nonconversational memories and those of the
   current contact while excluding those of other contacts; the Topic assigned to the Task is
   deliberately ignored as a hard boundary, but recall may infer an additive thematic prior from
   the request. Contact labels do not dilute the semantic request. The automatic brief
   directly injects the already merged bounded top-k from lexical, vector,
   and graph ranks, without a second absolute threshold.
   A local failure is recorded but does not block the Task. The Working Set provider additionally
   reads the root Task registry and injects exact references to active resources. For documents,
   it checks the executing agent's current permissions before passing references and indicates
   read or edit access. The registry is shared across the tree, and the resources shown inform
   the assigned objective without adding a document deliverable.

   Outside admission with a standalone objective, providers also publish structured
   nonconversational candidates for a human Messenger origin. The composer deduplicates, ranks,
   and bounds them, merges resources sharing the same canonical URI, then freezes one capsule per
   exact contact on the root. It brings together recent Tasks, resources from their Working Sets,
   and memories sealed to the contact, never filtering by Topic. Messenger history remains the
   distinct native projection, and its messages do not enter this capsule. Children and retries
   reread the manifest; only the current Working Set continues to evolve. Without a proven
   contact, the collective room is not used as a fallback. A direct conversation, including a
   real-time audio session, has no root Task in which to freeze a capsule: providers then search
   recent documents from completed Tasks and rounds for that agent and contact, render their
   `document://` URIs in the session's continuity section, and exclude temporary files and
   unverified free text. Related Tasks presented to the controller retain all active or upcoming
   entries, human pauses no older than 24 hours, and the two most recent terminal ones if they are
   less than an hour old. Each exposes its local creation date and `state_since`, based on the
   latest update with creation as fallback, with an objective limited to 250 characters. The
   prompt distinguishes this `Continuity context` section from durable recall rendered under
   `Long-term memory`.
   The catalog of assigned Processes follows a separate rule: all are injected up to ten; beyond
   that, exactly the ten most relevant to the current request are retained through multilingual
   semantic ranking with lexical fallback, without a threshold. A matching Process has absolute
   priority during Task admission.
6. The resolver freezes the model, target, effective capabilities, limits, trace context, and
   `AgentRunContext` in the `AgentRunRequest`. The canonical agent snapshot—name, gender,
   position, personality, and job description—is rendered in the Task system prompt foundation.
   It governs, in particular, style, writing choices, author, and any explicit signature
   preferences for produced content. The facade binds the logical `run_id` to the current
   attempt, then validates its serializable, secret-free `AgentRunEnvelopeV1` projection. This
   envelope carries the complete system prompt to network harnesses; Internal and Hermes
   reconstruct the same tree from the same snapshot before their runtime additions.
   Progress, checkpoint, and event-projection callbacks remain isolated in the local
   `AgentRunControl`.
   An `LLMCall` is a low-level inference trace, independent of the Harness concept. A direct
   conversational call carries its `ConversationRound` without a Task; a Task call carries the
   Task and its attempt; when that Task originates from the conversational control plane, the same
   call cumulatively retains the Task, attempt, and originating round. The round expresses
   conversational provenance, while the Task and its attempt remain the owners of execution and
   its accounting. The Harness receives only the Task and run identities; the LLM service derives
   the round again on the server, cross-checks the durable `ConversationTaskLink` against the
   `conversation_round_id` frozen in the Task data, and rejects any divergence. The `purpose` field
   distinguishes, in particular, `agent.dispatch`, `agent.planning`, and
   `agent.exec`, independently of the concrete Harness.
7. The facade invokes the registered driver, normalizes its streamed or nonstreamed mode, enforces
   a single terminal result, and projects semantic events into the `TaskAttempt` timeline. Token
   deltas are not persisted. A shared safeguard observes reasoning blocks and generated text:
   beyond 30 consecutive repetitions of the same pattern (up to 128 lexical elements,
   including patterns split across transport fragments) without tool activity, it closes the
   stream. The internal harness intercepts that pattern before the facade, removes repeated
   reasoning from model history and warns the model to change approach using authorized tools.
   At most two recoveries share the original budget and effect journal; completed writes are
   preserved. A persistent loop terminates with an unfinished-work diagnostic. Other drivers
   retain the shared guard's terminal failure. See [0176](../../../../project/decisions/0176-guided-reasoning-recovery.md).
   The live Conversation and Task surfaces strictly share the same content contract: each
   interaction is an `AIMessage`, their accumulation is an `AIResult`, and the authoritative
   terminal result is also an `AIResult`. WebSocket envelopes may add ordered control signals
   (`started`, `reset`, `finished`), but never define a second message DTO, never reconstruct a
   false stream from terminal text, and never mix `thinking` blocks into the visible
   conversational response.
   A Galaris-owned Harness may activate the shared client's optional SSE extension. The Claude
   Agent runtime thus publishes tool completions and public reasoning blocks as `AIMessage` during
   the run, then the authoritative final response and its session identifier in the terminal
   result. Its model calls pass through the Galaris Anthropic gateway. DeepSeek consumes the
   notification callback from its pinned SDK: its actual `assistant/chunk` deltas, reasoning, and
   tool results replace the former content-free keepalives. Its model calls likewise pass through
   the Galaris gateways and populate correlated `LLMCall` records.
   The Codex runtime embeds the official Python SDK and its local App Server in a dedicated
   container. It translates its final response into Chat Completions chunks and its public
   reasoning comments or summaries into semantic `thinking` events, retained in the Task's
   reasoning steps. Public deltas are streamed immediately with a stable `stream_id` per block;
   live projections concatenate them without persisting a step for each fragment. No
   `agentMessage` delta is considered terminal before the end of the turn: the last final item
   becomes the response, and all its predecessors remain reasoning. Each App Server
   `itemId` + `summaryIndex` pair forms a distinct block; late completion never replaces an
   already observed fragment, and every divergence is added as a new block. It interrupts the
   turn if the client closes the stream, mounts the runtime's own persistent working directory,
   and projects skills into `CODEX_HOME`. Its Galaris MCP server is mandatory and authenticated
   with an agent-specific system token; canonical resources and memory therefore remain governed
   by Galaris. This token also authenticates the App Server's private Responses provider at
   `/api/llm/openai`. Codex receives the native model name frozen by `app.agent`, while the
   corresponding Galaris code is propagated in a correlated header: the gateway thus resolves
   exactly the `Agent Executor` model in standard mode or `Agent Executor high` in high mode of
   the effective profile, without a second resolution in the runtime. Each Responses request
   produces an `LLMCall` correlated with the run; its native usage and any provider cost are
   retained before falling back to configured pricing. The Codex runtime therefore no longer
   contacts ChatGPT authentication directly.
   The internal harness applies the same terminal invariant to Pydantic AI events: deltas
   preceding tools remain visible as progress, then the `AgentRunResultEvent.output` exactly
   replaces the final result. For a profile and model whose bridge declares a native Responses
   policy, it directly uses Pydantic AI's Responses adapter through Galaris's in-process proxy,
   without Chat Completions conversion. The policy selects the routed model profile and compatible
   extensions so that reasoning and tool calls are preserved without sending a field specific to
   another provider. Other models remain on the compatible Chat Completions adapter. Hermes
   retains `assistant.completed` as authoritative and now publishes the `thinking` blocks and
   tool completions restored from its session live.
8. The structured result is applied to the task contract, then the SQLAlchemy port persists the
   transition and produced data.
9. Terminal observers record only the necessary deterministic projections. No driver or Harness
   implicitly transforms terminal text into a Messenger send: it returns the `ExecutionResult`
   and retains only the room context required for explicitly called attachments, interactions,
   and tools. For a Task originating from a text round, `app.conversation` guarantees projection
   of the result into Messenger and skips it when the terminal result already contains proof of
   successful delivery. A direct Messenger Task without a conversational link must perform any
   requested send through an explicit tool. Searching for new memories in Tasks belongs to the
   opportunistic `app.dream` scanner and does not run on this path.
10. The scheduler closes the attempt, releases the lease, and optionally schedules the next step.

The terminal notification separates required text from optional attachments. Discovery, transfer,
and receipt persistence can fail without blocking the text; attachment preparation has a 15-second
deadline to preserve the notification lease. References to unconfirmed attachments remain in the
text. An exact result already delivered to the room is never sent again, even when attachments are
still missing. A text transport error remains an `UNKNOWN` delivery without automatic replay to
prevent duplicates; ancillary errors alone do not produce this state.

## Run Identity, Envelope, and Timeline

`AgentRunIdentityV1` distinguishes four levels that must not be merged: the durable Task, its
lease-bound attempt, the logical run retained during a compatible resumption, and the opaque
identifier possibly assigned by the runtime. Resuming the same objective with the same driver
retains the logical run; changing the driver creates a new identity.

`AgentRunEnvelopeV1` is the future transport boundary. It contains neither secret driver
configuration, nor a SQLAlchemy object, nor a Python callback, nor a host path. Resources are
referenced by canonical URI, and variable fields are bounded. `AgentRunRequest` remains the local
contract so that current drivers retain their control plane without accidentally making it
transportable.

The durable timeline is a bounded projection in `TaskAttempt.data`. It retains identifiers,
sequence, event type, tool summaries, and the compact terminal result, with normalized usage when
available. The `ExecutionResult` carried by the Task remains the complete source of truth; a
timeline projection error never turns a successful external effect into a replayable failure.

## Checkpoints, Effects, and Concurrency

Internal checkpoint version 5 logs each call before execution and then its result, and preserves
deferred authorization calls with their original identities. Unknown tools
are considered non-idempotent and exclusive. Standard MCP annotations
`readOnlyHint` and `idempotentHint` from an external server supplement the native tool policy,
without ever making a tool marked destructive replayable. Reads and idempotent operations can
be retried after interruption. Only tools marked `safe` may share a bounded concurrency window.
After the lease is replaced, the harness resumes the original tracked MCP call with no
dispatch claim before requesting another model response.
A claimed non-idempotent call without a receipt requires reconciliation.
The console helper v2 can resolve this state using a remote receipt linked to the UUID recorded
before execution. Reconciliation remains bounded and keeps the same SSH target. Manual retries
preserve the journal; a replaced or expired attempt cannot write checkpoints. The latest state
is also archived in `TaskAttempt.data.agent_checkpoint`.
See [ADR 0093](../../../../project/decisions/0093-tool-outcome-evidence-and-console-recovery.md).
A previous conservative classification may be repaired on resumption when the current native
contract now explicitly declares the same tool `read` or `idempotent`; the interrupted call is
then closed as retryable. An unknown or non-idempotent effect without evidence stays blocked.

The execution barrier allows multiple safe readers to progress together, but gives priority to a
waiting writer and returns results to the model in invocation order. This policy remains
deliberately pessimistic: declaring a function safe is a contract decision, not an inference from
its name.

A Claude Task retains the tool call limit set when its run was admitted. Each call admitted to
dispatch reserves a slot in the checkpoint, including reads. A resumed run inherits the limit
and its used slots. Direct recovery and continuation after human approval both reuse the
original call's reservation.
Historical Claude conversation admissions keep these values on the round attempt or the
Deep submission.

Claude returns errors from explicitly read-only external MCP tools to the model. The server
rechecks `readOnlyHint` before dispatch. A `destructiveHint: true` annotation requires effect
journaling even when the tool also declares itself read-only.

Before each model request, history is compacted according to the resolved context window.
Service call/return pairs remain atomic units, and the most recent elements are retained within the
remaining budget. The JSON arguments of a tool call remain structurally valid: compaction bounds
their large values without removing required fields. The historical Chat adapter locally
summarizes large old results with their fingerprint. The internal harness retains outcome,
pagination and revision controls in valid, bounded JSON previews, including collections
of small values. New results too large for the context also receive an explicit preview.
Original results and call identities remain recorded; a preview proves neither an empty
source nor a failed read, and its marker prevents accidental writes of abbreviated content.
See [0103](../../../../project/decisions/0103-tool-errors-return-to-agent.md).
When the provider policy permits it
(OpenAI/Codex and xAI), the Responses adapter calls `/responses/compact` on the old prefix,
retains the last two atomic blocks, and reinjects the encrypted element. Other Responses policies
use local bounding. Storage, summarization, context, and reasoning replay options are likewise
specific to each policy. If native compaction fails, local bounding remains the explicit fallback.

## Usage and Cost

Drivers report a shared `AgentUsage`: input and output tokens, cache, reasoning, requests, tool
calls, and cost. Each dimension carries an explicit quality. The internal harness normalizes
Pydantic AI usage; Hermes aggregates its correlated LLM calls through the Galaris gateway and
marks missing dimensions as `partial` or `unknown`. The shared client for managed network
harnesses similarly aggregates the `LLMCall` records for the `run_id` used by Claude Agent,
DeepSeek, and Codex;
runtime-specific telemetry is used only as a fallback when no correlated call exists. The exact
cost reported by the provider takes precedence over token-based estimation, preserving dynamic or
tiered pricing when exposed.

Each `LLMCall` separately retains the decoded provider body in `raw_response` for an ordinary
response. A Responses stream retains only the JSON value of the SSE `data` field from its terminal
event (`response.completed`, `response.failed`, `response.incomplete`, or `error`), without the
`event:` and `data:` prefixes or the SSE separator. This value carries the complete final state
without repeating deltas or intermediate envelopes; a Chat Completions stream, which does not
always have an autonomous final object, retains all observed SSE lines in their original order.
This audit trace is captured before normalization into text, reasoning, and tool calls; it is
neither reconstructed from these projections nor used as the Task's business result.

A planned leaf that finishes with a result beginning with `BLOCKED:` gives the planner one
recovery opportunity. It receives the cause, acquired results, remaining steps, and effective
catalog, then chooses either to insert a safe, materially different action or to stop the plan.
A newly blocked leaf never triggers a second replanning. Unexecuted steps are marked as skipped in
their metadata and excluded from the synthesis; terminal failure remains communicated through the
durable conversation link, or directly for legacy Messenger Tasks that do not have that link.

## Working Set and Deliverable Postconditions

An explicitly requested independent closing action, such as updating a durable report even
after failure, uses a trailing `run_after_failure=true` leaf. Other dependent steps are skipped;
only closing actions execute, with failure diagnostics in their context. `plan.failure_task_id`
retains failure across closing actions and restarts. A successful report does not make the plan
successful: synthesis communicates the partial result, cause and requested decision, and the
parent ends in `ERROR`. Failed work is never retried automatically. A manual retry rearms closing
actions to update their reports, preserves other successful work and resumes at the first
unfinished step.

The Working Set is a versioned registry stored in `Task.data["working_set"]` on the plan root. A
typed entry carries at least a stable role, a resource type, an exact reference, a state
(`active`, `superseded`, `stale`, or `failed`), and the producing Task. It copies neither a
document's content nor a file's bytes. A new active reference for the same role marks the old one
as `superseded` without deleting it; subtasks read and update their root's registry under a lock.

After the actual success of a native tool, `app.services.resource_effects` promotes its effect into
this registry. The first document created receives the `primary_working_document` role; subsequent
creations each retain their URI and a reference role. Later steps must read or edit them by UUID.
File writes record the exact provider URI. A Messenger delivery or sharing upload separately
produces an `artifact` and a `delivery_receipt`; a textual success message is not sufficient
proof. A business error from a file, document, or Messenger tool must propagate as a tool error
and produces no active resource.
A mutation directly applied to the exact durable URI named by the objective, however, constitutes
the requested placement: it must not be artificially copied into Messenger. For a repository
manipulated through `console://`, a `console_exec` completed with exit code zero and containing
`git push` records a durable `git_remote` receipt; command text without a successful result never
qualifies as a receipt. The terminal guard correlates each produced source with its destination or
receipt: delivering another file, copying only to `console://`, or obtaining a nonzero exit code
does not satisfy the contract.

Each materialized leaf additionally carries `artifact_policy` (`none`, `intermediate`, or
`final`) and `delivery_policy` (`forbidden` or `required`), normalized by the server from the
plan's exact tools. These policies are omitted from the input schema sent to the model, but
remain serialized in persisted plans and API responses. Explicitly supplied values are still
validated; hiding the fields does not relax effect constraints.
An intermediate leaf receives no delivery tool, even if the runtime
spontaneously wants to publish its file. Only a leaf that explicitly declares a send or sharing
tool may produce the final artifact and its receipt. Messenger sending copies the file to the
destination provider without deleting its source.

The planner cannot finish a plan announced as successful if its deliverables require a document
without a primary document, if a produced file has no active final artifact, or if a Messenger-
originated Task has no delivery receipt. Recovering a failed direct execution with an empty model
response requires a delivered artifact and its matching native receipt. A direct execution reported
as successful retains its driver's terminal result, as specified in
[ADR 0101](../../../../project/decisions/0101-dispatch-without-action-judgment.md).
Plan leaves retain explicit messaging tools, but their terminal
text is never sent automatically: only the root Task carries the automatic fallback delivery.
A separate progress message does not qualify as delivery of the result: the fallback is removed
only if the exact terminal text has already been successfully sent through Messenger.

The terminal check correlates the artifact and its receipt through the producing Task, source URI
and recorded destination. A receipt for a different file, destination or Task cannot validate the
deliverable. Stale or failed resources do not prove an available output. In-place updates require
the whole URI named by the objective, rather than a prefix of another filename. Recovery from an
empty model response after delivery uses the same correspondence and preserves the failure when
the evidence does not match. Conversation-owned automatic delivery retains its own path after SUCCESS.

If the latest work produced a verified file but stopped before any delivery call, the root retains
a `delivery_recovery` marker with the path, destination, and producing leaf. An explicit retry
reopens only that leaf, preserves its effect journal, and directly executes the single authorized
native tool with those verified arguments, without an LLM request. This deterministic execution
reuses the MCP authorization projection and effect record. A delivery already attempted without a
receipt remains ambiguous and is never blindly replayed. The terminal pass triggered by a budget
guard is strictly tool-free and limited to one request: it reports persisted facts
without performing new work.

After three consecutive identical tool results, the internal runtime asks the model to change
approach, reread relevant skills, or check arguments. It distinguishes repeated errors from
successful calls without progress. All results in the current batch are preserved before this
guidance; tools remain available within the same run and budget. If no alternative can proceed,
the agent explains the three errors and what remains blocked.
When native execution evidence confirms an argument validation rejection, the internal
harness reuses that rejection for identical arguments in the same run. Corrected arguments
are dispatched normally. Permissions, revision conflicts and uncertain effects still follow
their respective recovery paths.
See [0103](../../../../project/decisions/0103-tool-errors-return-to-agent.md).

During an internal harness Task, a second consecutive read of the same versioned HTML
page prompts the model with the exact continuation arguments or confirms the end of the
document. From the fourth consecutive read onward, the harness stops the loop if another
read followed that guidance. It waits for the current tool batch to finish. The Task retains
recorded results and exposes a failure without automatic retry. Duplicate receipts in
the model context keep their page coordinates and cursor. One copy of the full blocks is
retained within the context budget.

## Conversational Rounds and Real-Time Audio Sessions

Service cards represent invocation updates rather than text fragments. `tool_call_external_id`
(together with the retry number when present), or otherwise `stream_id`, matches live events
with snapshots without concatenating or double-counting the result. Hermes preserves this
identity through session history and checkpoints. The terminal Task projection includes
AIMessages with bounded content and without arguments or structured results; its tool list is
authoritative, including for harnesses without invocation IDs. Distinct invocations of the
same tool remain separate cards even when their content is identical.
Hermes also publishes text and `thinking` blocks with a persisted identity and
`stream_mode="snapshot"`: their cumulative content replaces the block already received
over HTTP. The default `delta` mode appends only the incoming fragment. Terminal results
remove extra live copies of legacy reasoning blocks; the HTTP snapshot of a completed
Task applies the same reconciliation when the terminal event was missed.

Streaming preserves the structure `AIResult → AIMessage → fragments`. A `stream_id`
identifies a text or reasoning part: deltas extend that message, even when other messages
interleave, while HTTP and terminal snapshots replace its cumulative content without
duplicating it. The internal harness publishes reasoning from its first fragments and
preserves message identities when batching text over time. The conversation scheduler and
both voice engines use `ConversationRuntimeStream` to publish the same result to Chat.
Audio turns therefore publish their messages before speech synthesis completes. Each event
is ordered by round, attempt, and sequence; the client retains observed reasoning and rejects
events from older attempts. The stream remains ephemeral; the final trace and Messenger
messages provide persistence.
During a run, the activity API provides the current snapshot to recover from a reconnection
or a missing sequence. During slow publication, plain fragments of one identified block
are coalesced into a replacement with its starting cursor (`base_sequence`). Mixed bursts
retain the full snapshot. Every critical write checks the lease token,
including finalization after transport.
See [ADR 0062](../../../../project/decisions/0062-identified-message-streams.md).

A human Messenger message is linked directly to a round in its `Room` by `app.conversation`.
Its scheduler claims only the round and uses the effective agent profile's `low` text level.
New rounds use Pydantic AI. The selected harness executes Tasks. Earlier rounds without a
checkpoint or effect also move to Pydantic AI. Rounds with a checkpoint or effect close with
their records preserved. The MCP relay checks the call identity, active attempt and Service
permissions before forwarding a read or action available in the conversation catalog.
An invented dialogue turn invalidates that response's tool calls and is removed from the
assistant history sent back to the provider.
An empty column is a
configuration error and does not fall back to the executor or current profile when the agent has a
personal profile. The Hermes driver is never used as a fallback. The toolset is a dedicated
projection: active connection, a tool on its Service's allowlist, effective permissions, and
the runtime profile. Built-in Services get their allowlists from code. Custom Services need
an opt-in for each tool at discovery and invocation. An external MCP connector with an empty
allowlist is skipped.

The embedded harnesses use the Galaris proxy for external MCP tools. The effect journal and the
active run lease govern each dispatch. Authorization and continuation metadata stay inside
Galaris. The proxy reserves native function names for their original tools.

When a plan step selects tools, Claude initially sees that selection and its companion tools.
`search_deferred_tools` uses the shared catalog to find other authorized tools.
`call_discovered_tool` uses their exact names and arguments. Search and dispatch both recheck
current visibility. The effect journal and approval recovery use the physical tool's identity.
Search results expire at the end of the attempt.

Embedded Claude and Pydantic AI use the same library and personal skill assignments. Claude
receives eager guides and the deferred skill catalog in its system prompt. The `load_capability`
tool loads a deferred skill by ID. `read_skill_file` reads a resource or Markdown section of a
loaded skill. Every load or read checks current permissions. When an SDK session resumes,
Galaris preserves tool call pairing in the transcript and replaces the old skill result
content so the engine can consult the current catalog.

A Claude tool authorization blocks the next inference as soon as the wait is durable. The
checkpoint binds the original tool call to the run and can carry the sealed SDK session. The
attempt resuming an approval revalidates its lease and current Service permissions, dispatches
the original operation, and continues with the receipt. When the SDK session is unavailable, it
rebuilds the context from the original message and earlier receipts. Attachments are prepared if
resuming calls the model again. If a tool effect was confirmed before the reply failed, the result
reports both the confirmed effect and the original failure. New model calls belong to the resuming attempt.

In ordinary Chat, Pydantic AI stores its journal in the round's encrypted checkpoint. A newer message can invalidate
a pending authorization. A tool already running settles before the earlier turn stops. Messages
and model calls retain their original round.

The conversational dispatcher profile responds directly to humans and arbitrates `EXEC`/`END`
for a message emitted by another AI. This `END` terminates only the conversational round without
a response; `EXEC` always launches the direct controller with `standard` effort. This profile
exposes neither `PLAN` nor `high` effort. `END` is no longer part of the active
Task dispatcher contract, which is limited to `EXEC`/`PLAN`. Neither structured output asks the
model for a justification: they contain only the routing fields that are needed and are capped at
256 tokens. The historical field on the durable decision remains reserved for locally produced
diagnostics and deterministic decisions.

The conversational system prompt is distinct from the executor's, but reuses its identity
contract: name, gender, position, personality, and job description. It adds the current temporal
and social context, the authorized native inventory, and the compact catalog of Processes
assigned to the agent. It separately renders the Services from active connections reserved for Task
mode, without repeating those authorized in conversation, and prohibits inferring a lack of access
from this: if the request requires one of them, admission through `task_run` is
mandatory. Its rules require an immediate response for short work; long work first launches a
matching Process with `process_start_conversation`, or otherwise creates a Task with
`task_run`, without ever waiting for completion.

Text rounds carry live data in a `galaris_turn_context` block in the user message.
It contains the current agent's active Goals, active Tasks and Processes, pending
interactions, authorized agenda, Memory recall, and continuity. The admitted messages
follow the block. History keeps its native roles and attachments. System instructions
carry the operating rules and advertise skills mounted for the round. The snapshot is
bounded by its sources and grants no additional rights.
The text executor uses the admitted message in its native user role. Its turn guard
adds a bounded reminder only when that message is missing from the model request.
Text and turn-based voice render their native tool inventory from the mounted MCP
server. Each tool still checks current permission and approval before acting.

For a human, the reply gate returns `EXEC standard` without inference. If the effective
profile configures Decision, the dispatcher then analyzes the message, attachments, pending
interactions, active work and assigned Process catalog. Two independent choices identify an
answer or follow-up to existing work and a new process to launch. When both catalogs are
complete and empty, both choices resolve to `none` without an inference. The executor receives exact
references and `not_evaluated`, `uncertain`, `none` or `selected` states near the end of its
prompt. Without a model, after failure or without a sufficient conclusion, it must identify
the pending request and select and launch a suitable Process itself when needed. A partial
catalog cannot prove that no Process applies. Analysis performs no effects and does not change
the Task dispatcher. Direct voice paths retain this responsibility in the executor.
See [ADR 0194](../../../../project/decisions/0194-conversation-decision-routing.md).
The executor chooses tools and durable work admission.
The controller no longer judges a successful response: missing admission, missing tool activity,
or repeated wording never trigger another execution. Execution errors reach the scheduler,
whose retry budget and protections against duplicated effects remain applicable. `requires_action`
also disappears from Task dispatcher and Lab contracts. Internal and Hermes drivers accept a
successful result without subsequent action or artifact judgment; effect receipts and delivery
recovery retain their own contracts.
A directive containing `@task`, `@plan`, or `@effort`, regardless of its position in the message,
short-circuits the dispatcher and conversational runtime even earlier. In native Chat, these
controls are removed from the visible message and projected into metadata before admission;
tags still present on external transports are parsed deterministically, then the canonical
operation creates a Task linked to the round before its confirmation is published in the room.
The prompt proactively requires fresh wording in a single pass. For AI peers, the dispatcher
retains its loop limits and `EXEC`/`END` gate. It performs no validation retry: malformed
structured output immediately triggers its deterministic `END` fallback.
Every new root, including one requested by `task_run`, nevertheless goes through a
dedicated structured call at the effective profile's `standard` level. This call directly
reconstructs the standalone `label` and `objective` from the canonical chronology, frozen turn,
Memory, continuity, related work, URLs, and attachments. Service arguments are only hints, and
references absent from the context are rejected. Its system instruction is the administrable
Markdown Param `ai.task-objective-system-prompt`. The server separately injects the room,
interlocutor, and dispatch controls. It verifies idempotency before the call and round freshness
afterward; no intermediate object is persisted.
When the source request already quotes the exact current messages, the prompt refers back to
that quotation. Distinct annotations remain in the chronology, and provenance checks still
use the full context.
These directives never make the conversational controller plan: they use a deterministic `EXEC`
path, then call the canonical admission operation before any
conversational LLM runtime. On a durable Task, a message directive is a preference negotiated
after resolving the routes declared by `AgentDriverSpec.pipeline_policy`; it therefore cannot
activate a step that the driver does not expose. Only an explicit creation `forced_route` remains a strict
constraint.

A simple stop command with a unique active target can execute before the dispatcher and
conversational model. Attachment resend requests are interpreted by the model, which selects
the canonical resource and destination before calling an authorized tool. Document text cannot
trigger delivery through keyword detection.
A dispatcher-model failure immediately applies the bounded fallback route:
`EXEC` for a human and `END` for an AI peer. Text emitted before a tool call remains in the
audit trace but is removed from the Messenger response; only the response produced after the last
successful effect is visible.

Option-based interactions follow the same separation. An exact number or alias is applied without
an LLM. An unrecognized free-form response continues the conversational flow with the pending
choices projected into its exact scope. The conversational model may then select only an option
persisted by `chat_choice_resolve`; it must request clarification rather than infer
ambiguous consent. When the message redirects the work, it may reject the now-obsolete approval
and call `task_run` with `AMEND_CURRENT` or `AMEND_QUEUED`. `app.task` remains the
sole owner of durable interruption and resumption.

The three executor system prompts—Task, text conversation, and voice—are built as ordered JSON
trees `galaris.system-prompt/v1`, then converted to Markdown by a single renderer at the model
boundary. Each tree ends with a `raw_markdown` node fed by the Param corresponding to the
executor. This suffix is never selected by an LLM: `ai.executor-system-prompt` covers Internal
and Hermes, the conversation Param covers text rounds, and the voice Param covers both the
pipeline and native realtime. The common rule separating immediate dialogue from background
action comes separately from `ai.conversation-action-policy`; it is injected into the
conversation and voice prompts and frozen in the corresponding Lab runs.
This policy classifies each requested result into four paths: direct response, small governed
conversational effect, assigned Process, or background Task. Bounded Memory operations, state
consultation, and explicitly exposed interaction resolution remain foreground operations; an
external effect corresponding to a Process retains absolute priority over a Task. The Process
catalog no longer repeats this arbitration in short prompts: it provides only the selected metadata,
while the conversational policy is its sole owner.

This policy also owns capability-limit handling: a function absent from the round, incomplete
discovery or an earlier assistant refusal does not prove impossibility in a Task. The Task
can investigate a method; verified limits, ACLs, human denials and pending approvals remain
authoritative. Text, turn-based Voice and realtime receive the same local projection of
Services excluded from conversation, without remote discovery or mounting additional tools.
No additional classifier runs. Updates preserve customized prompts; see decision
[0297](../../../../project/decisions/0297-unified-conversation-capability-policy.md).

The three executors share a single `Untrusted data boundary` node placed before context data.
Memory headers and conversational rules no longer repeat this hierarchy. Short prompts also open
with a first-person declarative identity and add an embodiment reminder immediately before the
configurable suffix; this recency repetition is intentional and distinct from policy duplication.

In text and voice conversations, each native message exposes only a visible envelope
`[local ISO timestamp | author]`. Pydantic AI simultaneously retains its timestamp and
structured sender data for the trace; Hermes receives the same textual projection. The human/
assistant role remains that of the native protocol, and attachments remain in their original
message. Language, channel, room, current sender, location, and continuity state are rendered
once in the `Turn context` or `Call context` system node. Terminal cleanup still accepts legacy
cartridges and `<galaris_message_context>` for historical sessions.

Before the runtime call, the text controller also composes the shared context providers.
Governed memory recall is injected into the prompt, and its safe telemetry (query, count,
truncation, identifiers, and any error, without copying recalled content into metadata) is
retained in the `ExecutionResult`. Voice receives the same projection through its
`AgentRunRequest`. Monitoring therefore always displays a memory tab for both surfaces,
including when memory is disabled, empty, or not consulted. Technical labels such as
`Conversation — <agent>` are generic: the recall query uses the bounded user objective so that
it does not replace the current subject with the runtime name. The initial Task projection
filters older work by state and bounds each objective, without limiting the number of still-active
work items. The model may call `task_list` to find an older Task. This call remains
limited to root Tasks in the current conversational context, omits their large results, and
retains active Working Set references; `task_get` provides bounded detail by UUID.

Galaris imposes no output cap or cumulative token budget on Task, conversation, and voice
executors, or on specialized LLM mechanisms. An already assembled history or prompt must never
prevent a response because of an application bound. The physical context window and provider-
specific limits still apply. Dream mechanisms likewise do not add a Pydantic AI
`request_limit`: their validation retries remain bounded by the output contract or by their
explicit business loop. In their tracking, `attempts` counts claimed executions of the mechanism,
while correlated LLM requests are counted and displayed separately: one execution may contain
several. A text round, which must remain short and delegate substantive work, nevertheless has a
five-minute wall-clock timeout: it prevents a suspended runtime or tool from renewing its lease
indefinitely and blocking all subsequent room messages. Its scheduler renews the durable lease
during execution and also cancels the stream if the ownership token disappears; a single round
therefore cannot continue in two provider calls.
Each native MCP tool additionally has a wall-clock timeout bounded by
`TASK_TOOL_TIMEOUT_SECONDS` (300 seconds by default), shorter than the action inactivity timeout.
A suspended file provider or network call thus returns a recoverable tool error to the runtime
instead of immobilizing the entire Task. `TASK_ACTION_TIMEOUT_SECONDS` is a durable progress
watchdog: each checkpoint or semantic event resets it. Total duration is therefore not bounded,
and a Task may remain active for several days; only continuous absence of progress for the
configured duration ends the attempt with an explicit diagnostic.
The internal harness also resets this watchdog while generating tool arguments: a nonempty
delta already journaled by the gateway publishes throttled durable progress. This does not
create a tool result before execution. Lease renewal and empty deltas do not count as
progress. Inference supervision, journal writes and stream polling avoid transferring full
requests and call histories on every iteration; detailed reads remain available.
When a provider stream is canceled, the `LLMCall` trace is first finalized as
`cancelled` within a cancellation-protected HTTP scope, then transports are closed with a
separate timeout; reconciliation of orphaned traces remains a safety net, not the nominal path.
The real-time runtime also interrupts significant prose repeated three times without action, so
that a looping model cannot keep a stream open indefinitely. At startup, the scheduler also closes
as `cancelled` any LLM trace still marked `running` while its round is already terminal. The
periodic job immediately applies the same rule to an `agent.exec` call whose Task is already
`SUCCESS` or `ERROR`.

A substantive request first compares recent Tasks in the same context. The controller explicitly
chooses to complete the same active deliverable, modify a deliverable still in the queue, create
an independent Task, or request clarification. The backend validates scope, revision, and
amendability. Creation returns its identifier without waiting; an amendment retains the UUID and
records an idempotent `TaskAmendment` row. This Task returns to the nominal flow above and
therefore uses its usual driver. It remains an execution mode of the same agentic identity and
fully retains its Messenger address: the planner, driver, approval interactions, and tools may
speak, ask a question, and publish the final result through the ordinary Task flow. The
conversation link serves lineage and tracking; it does not make the Task silent or duplicate its
output.

The controller admitting it always remains internal, including when the agent is configured with
Hermes; only the newly persisted Task then goes through normal resolution of its driver. The
conversation guard therefore modifies neither the `AgentDriver` contract nor the Hermes path.

An LLM call from the controller carries `agent_run_id` and `conversation_round_id`, with
`task_id=NULL`. The proxy therefore cannot assign it the active external Task heuristically. The
external Harness limit of one Task and the search for its single durable lease correlate its work
calls, including when the request reaches another backend worker.
The round also retains the normalized `ExecutionResult` of the internal harness (prompts, tool
trace, memory operations, cost, and terminal result). The visible projection available on request
to an authorized room participant exposes bounded reasoning, tool calls, and results after
credentials are removed; it never exposes the system prompt. It remains distinct from the
`LLMCall` records correlated with the round. An internal failed attempt also passes its partial
`ExecutionResult` to the scheduler: reasoning and tool messages, error, cost, and duration are
accumulated with those of the next attempt. After attempts are exhausted, the round exposes the
fallback response actually sent, remains marked as resolved failure, and retains failed LLM calls
separately.

A voice call is persisted by `app.voice` in a `VoiceConversationSession`; each of its processing
operations is a `ConversationRound`. For the STT → agent → TTS pipeline, the facade directly
builds an `AgentRunRequest(task_id=None)` with `ConversationRound.id` as `run_id` and
`conversation_round_id`, composes the same context providers, then freezes the `internal` driver
and the effective profile's conversation model (with the same no-fallback behavior as text).
The Pydantic AI executor uses the conversational prompt and exactly the `conversation_only`
projection; the configured Task driver, especially Hermes, and its full catalog never participate
in the round. The terminal stream contract remains unchanged. The scheduler, leases, and
`TaskAttempt` do not participate in this path.
The normalized terminal result is retained on the round and loaded on demand in monitoring,
without inflating the call list. `LLMCall` records remain a separate correlated projection.

`LLMCall` traces are audit and accounting records: deleting a Task never deletes them. It
immediately closes any calls still marked `running` as `cancelled`, without modifying usage,
token counters, cost, or partial output.
The presentation `prompt` field of an `agent.exec` call projects the Task's durable objective;
the exact messages sent to the provider remain separately in `request_messages`, including
technical reminders added by a Harness. Provider-reported cost takes priority over estimation
from configured pricing; a registered adapter in `app.llm.provider_facade` may normalize a
provider-specific format. `inference_cost` retains this comparable amount and `cost` represents
the billed amount. For a model marked `is_subscription`, each trace freezes this choice and
retains `inference_cost`, but its billed `cost` is zero. The dashboard sums the historical
`cost` of each trace; changing the current subscription never changes past months.
Its aggregate API cost remains based on `inference_cost`. Periodic
reconciliation applies the same treatment to traces without persisted activity beyond the
configured action timeout plus a finalization margin, and also serves as a safety net if the
process crashes between Task deletion and this closure.

In the STT pipeline, local detection during playback first pauses output without
consuming retained audio or cancelling the run. An empty final transcript removes
the provisional indicator and resumes retained playback. A nonempty final transcript
confirms the interruption: it cancels the current run and ends the round as
`INTERRUPTED`. If no effect has started, its effective objective remains pending in the session
and is prefixed to the next transcript. The shared
prompt authorizes speech and bounded consultations. Any other action must launch an assigned
Process asynchronously through `process_start_conversation`, or a self-contained Task through
`task_run`; the conversational runtime never performs this action directly.

The voice pipeline uses Pydantic AI for each new round. Calls are logged as `conversation.audio`
with their round and requester.

The `realtime` voice mode does not split audio into text executions. `app.agent` composes the
identity, shared prompt, and context providers once in a `RealtimeAgentContext`. `app.voice` then
opens a session through the provider contract of `app.llm.provider_facade`; the concrete bridge
translates only the remote protocol.

Native voice tools execute in order in a call-owned worker, with a bounded queue and
the authorizing round captured on receipt. Audio event reception remains independent
of a slow tool. Interruption stops output, discards tools that have not started, and
cancels authorization continuations for the old response. An already running tool retains
its result without triggering obsolete speech. A tool batch resumes the model only once,
after all its results and authorizations have settled.

The session receives only the necessary bounded conversational functions: memory search, listing,
creation, amendment, and reading of a Task, discovery/reading of assigned Processes, and
asynchronous launching of a Process. The control names (`task_list`,
`task_run`, `task_get`, `process_start_conversation`) and the
action policy are the same as for the pipeline. `task_run` uses
`AgentTaskPort`, creates or amends the durable Task before returning its UUID, then wakes the
scheduler. Process functions go through the `app.process` facade. The provider model therefore
has no direct access to `app.task`, ORM models, or PostgreSQL.

The agent's single voice selector determines the architecture. A TTS resource uses the
STT → conversational executor → TTS pipeline. A native voice associated with a real-time model
opens an audio → audio session; no artificial transcript is created. Both variants retain the
same context, the same conversational policy, a tool surface bounded to conversations, and the
same voice-session persistence.

### Deep Mode

A running submission fails after 15 minutes without progress. Deep renews the lease
and accepts stop requests while waiting for a Claude process slot. The inactivity timer
restarts when a slot is acquired. When a stop is requested during a governed tool call,
the tool has 15 seconds to return an outcome. After that,
Deep records an uncertain effect and revokes the lease. It retains partial activity,
honors an already recorded reply, and allows the next message to start. Deep does not
replay the effect.

Final publication and Stop contend for the submission lock in the Messenger journal
transaction. A committed stop rolls back the tentative reply. A committed reply
remains attached to the turn. After a crash, reconciliation releases provider
reservations when their leases expire. If a terminal Deep submission still has
an open call at that point, reconciliation closes it and retains recorded trace
and usage data.

`@deep` sends typed or dictated text directly to the agent’s assigned harness, removing
the optional `@deep` activation prefix. The browser sends the original input and the
mode it displayed when the user sent it. The journal transaction checks the mode under
the room lock. On a mismatch, the server returns the current mode and rolls back the
message. A request prefixed with `@deep` explicitly selects the harness. A standalone
`@deep` command checks the mode and switches from the verified state. The journal records
the choice at acceptance. A retry with the same identifier resumes that submission even
after a mode change. Under the room lock, a newer mode command that has already been
applied takes precedence over a recovered command. A recovered direct request still
goes to the selected harness. Standard Chat text
normalization follows the mode decision. In Deep, a short publication deadline flushes pending fragments even if the
harness pauses. After an assignment change, Claude submissions
already admitted keep their target until completion, including while waiting for approval.
The next message admitted after they settle opens a session on the new harness.

If the worker stops after Messenger records the reply, Deep attaches the message
to its submission and completes the turn. Harnesses with native sessions resume from
their own history. If that history is unavailable, they start a new native session with
the current input. Earlier exchanges remain visible in Chat.

A tool authorization belongs to one submission. Deep releases its lease while it waits and
keeps later submissions in order. After the decision, Deep restores the encrypted checkpoint
under a new lease. If the worker is interrupted after recording the wait, Deep recovers that
wait from the checkpoint. Stopping a waiting submission cancels its authorization and releases the queue.

For an earlier ordinary Chat round with a checkpoint or effect, lease expiry closes the
round and preserves its evidence. The next round uses its own input messages.

## Execution Matrix

| Driver | `standard` effort | `high` effort |
|---|---|---|
| `internal` | Direct Pydantic AI execution | Direct Pydantic AI execution |
| `hermes` | Direct `/v1/runs` session | Direct `/v1/runs` session, `high` model |

The internal constant `HERMES_HIGH_KANBAN_ENABLED` is currently disabled. It is neither an
environment parameter nor an administrable parameter: new Hermes `standard` and `high`
executions therefore both use the direct runtime. The Kanban code remains isolated without an
active management backend, and recovery of its function calls from `LLMCall.tool_calls` is
inactive; the direct path relies on the Hermes stream and persistent session.

The PostgreSQL Task remains authoritative for the lease, attempts, and final state. A card
created before this deactivation remains a subordinate runtime handle. It is never converted
into a direct run at the risk of replaying its effects, but its former shared transport has no
longer been available since ADR 0058, and resumption fails explicitly.

## Error, Cancellation, and Resumption

- Tool search uses short transactions to read and write the index and releases the
  connection before each embedding call. Concurrent searches for the same catalog and
  model share one index refresh within the process.
- Text conversation streaming checks for controls and new messages on a post-commit
  wakeup, with a PostgreSQL reconciliation every two seconds when no signal arrives.
  The durable guard before an effect still applies.
- LLM supervision fragments and periodic Task text or reasoning snapshots are produced
  for interested clients. Each live Task run keeps the latest pending snapshot while
  a WebSocket send is in flight. Recovery checkpoints and terminal results are
  independent of live display.

- DeepSeek automatically continues a turn ending with a temporary provider HTTP error
  (408, 429, 500, 502, 503 or 504) in the same SDK instance and session before closing the actor.
  The new turn retains history and tool results without resubmitting the original objective.
  Existing network limits are frozen at admission. A pending authorization or receipt, an
  unanswered tool call, cancellation or exhausted attempts prevents continuation. Partial text
  from a failed turn is never accepted as success.
- A retryable error schedules `next_attempt_at` and preserves the resumption phase.
- A transport failure during the initial decomposition of a plan has produced neither a child nor
  an effect: the planner therefore lets the scheduler apply its bounded network retries. An
  already aggregated plan result, by contrast, remains terminal and is never replayed.
- An expired lease makes an action recoverable after the worker stops.
- A run whose objective was replaced during execution is published as `cancelled` and feeds
  neither incidents nor failure counters.
- `cancel_requested` is durable; the driver's cancellation capability must be declared.
- The internal harness records every active run under its `run_id` and `task_id`.
  A cancellation requested from the driver uses the Pydantic AI `CancellationToken`; a Task pause
  or lease loss may retain its external asyncio cancellation. In both cases, the runtime
  retrieves the run's detached history, persists an `interrupted` checkpoint, interrupts the
  current provider request and MCP call, stops the active console command, then closes all
  registered resources. Resumption provides this history to Pydantic AI, which repairs incomplete
  tool calls before the next turn; the Galaris effects journal remains solely authoritative for
  deciding whether resumption is safe.
- The internal harness accepts parallel tool calls and bounds them to the run limit.
  The central MCP wrapper gives each native tool its own short SQLAlchemy session; the MCP
  function and its services retrieve it only with `get_db()`. Checkpoints and events are locked
  in journal order and then persisted in an independent transaction. A local failure therefore
  rolls back without invalidating another tool's session or the Task's durable transaction.
  Services declared `exclusive` remain barriers, while only tools explicitly marked `safe` execute
  simultaneously. The Task scheduler and conversation controller sequential sessions remain
  available during runtime initialization (catalog, model, context), then their transaction is
  released before the first model request; no parallel branch uses them.
- Three identical consecutive failure results for the same tool and arguments interrupt the
  internal run: the model cannot turn a deterministic error into a loop of thousands of calls. An
  invalid skill-resource read additionally uses the Pydantic AI retry protocol with at most two
  retries and provides the list of paths that actually exist.
- Three identical consecutive successes without progress for the same tool and arguments also
  interrupt exploration. For `file_create`, the signature ignores generated content and compares
  the path and name to prevent a series of equivalent new drafts. The runtime then grants one
  bounded finalization from the history already captured; if it succeeds, the produced work
  remains deliverable instead of ending in failure.
- A provider response ending with `length` or `content_filter` is an incomplete result and
  therefore a failure. Its partial text remains observable in the trace but is never delivered
  as a terminal Messenger response.
- Before an internal tool call, a durable checkpoint marks the effect `started`. Its result and
  Pydantic AI history make the checkpoint resumable after it changes to `completed`, or to
  `failed` for a proven rejection before effects. `ModelRetry` alone proves no such rejection:
  a timeout may follow a mutation. Native rejection evidence is tied to the operation UUID.
  Historical structured validation errors can repair matching calls; text errors are insufficient.
  Resumption reinjects this history and serves already journaled results without calling the tool
  again. An effect left `started` must first be reconciled; without a receipt it remains blocked.
  Unanswered tool arguments are never compacted.
- Fallback Messenger delivery, executed outside MCP, follows the same protocol. After durable
  acknowledgment, resumption returns the terminal result directly without calling the model or
  resending the message.
- Hermes resumption follows the checkpoint strategy. Historical checkpoints without a strategy
  remain direct runs; an existing Kanban checkpoint is neither recreated nor converted and fails
  explicitly because its management transport is no longer available.
- Cancellation of a direct Hermes run stops `/v1/runs/{id}`. Cancellation of a Kanban run reclaims
  the worker and then archives its card to prevent new distribution.
- `Task.paused` and pause reasons suspend scheduling without replacing the phase.
- `PAUSE` remains a legacy PostgreSQL value and must not be reused.
- Expected coordination suspends progress and then returns through the explicit
  `RESUME_COLLABORATION` event, without replaying tools that have already run.

## Entry Points to Read

- Contracts: `back/app/agent/contracts.py`, `task_port.py`.
- Orchestration: `back/app/agent/facade.py`, `dispatcher.py`, `planner_service.py`,
  `model_resolver.py`.
- Internal harness: `back/app/harness/driver.py`, `executor.py`, `run_control.py`,
  `checkpoint.py`.
- Service discovery: `back/app/services/catalog.py`, `tool_search_service.py`, and
  `back/app/harness/mcp_toolset.py`.
- Persistence: `back/app/task/agent_adapter.py`, `workflow.py`, `scheduler.py`, `models.py`.
- Boundary tests: `back/app/agent/tests/test_architecture.py`.
- Context and observers: `back/app/agent/context.py`, `observers.py`, and
  [memory flow](memory.md).
- Voice conversation: `back/app/voice/conversation_service.py`, `engine.py`,
  `realtime_engine.py`, and `session.py`.
- Text conversation: `back/app/conversation/`, `back/app/harness/conversation.py`, and
  [Messenger flow](messaging.md).
## Sourced scope and coordinated replacement

Server admission stores `ExecutionScopeV1` (`galaris.execution-scope/v1`) in
`Task.data["execution_scope"]`. The original demand becomes requirement `demand`; sourced
amendments and clarification answers add requirements and increment its revision. Grants
use exact references. At conversation admission, preparation can resolve an existing resource
implicitly named by the current request, such as the same tracking document. It retains
verbatim quotes of that request and the context identifying the URI; the server checks
their provenance before granting only `file.write`. A reference in the objective or memory
alone is insufficient. This resolution grants neither deletion nor transport.
See [0206](../../../../project/decisions/0206-contextual-task-write-targets.md). Children inherit
the parent scope even when their prose or payload supplies other grants. Historical Tasks
without a scope preserve their existing execution path.

The planner emits `requirement_ids` and `target_refs`. Deterministic validation rejects
omitted requirements, unknown keys and unsourced targets. It checks declared coverage,
without replacing semantic result evaluation. Necessary clarification uses the same Task.
Runtimes and `AgentRunEnvelopeV1` receive the scope.

The filtered `app.services` catalog optionally exposes owner-defined `EffectDescriptorV1`:
capability, kind, targets, visibility, reversibility, idempotence and receipt. Preflight
persists before the effect and rechecks the revision after native authorization. Reads and
descriptor-defined ordinary creation remain autonomous. Verified creation in the Working
Set permits updating that artifact; reading a resource does not. Unknown versions, stale
scopes, stopped Tasks and divergent targets prevent the effect. Services without descriptors
remain usable and record an unknown effect under existing controls. Domains retain their
ACLs and final validation.
Process declares autonomous selection from its assigned catalog when the request specifies
no exact workflow: `allow_and_record` retains this decision under live assignment and native
authorization. An explicitly requested workflow cannot be replaced with another one.
Goal cycles source their scope from the description; tracking never creates grants.
Judgement appends its mandatory rules to the system prompt after the editable Param
`ai.goal-tracking-system-prompt`. The judgement request carries the observations and
tracking needed for the decision.

Bounded decisions live in the active attempt, or the Task projection when no attempt exists,
without changing the Task's business revision. `TaskActivitySnapshot` exposes a scope summary
(version, revision, source, owner and requirement/grant counts) and preflights through existing
activity, with no second timeline. The complete scope remains in `Task.data` and the runtime
envelope; each activity refresh does not repeat it. Produced-resource checks batch provenance
without reloading each producer's objectives, messages and execution history.

Explicit replacement freezes the descendant tree and calls external owners outside Task
locks. The successor remains suspended until each run has stop evidence, leases are released
and the Process owner confirms termination. Tree expansion, a new run, deletion or an unknown
owner produces a conflict. Human holds and independent work remain preserved. Goals and
unknown waits are explicitly refused. See [0170](../../../../project/decisions/0170-execution-scope-and-durable-controls.md).
