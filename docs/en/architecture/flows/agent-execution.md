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
[0178](../../../../_bmad-output/decisions/0178-conversation-worker-recovery.md).

A closed MCP transport keeps the in-flight call pending. The harness automatically
resumes reads and idempotent calls from the latest batch with their original arguments
and identities, before asking the model for another decision. Completed results remain
acknowledged; a non-idempotent effect without a receipt blocks recovery. Native
authorization and freshness checks still apply.

## Preparation and recovery under load

The server tracks active Works independently of open sessions. The native
scheduler reads up to 100 candidates and retains attempt, lease and inference
identifiers, a revision, a deadline and change subscriptions. A committed pause
or stop request wakes the affected attempt. An inference result also wakes
its consumer. Other current attempts can skip reading their journals.
Transitions verify leases and access in the database. After a restart, the
durable queue supplies the information needed to rebuild these references.

By default each worker runs up to four conversation rounds at once. It can
deliver a mission result even while all four rounds are busy. The combined
limit is five active rounds and deliveries. The worker takes turns serving
round, work and process notifications.
The worker wakes after a commit makes a delivery eligible. It checks the
database on startup and every thirty seconds to recover missed signals.

Text rounds encrypt an initial snapshot followed by up to 31 incremental records.
Each record authenticates its predecessor. A fresh process reconstructs the history
and can also read older single snapshots. For work items, PostgreSQL reuses journal
prefixes when the revision matches and archives the complete checkpoint with the
attempt. A concurrent change triggers a full write under the current lease.

For a work item, both embedded harnesses write a checkpoint before the first inference
and persist a successful final result before handing it to the scheduler. If the
worker disappears during streaming, a new attempt resumes the same run according
to its recorded effects. If the final result is already available, the new
attempt applies it without calling the model again. [Recovery contract](../../../../_bmad-output/decisions/0100-harness-capability-and-recovery-contract.md)

Conversations and work items have independent MCP preparation queues. The database
coordinates provider capacity. The scheduler reserves interactive capacity before
claiming background work. [LLM admission](../../../../_bmad-output/decisions/0181-provider-llm-admission.md)

After an outage, an interrupted call can still hold the provider's last slot.
The embedded Claude gateway waits for a slot before sending a request and
holds no database connection while waiting. The PostgreSQL notification
`llm_provider_capacity` wakes requests queued for that provider. The gateway
rechecks permissions, request limits, budget and model configuration. If the
destination or credential changed during the wait, it refuses the request.
Releasing the slot never replays the interrupted call.

After an initial capacity refusal, a Work with tools checks whether its priority
could now get a slot. If the queue is still full, the server checks the attempt,
lease and request limit and resumes waiting. Once a slot looks available, the
gateway checks tool access again before trying to reserve the slot under lock.
It may detect a revocation at that point, always before sending the request.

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
[0255](../../../../_bmad-output/decisions/0255-dispatcher-contact-coordinate-detection.md) and
[0256](../../../../_bmad-output/decisions/0256-contact-acquisition-and-dream-reconciliation.md).

## Work tools in Claude Agent

Claude's private MCP server publishes the native tools authorized for the current
Work attempt, including reads of assigned skills. Only Console tools require a
Console connection. The gateway rebuilds declarations from the signed catalogue
and checks each previous result. A remembered choice may change the reviewed
function on its connection. The sealed receipt binds the initial catalogue to
the new one. After a permanent denial the next call keeps the refusal in history
and omits the function from the available tools. A simultaneous change to another
function, the account or the budget invalidates the grant.

While building one MCP catalogue, tools for the same account share reads of
service policy and delegation under the caller’s existing locks. Another
discovery reads permissions again, even within the same transaction. Approval
and execution recheck the selected account.

Rig and Claude share tool execution and encrypted receipts. The Claude SDK
can invoke a tool as soon as its content block ends. The gateway streams
earlier text immediately. It holds the end of the first tool block and the
rest of the stream in order until the proposal and call outcome are durable.
If the upstream stream breaks before completion, the SDK receives no complete
tool block to execute.

Some calls, including reading an image, require a separate turn. The internal
driver rejects a batch containing such a call and another proposal before any
tool runs. It returns a rejection for each proposal and preserves previous
receipts. The model can then submit the calls separately within its remaining budget.

For Work approvals the server subscribes before reading the durable state,
then releases the transaction. A decision, cancellation or request expiry
interrupts the wait. A check after 10 seconds also covers silent permission
changes. This interval drops to one second if the listener is unavailable.
For already suspended Works, the shared queue query identifies answered,
missing and expired requests. Restart triggers a full permission check.
While a request is pending, unrelated Work events no longer repeat the
detailed permission check each time.

A rejection before a document write lets the model correct the path. If
receipt delivery fails after creation, the revision remains stored and a
retry cannot replay the write. Deep keeps its own grants.

For Work, the result lists settled tools in order of first use. The count
includes every call, including repeated uses. A later model failure preserves
this information without exposing arguments or private receipt contents.

Chat builds its header and steps from completed and rejected operations.
A model proposal alone is insufficient evidence of execution. A supervised
round, Work or call can include arguments and results from its sealed receipt.
The server checks read scope, attempt, agent, operation and current account
access. It limits the size of the values and redacts secrets. Missing receipts
never trigger a replay. Dispatch decisions belong to their Work attempt even
when the correlation field identifies a profile selection.

The gateway records upstream HTTP 400 and 422 responses as invalid requests.
This receipt prevents another provider request for the same signed attempt,
even when the SDK reformulates it. A separate attempt retains its own authority.

A direct Goal cycle can ask its referrer a question with `goal_ask_referrer`.
A Process activity can ask its requester with `process_activity_question`.
The server saves the question, receipt and paused Work in one transaction
before stopping the Claude turn. The owning domain checks the respondent's
identity and permissions. A single Rig continuation keeps the model, request
limit and incurred costs. Goal finishes in text. Process retains only the
tools of the assigned activity.

## Work organization

In an authorized direct Work, Claude can request one text contribution with
`work_run` or by calling `messenger_send_message_to_user` for an internal
colleague with `wait_for_reply=true`. Only directory reads may precede
delegation. The server records the child Work, the receipt and the parent's
wait in one transaction. The scheduler resumes synthesis with Rig, without
tools or restarting the Claude SDK. It checks current permissions before
delivering the result.

Managed network runtimes block new actions on suspension, retain receipts
for calls in progress and close the inference. Uncertain effects retain their
reconciliation path. See
[0260](../../../../_bmad-output/decisions/0260-peer-wait-at-tool-boundary.md) and
[0335](../../../../_bmad-output/decisions/0335-unified-rust-agent-inference.md).

The closed-choice classifier selects `direct` or `tracked`. Only a text dispatcher with a
Chat recipient can also choose `clarify` and write questions. Simple actions stay direct. Long or complex work prepares its method and retains
milestones through `work_update`, including when one executor owns a coherent deliverable.
Independent outputs remain coordinated by the Planner; steps pass their organization to leaves.

A question suspends the work item. The answer restarts routing with the new information.
The server filters duplicate and answered questions without supplying any fallback text.
A clarification request with no new question fails without starting execution. Answers never
grant permissions.

In private Chat, Messenger identifies the question under the room lock before recording
the answer. At any attempt, a plain reply resumes the Work only if the sole pending
question or its reminder is the latest visible message. An explicit reply or reference
must identify the current question. A stale or ambiguous target returns a conflict
without sending the message or discarding the draft. Replies to an earlier round cannot
resolve the next one. A question that cannot be delivered, or expires unanswered, fails without work
or automatic retry. Inspectable technical unknowns do not require human clarification. `work_get`
exposes revision and tracking. Writes check ownership and phase, lock the work item and preserve
checkpoints. Routine updates apply by key to the saved plan. Version checks are available
for deliberate corrections or full replacement. The receipt explains omitted changes.
Milestone progress is declarative. Completion relies on verified resources and the terminal
result. See [0171](../../../../_bmad-output/decisions/0171-adaptive-task-organization.md).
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
`work_update`, preserving the other milestones.
These instructions depend on model compliance; the guard applies to persisted milestones.
A rejected conditional document note therefore does not block the main reply; the executor
discloses the omission in its response. Tracking grants no write permission.
Changing required status or reopening a `done`/`skipped` milestone requires the current
revision and an explicit reason.

The internal harness applies `runtime.yaml` from effectively assigned skills: `loading: eager`
loads them on the first request in work items, text conversations and turn-based voice; the default
remains on demand in all three contexts. The deferred catalogue makes assigned skills
discoverable during a conversation. Services retain
their own permissions and restrictions. `galaris-knowledge` supplies this configuration and retains its
documentation access check. Execution depends on neither the agent's name nor its installation
marker. See the [product knowledge workflow](../../admin/product-knowledge.md).

Before each fresh execution, the facade checks the selected
provider's skill revision. Content and authorization changes are projected before
the driver starts, without interrupting an active Work. The receipt is invalidated
before copying; a failed projection prevents stale execution. Refresh requests are
persisted independently of the UI, and runtime status includes skill readiness.
A checkpoint continuation retains the skills and credentials of the remote
operation it reconciles.
See [0131](../../../../_bmad-output/decisions/0131-harness-skill-reconciliation.md).

The shared harness validator holds the candidate result until the stream ends normally
and adapter cleanup completes. Messages are still forwarded immediately. An invalid
or stalled tail fails before any success is published;
`AgentDriverSpec.stream_close_timeout_seconds` bounds closure for every driver. See
[decision 0098](../../../../_bmad-output/decisions/0098-harness-stream-acceptance.md).

Every harness, including the embedded implementation, has a policy in the harness
catalogue. Effective capabilities intersect implementation, configuration and the
selected target's verified capabilities. Checkpoint payloads are opaque to orchestration;
their driver decides whether recovery or objective amendment is safe. Cancellation
receipts distinguish a request from a confirmed stop. See
[0100](../../../../_bmad-output/decisions/0100-harness-capability-and-recovery-contract.md).

For a failed direct Claude execution with no effects, retry checks that the
agent still uses the embedded harness. The scheduler checks the harness,
model and permissions again before starting a new attempt on the same Work.
An incompatible historical checkpoint stays in the attempt history. In that
case, `work_resume` returns `unchanged` with a reason and queues no attempt.

An explicit retry on the external OpenAI Messages harness requires a confirmed
stop and revocation of the previous grant, among other checks. It creates a new
run identity and keeps the attempt history. Automatic recovery continues to
observe the existing run.
See [0214](../../../../_bmad-output/decisions/0214-explicit-task-retry-fresh-inference.md).

## Resuming observation of a v1 execution

A server outage can interrupt the model call. To recover published text,
reopen the same attempt from the last received cursor. The server reads
persisted batches from disk and waits for new fragments in memory.
Resuming observation never reissues a paid call. A committed pause, stop
or result also wakes readers.

The Rust facade `app.agent.execution` exposes five
internal operations. The owning domain calls `submit` and keeps the returned
`execution_id`. Direct calls use the requested model. For an agent profile,
Work or Conversation checks origin and permissions within its admission
transaction. The Dispatcher can propose a plan to Work. Work retains control
of the entire task tree.

After a disconnect, call `get`, replace the local view with the returned snapshot
and pass its cursor to `observe` as `after`. A client that retained its view can
resume directly from the last cursor. On `cursor_expired`, reload the snapshot.
These reads never start a generation. To act, send `command` or `respond` with
the observed revision. If a receipt is lost, repeat the exact request with the
same `request_id`. A new intent requires a new key.

Check `status.actions` before sending a command. Use `start` to launch a prepared
request. A `pause` preserves pending approvals. An approval received while paused
leaves the execution on hold until `resume`. After `stop`, check the terminal
state and tool receipts before retrying. The outcome of an external action
may still be unknown after a local stop.

For Work executed by Claude or a managed OpenAI Messages endpoint,
reconnect to the existing run. A second send could repeat an action.
Check the owner's receipt before starting another run. Work remains
responsible for approvals and waiting for plan children.

For a Deep turn or an image received in Chat, the shared observer only
publishes the answer after the domain checks have passed. Chat retains
its own live Deep preview and steering controls. An attachment keeps the
original Service URI. External contact consent grants no Chat read access.

For Claude Deep directory reads, the journal attributes each proposal to
the physical call that produced it. Usage counts it once. A receipt or
refusal updates its status under the same opaque ID. This projection grants
no execution rights and contains no provider ID, arguments or directory contents.

PostgreSQL keeps one text reference per continuous Deep stream. Each batch
passes an access check before it enters the run journal. An intervening
activity such as a tool call ends the span. If the preview stops, the stop
control remains available. Chat still shows the final answer once the domain
authorizes publication.

To inspect a Process, Goal or Lab decision, reopen the original node, cycle
or experiment. Its owner checks access and links the result to the correct
call. The direct inference API cannot access these private runs. Document,
memory and contact jobs follow the same rule.

To resume watching an HTTP inference, read its current state and attempt
number. If the stream cursor has expired, the server returns HTTP 409 when
opening the stream or emits a `cursor_expired` error on an open stream.
Resume from the current state. A `replay` command creates a new run and may
incur another charge. A pause or stop limits the visible text of that
attempt to the fragments already accepted.

For an image, transcription or media generation, check the original
operation's receipt. The facade checks permission to call the model.
The relevant service handles delivery. A real-time voice session has no
replayable text stream.

For migrated executions, PostgreSQL holds decisions, references and accounting.
The server stores content in the private `/data/runs` directory. It makes each
text batch durable before publishing it, then serves recent events from a shared
memory window. The reference committed at settlement identifies the result.
Older SQL journals keep their original reader. Back up and restore the database
and run files together. After a storage error, check the volume and receipts
before deciding whether to resume.

[Decision 0340](../../../../_bmad-output/decisions/0340-agent-execution-journal.md)
describes the supported paths, storage limits and retention policy. Work lists
and search use a 4,000-character preview. Open the authorized detail view to
read the full answer.

## Elementary inference

All managed external Harness local actions can receive human **Always allow this action type** consent,
limited to the agent, Harness and exact action name. `app.services` stores that consent and its
configuration fingerprint, then claims a separate one-use authorization for each operation.
Revocation blocks unconsumed dispatches; context, run and resource guards still apply.
The internal Harness is excluded from this mechanism.
See [0177](../../../../_bmad-output/decisions/0177-runtime-action-type-consent.md).

Chat/Responses requests without an explicit budget use the served model's published output
capacity, within the estimated remaining context. Runtime discovery also covers existing
configured models; missing metadata does not block the call. Explicit short-call budgets
and rejection of incomplete results remain unchanged.
See [0139](../../../../_bmad-output/decisions/0139-provider-output-capacity.md).

Internal Chat/Responses models use the durable inference facade in `app.llm`. Dispatcher
also uses the structured adapter with a frozen schema and validation context.
Admission is committed before the worker starts; its leases, events and results replace
neither Work attempts nor tool checkpoints. `LLMCall` remains the cost authority for physical
calls. The Lab Memory extraction pilot uses the same journal while preserving business retries.

For text responses from Claude Agent, Rig and standalone LLM calls,
`InferenceFacade` applies the rules in `back/app/harness/inference/sanitization.rs`
before publishing each block and processes the final answer independently. The first
rule replaces recognized resource links on the `APP_HOST` origin with native URIs.
It decodes the value of `/files?uri=…` once. Each block holds an unfinished link
until the next fragment or the end of the stream. A snapshot supersedes that pending
text too. Prompts, tool data and structured outputs remain unchanged.

Call supervision is asynchronous and limited to four updates per second, with no snapshot
queue. The latest change is flushed even if the provider pauses.
`llm_call.progress` carries changed metadata and output deltas without retransmitting
input context; a missing revision triggers an authorized snapshot read. Creation and
terminal events remain complete. Journal events are still committed before delivery;
text and protocol readers use distinct wakeups. See
[0207](../../../../_bmad-output/decisions/0207-bounded-stream-supervision.md).

Reading an attempt returns messages followed by exactly one terminal result. Reconnection
continues from a cursor; `resume` creates a new attempt of the frozen request. The service
never replays tools. Synchronous and HTTP adapters request stop when cancelled; closing a
plain journal subscription leaves autonomous inference running. See the
[inference states](../state-machines.md) and
[0097](../../../../_bmad-output/decisions/0097-durable-inference-lifecycle.md).

`prepare_inference` (or `POST /llm/openai/inferences?prepared=true`) stores the frozen request,
authority and configuration without calling a provider. `start` dispatches that identity;
changing the request requires a new identity. `expected_revision` is optional for existing
clients. Stale commands fail, while the same UUID returns its receipt before checking the
current revision. Reads expose `revision` and `deadline_at`. `deadline_seconds` starts at
admission and includes preparation, queuing, pauses and resumes; resuming cannot renew it.
Expiry retains partial output and costs and stops local transport without claiming physical
provider termination. Explicit replay creates another inference, preserves the original and
may duplicate billing. See [0170](../../../../_bmad-output/decisions/0170-execution-scope-and-durable-controls.md).

Each physical Chat/Responses call also has an absolute deadline, fixed at admission by
`LLM_CALL_TIMEOUT_MINUTES` (30 minutes by default, configurable in Work preferences).
Partial text, reasoning and tool arguments do not reset this deadline. Without a terminal
result at expiry, the transport closes and the trace becomes an error; the durable inference
fails while retaining its journal and costs. Native decision calls also respect this limit
and their shorter deadlines. A terminal result already received remains terminal even if
the transport trailer stalls. Each new call gets its own budget; total Work duration is unbounded.

The Responses proxy completes only the missing function-argument suffix from
`response.function_call_arguments.done` or `response.output_item.done` before passing that
event to the SDK. Complete arguments and call identities remain intact. A final value
contradicting the streamed prefix fails the stream before tool execution. Trace and model
consume the same completed arguments.

## Work activity and provenance

When a native text Work releases its slot, the same transaction publishes
`task.update` and `chat_work.wake`. After commit the worker can reconsider queued
Chat submissions before its next fallback retry. It checks permissions and
capacity again. A phase handoff retains the slot and does not signal availability.

Conversation claims the ready round directly without locking its Room, so a
concurrent Chat update cannot make it miss the admission wakeup. Concurrent
claims remain serialized on the round, and a successor stays queued while its
predecessor is processing. No polling or additional signal is introduced; the
existing recovery interval is unchanged. Chat recognizes the queued `FROZEN`
state before the first runtime events.

An authorization request suspends the call before its effect. Internal checkpoint v5 retains
Rig Core deferred requests and their identities; agreement resumes the same call without
a new model decision. Result v2 exposes `waiting_for_authorization` and exact request UUIDs.
The work item attempt releases its lease while waiting; text and voice rounds retain the same
disposition. Compatible external runtimes retain callbacks in a runtime actor. Galaris
verifies support for the authorization protocol before starting it. Unknown outcomes
prohibit automatic replay.
The result uses JSON-mode serialization before JSONB persistence, including approval-request
UUIDs; reloading preserves their identities.
See [0153](../../../../_bmad-output/decisions/0153-common-action-authorizations.md).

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

When admitting a work item from a conversation, successful Document creation receipts from the
current turn supplement preparation context, including after approval. The harness reads
them from its checkpoint; an agent's submission hint alone is insufficient. They identify
documents to continue without authorizing extra work: the current human request, scope,
resource ACLs and writing approval remain separate checks.
See [0250](../../../../_bmad-output/decisions/0250-current-document-receipts-for-task-admission.md).

For document updates within a folder identified by context, preparation selects the folder URI;
each edit then checks live membership and permissions. If a context quote is paraphrased but
retains an independently verified target, the server replaces the paraphrase with that source URI.
The human-request quote must remain exact; submission hints alone cannot supply a target.
See [0206](../../../../_bmad-output/decisions/0206-contextual-task-write-targets.md).

The common MCP boundary removes unknown top-level keys from a closed schema before validation
and authorization. Results add a `galaris.tool-arguments/v1` warning without ignored values;
the Rig Core projection delivers it to the model and retains it in the checkpoint.
Replaying that response does not repeat the effect. Required parameters, values, nested
objects and open or composed schemas retain their usual validation.
See [0164](../../../../_bmad-output/decisions/0164-tolerant-tool-arguments.md).

After a text round is durably `SUCCEEDED`, the scheduler marks that round's LLM/tool incidents
as recovered, preserving errors and the aggregate pattern's review status. Approval waits,
interruption, supersession, lease loss, cancellation, failure and uncertain delivery remain
distinct from durable success.

Inferences and the Work/Conversation queues wake after commit. Internal and Chat/Responses
streams wait for new journal events using their cursor; pause and stop wake the executor
without waiting for its lease heartbeat (5 seconds). Recovery scans remain at 30 seconds
for LLM/Conversation and 15 seconds for Work, with earlier wakeups for persisted retries.
Maintenance jobs keep their own cadence. See
[0145](../../../../_bmad-output/decisions/0145-committed-runtime-wakeups.md) for producers,
transaction guarantees and the limits of this local single-worker transport.

The internal harness returns structured tool errors to the model, including errors
whose effects remain uncertain. The model decides whether to verify, correct, continue
or stop. The v5 checkpoint distinguishes these acknowledged errors from calls interrupted
without a response; the stream still reports a tool failure without automatically failing
the work item. See [0103](../../../../_bmad-output/decisions/0103-tool-errors-return-to-agent.md).

Scope rejections retain their `clarify` or `deny` decision in native MCP evidence and the
checkpoint. The model-facing result carries an `execution_scope_*` code and
`retryable=false`: changing arguments or tools cannot resolve this refusal. A missing target
requires an explicit root work item amendment; a stale scope requires re-reading and replanning.
The model may continue independently authorized work or report `BLOCKED`. The plan never
adds permissions, and this diagnostic does not automatically create a human wait.

The chat and work detail hydrate `POST /work/activity` on opening and reconnecting, then share
subscriptions to active runs. The common projection exposes operational state, requested or
acknowledged pauses, waits, the latest attempt and the next retry. `work_get` also exposes this
activity for active and terminal work_items. The terminal result remains authoritative, and the facade
rejects late events before publishing them.

Conversations display text fragments immediately. Work views wait for block completion
(`AIMessage.stream_complete`) before displaying text or reasoning; states and tool results
keep updating during execution. Legacy drivers without markers wait for the next operation
or terminal result, and call-based views wait for `completed_at`. Internal fragments remain
available to guards and checkpoints. See [0087](../../../../_bmad-output/decisions/0087-task-activity-snapshots.md).

The visual `WorkAttempt.data.live_activity` checkpoint is limited to 40 messages of 4,000 characters,
without prompts. Service arguments and structured results each retain a preview of at most
4,000 bytes, with secret keys redacted and explicit truncation markers. The authorized Work
stream preserves the same details, including after reconnection. An independent JSONB write preserves effect receipts
and checkpoints. Custom Harnesses can select correlated LLM calls with `streams_ai_messages=false`;
built-in Harnesses retain their native messages. The frontend indicates the 500 loaded call limit
and never combines the two sources.

The detail shows the original demand preserved when new work items are admitted, their provenance,
and recorded resources/receipts. Historical work items are not retroactively rewritten.
Work and round details also show enqueue and an upper bound on waiting before the first claim.
Objective preparation is shown only when it took place, for example for a direct Chat command.
`Work.data._startup_timing` stores the observed UTC timestamps; `WorkAttempt.data.claimed_at`
stores the actual claim time independently of PostgreSQL transaction start time. Enqueue is
observed before INSERT/commit, so the following interval includes persistence and any pauses;
it does not prove scheduler saturation. Only attempt 1 counts. Retries and updates never reset
these measurements. Every ORM insertion also records enqueue in `Work.lifecycle_timing`, a
nullable column separate from business data. Phase, lease, pause and backoff changes accumulate
intervals by state and phase without changing scheduler decisions. The projection identifies
when observation began; a pause during an active lease remains processing until lease release.
Time after a backoff deadline counts as queue time again. For historical work items, the LLM facade
recovers actual persisted call timestamps, including preparation when the originating round
belongs unambiguously to one work item. It does not manufacture a claim time from `created_at` or
`updated_at`. Views present available intervals with their source instead of “not measured”
cells. Queries are batched over authorized work items. Calls also measure first useful output:
nonempty text or a tool call observed in the journal, excluding reasoning and internal decisions.
Work and Conversation separate time within LLM calls from unattributed time between calls;
concurrent calls count only once. work items also show time from admission and their first claim.
Missing journal or call-end evidence leaves the corresponding measurement unknown. These
server timings measure neither client rendering nor delivery to the recipient.
See [decision 0087](../../../../_bmad-output/decisions/0087-task-activity-snapshots.md) for limits,
rehydration and the distinction from future generic effect authorization.

## Requester authority

A personal `openai-chatgpt` connection requires an active Galaris owner.
A catalogue entry can refer to a shared template. The LLM facade resolves
the requester’s connection and verifies access before each call. For private
Chat it checks the room, its participants, incoming messages and the round
lease. Preparation for `@exec` verifies the original message and requester
role. For Work it checks the requester, attempt, lease and lineage. A Mail
or external Messenger origin in that lineage prevents use of the personal
connection. A Goal retains its referent’s requester across cycles. Children,
delegations, Processes and harnesses preserve requester authority without
trusting an identity supplied by the runtime. On single-user instances the
sole-owner fallback for internal work without an explicit author never
applies to Messenger origins.

Billing mode only affects cost accounting. It has no effect on model
selection, available tools or request contents. For Rig calls the facade
freezes the same usage in the agent’s secondary profile, or the shared
fallback profile if no secondary is configured. On quota exhaustion the
alternate model continues with the authorized tools and existing results.
Each provider call has its own receipt. A recorded effect is never repeated.
SystemOne decisions retain their own model selection. For Mail, the Work
banner uses `mail_profile_routing` to report a fallback or blocked processing.
Historical denial reasons remain readable without disclosing the billing mode.

This flow explains the common path of a work item, independently of the concrete runtime. The text
control plane of `app.conversation` has a separate internal controller; real-time voice
conversations retain their specific path without a work item.

```text
Work PostgreSQL ── app.work scheduler/agent_adapter ──► AgentWorkPort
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
 Rig / Claude Agent         External OpenAI Messages
                      └───────┬────────┘
                              ▼
              messages* + unique ExecutionResult
                              ▼
                application then durable persistence
```

## Embedded Claude memory

Work items and Deep sessions use the agent's active SSH Console to retain Claude's
native Markdown notes. File Sharing restores the encrypted snapshot from
`console://.claude/memory/` into the SDK's temporary directory. The snapshot
is scoped to the agent and the authenticated requester or resolved contact.
Claude uses these notes for working methods and technical conventions. Its native
file tools can access only Markdown notes in that directory.

Claude also receives Galaris Memory recall before inference. In Deep, the server
resolves the requester's contact, puts authorized excerpts in the system prompt,
and sends the user's message verbatim. Searches on `memory://` and explicit
memory writes use the same contact scope. Each Deep session retains its own
encrypted transcript. See [decision 0332](../../../../_bmad-output/decisions/0332-embedded-claude-console-memory.md).

## Decision Owners

| Decision | Owner |
|---|---|
| Phase, lease, attempt, pause, resumption | `app.work` |
| Available driver and descriptor | `app.agent` registry |
| EXEC/PLAN route and effort | `app.agent` dispatcher bounded by the selected harness policy |
| Planner activation | `DriverPipelinePolicy` |
| All LLM usage | Text level or specialized column of the effective profile, except for the durable reasoning override carried by the work item |
| Standard/high model | `app.agent` resolver, once per run |
| Conversational session | `app.messenger` journal projection |
| Durable memory recall | `app.memory`, ACL, and budget before the driver |
| Active work resources | Root Working Set owned by `app.work` |
| Adaptation to the Rig Core runtime | `app.harness` |
| Adaptation to network Harnesses | Shared `app.harnesses` client |
| Claude Agent | Embedded SDK in `app.harness` |
| Stream validation and result application | `app.agent` facade |
| Projection of a terminal result into a conversation | `app.conversation` |

`app.work` chooses neither the driver, the model, nor the activation of assistance features. A
driver does not recalculate these decisions after receiving the `AgentRunRequest`.
Chat and voice rounds without a work item do not depend on the external harness catalogue.
For durable work, a selected external endpoint has one run slot per agent. Run authorization
checks the agent, assignment and attempt before admitting effects. See
[0304](../../../../_bmad-output/decisions/0304-runtime-llm-call-attribution.md) and
[0327](../../../../_bmad-output/decisions/0327-embedded-conversation-inference-origin.md).

The `app.harnesses` catalogue stores reusable OpenAI Messages configurations. Selection
requires no provisioning. Disabling or deleting a configuration detaches its agents without
stopping the remote service. Work blockers remain authoritative before a selection changes.

The Agent record checks nonterminal root work items before this change. When they are paused, it names
them, explains that forced termination will mark them as failed, and requests explicit confirmation
before executing that command and then resuming the save. Active work items are never terminated
automatically; they remain flagged as blockers until completion.

## Nominal Sequence

1. The scheduler claims an eligible work with a durable lease and creates a `WorkAttempt`.
2. The adapter converts persisted data into an agent contract without exposing SQLx to the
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
   A work item may nevertheless carry an explicit `reasoning_effort_override`, selected at Chat
   admission with `@effort`. This command directly implies `@work`, while `@work` alone retains
   the profile's reasoning effort. Both control tags are removed from visible text and their
   intent is carried in server metadata. The durable value takes precedence over every text level
   of the profile for constructing the objective, the dispatcher, the planner, the
   synthesis, and the executor. It is inherited by planned or delegated descendants; it changes
   neither the `standard`/`high` execution effort nor specialized image, audio, or vector usage.
   Once `PLAN` is selected—automatically for multiple genuinely decomposable units or explicitly
   by the creator—the planner produces the plan skeleton in a single pass. It prioritizes one
   complete workflow repeated per independent item: each file to process receives a work item that
   reads, transforms, writes, verifies and records its result. A unique coherent work stays one
   leaf, even when complex or explicitly routed to PLAN; its phases, chapters, components and
   implementation files are not autonomous units. Forcing PLAN changes orchestration, never
   the requested outcome into merely writing a plan.
   A leaf declared `item_work=mechanical` can group up to five known items for trivial
   deterministic operations with a simple batch check, without discovery. Substantial per-item
   work (`substantial` by default), larger batches or unknown sizes require decomposition.
   This rule does not change PLAN activation.
   For collections, a discovery Work prepares a complete bounded Dataset inventory. The server
   verifies its receipt and access rights, freezes the items and expands one work item per item in
   bounded waves. Workspaces and their documents remain sequential: ordering never requires
   merging an entire collection into one leaf. Retrying preserves successful items, the frozen
   inventory and effect journals, then resumes the failed item.
   See [0140](../../../../_bmad-output/decisions/0140-progressive-plan-collections.md).
   This policy comes from the Markdown Param `ai.planner-system-prompt`, also copied into the
   Planner datasets in the Lab. This prompt includes decomposition and clarification guidance.
   The server supplies the effective limits and clarification availability.
   Each text mechanism reads its shared level from the agent's single effective profile:
   `ultra-low` for Dream, `low` for the dispatcher and rapid conversation, `standard` for the
   executor, and Goal tracking, and `high` for the high executor, planner, and Lab.
   `Agent.profile_id = NULL` selects the current profile; a populated identifier selects only that
   profile, and an empty column consults no other profile. The planner's model is reused for its
   final synthesis.
5. The registered providers compose the session, shared context, and their metadata. Messenger
   context is frozen at the position of the triggering message and inherited by every plan leaf;
   more recent messages therefore cannot retroactively modify an execution that has already been
   admitted. The canonical journal remains the source of truth. A work item originating from the
   conversational control plane retains the triggering message and its server metadata in
   `Work.data`, but no longer duplicates the complete history in `Work.messages`. If admission has
   already produced a standalone objective, the dispatcher receives that label and objective
   directly; providers no longer reread the Messenger, Memory, or historical continuity session
   consumed by that call. Room and interlocutor context remains deterministic in `Work.data` and
   `messaging_context`, while the Working Set and contributions from the plan, and
   harness may still enrich the current work. For other work items, the Memory provider receives
   structured identifiers so that a name included in the request can never serve as an identity
   boundary. For a human Work, recall combines nonconversational memories and those of the
   current contact while excluding those of other contacts; the Topic assigned to the work item is
   deliberately ignored as a hard boundary, but recall may infer an additive thematic prior from
   the request. Contact labels do not dilute the semantic request. The automatic brief
   directly injects the already merged bounded top-k from lexical, vector,
   and graph ranks, without a second absolute threshold.
   A local failure is recorded but does not block the work item. The Working Set provider additionally
   reads the root work item registry and injects exact references to active resources. For documents,
   it checks the executing agent's current permissions before passing references and indicates
   read or edit access. The registry is shared across the tree, and the resources shown inform
   the assigned objective without adding a document deliverable.

   Outside admission with a standalone objective, providers also publish structured
   nonconversational candidates for a human Messenger origin. The composer deduplicates, ranks,
   and bounds them, merges resources sharing the same canonical URI, then freezes one capsule per
   exact contact on the root. It brings together recent work items, resources from their Working Sets,
   and memories sealed to the contact, never filtering by Topic. Messenger history remains the
   distinct native projection, and its messages do not enter this capsule. Children and retries
   reread the manifest; only the current Working Set continues to evolve. Without a proven
   contact, the collective room is not used as a fallback. A direct conversation, including a
   real-time audio session, has no root work item in which to freeze a capsule: providers then search
   recent documents from completed work items and rounds for that agent and contact, render their
   `document://` URIs in the session's continuity section, and exclude temporary files and
   unverified free text. Related work items presented to the controller retain all active or upcoming
   entries, human pauses no older than 24 hours, and the two most recent terminal ones if they are
   less than an hour old. Each exposes its local creation date and `state_since`, based on the
   latest update with creation as fallback, with an objective limited to 250 characters. The
   prompt distinguishes this `Continuity context` section from durable recall rendered under
   `Long-term memory`.
   The catalog of assigned Processes follows a separate rule: all are injected up to ten; beyond
   that, exactly the ten most relevant to the current request are retained through multilingual
   semantic ranking with lexical fallback, without a threshold. A matching Process has absolute
   priority during Work admission.
6. The resolver freezes the model, target, effective capabilities, limits, trace context, and
   `AgentRunContext` in the `AgentRunRequest`. The canonical agent snapshot—name, gender,
   position, personality, and job description—is rendered in the work item system prompt foundation.
   It governs, in particular, style, writing choices, author, and any explicit signature
   preferences for produced content. The facade binds the logical `run_id` to the current
   attempt, then validates its serializable, secret-free `AgentRunEnvelopeV1` projection. This
   envelope carries the complete system prompt to network harnesses; Internal and Hermes
   reconstruct the same tree from the same snapshot before their runtime additions.
   Progress, checkpoint, and event-projection callbacks remain isolated in the local
   `AgentRunControl`.
   An `LLMCall` is a low-level inference trace, independent of the Harness concept. A direct
   conversational call carries its `ConversationRound` without a work item; a work item call carries the
   Work and its attempt; when that work item originates from the conversational control plane, the same
   call cumulatively retains the work item, attempt, and originating round. The round expresses
   conversational provenance, while the work item and its attempt remain the owners of execution and
   its accounting. The Harness receives only the work item and run identities; the LLM service derives
   the round again on the server, cross-checks the durable `ConversationWorkLink` against the
   `conversation_round_id` frozen in the work item data, and rejects any divergence. The `purpose` field
   distinguishes, in particular, `agent.dispatch`, `agent.planning`, and
   `agent.exec`, independently of the concrete Harness.
7. The facade invokes the registered driver, normalizes its streamed or nonstreamed mode, enforces
   a single terminal result, and projects semantic events into the `WorkAttempt` timeline. Token
   deltas are not persisted. A shared safeguard observes reasoning blocks and generated text:
   beyond 30 consecutive repetitions of the same pattern (up to 128 lexical elements,
   including patterns split across transport fragments) without tool activity, it closes the
   stream. The internal harness intercepts that pattern before the facade, removes repeated
   reasoning from model history and warns the model to change approach using authorized tools.
   At most two recoveries share the original budget and effect journal; completed writes are
   preserved. A persistent loop terminates with an unfinished-work diagnostic. Other drivers
   retain the shared guard's terminal failure. See [0176](../../../../_bmad-output/decisions/0176-guided-reasoning-recovery.md).
   The live Conversation and Work surfaces strictly share the same content contract: each
   interaction is an `AIMessage`, their accumulation is an `AIResult`, and the authoritative
   terminal result is also an `AIResult`. WebSocket envelopes may add ordered control signals
   (`started`, `reset`, `finished`), but never define a second message DTO, never reconstruct a
   false stream from terminal text, and never mix `thinking` blocks into the visible
   conversational response.
   A compatible external endpoint may emit structured events over the common client.
   The internal harness enforces the same terminal invariant. Deltas preceding tool
   calls remain visible as progress. Only the terminal result closes the turn.
   The provider and model determine the protocol and request parameters.
8. The structured result is applied to the work item contract, then the Work port persists the
   transition and produced data.
9. Terminal observers record only the necessary deterministic projections. No driver or Harness
   implicitly transforms terminal text into a Messenger send: it returns the `ExecutionResult`
   and retains only the room context required for explicitly called attachments, interactions,
   and tools. For a work item originating from a text round, `app.conversation` guarantees projection
   of the result into Messenger and skips it when the terminal result already contains proof of
   successful delivery. A direct Messenger Work without a conversational link must perform any
   requested send through an explicit tool. Searching for new memories in work items belongs to the
   opportunistic `app.dream` scanner and does not run on this path.
10. The scheduler closes the attempt, releases the lease, and optionally schedules the next step.

The terminal notification separates required text from optional attachments. Discovery, transfer,
and receipt persistence can fail without blocking the text; attachment preparation has a 15-second
deadline to preserve the notification lease. References to unconfirmed attachments remain in the
text. An exact result already delivered to the room is never sent again, even when attachments are
still missing. A text transport error remains an `UNKNOWN` delivery without automatic replay to
prevent duplicates; ancillary errors alone do not produce this state.

## Run Identity, Envelope, and Timeline

`AgentRunIdentityV1` distinguishes four levels that must not be merged: the durable Work, its
lease-bound attempt, the logical run retained during a compatible resumption, and the opaque
identifier possibly assigned by the runtime. Resuming the same objective with the same driver
retains the logical run; changing the driver creates a new identity.

`AgentRunEnvelopeV1` is the future transport boundary. It contains neither secret driver
configuration, nor a SQL connection, nor a callback, nor a host path. Resources are
referenced by canonical URI, and variable fields are bounded. `AgentRunRequest` remains the local
contract so that current drivers retain their control plane without accidentally making it
transportable.

The durable timeline is a bounded projection in `WorkAttempt.data`. It retains identifiers,
sequence, event type, tool summaries, and the compact terminal result, with normalized usage when
available. The `ExecutionResult` carried by the work item remains the complete source of truth; a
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
is also archived in `WorkAttempt.data.agent_checkpoint`.
See [ADR 0093](../../../../_bmad-output/decisions/0093-tool-outcome-evidence-and-console-recovery.md).
A previous conservative classification may be repaired on resumption when the current native
contract now explicitly declares the same tool `read` or `idempotent`; the interrupted call is
then closed as retryable. An unknown or non-idempotent effect without evidence stays blocked.

The execution barrier allows multiple safe readers to progress together, but gives priority to a
waiting writer and returns results to the model in invocation order. This policy remains
deliberately pessimistic: declaring a function safe is a contract decision, not an inference from
its name.

A Claude Work retains the tool call limit set when its run was admitted. Each call admitted to
dispatch reserves a slot in the checkpoint, including reads. A resumed run inherits the limit
and its used slots. Direct recovery and continuation after human approval both reuse the
original call's reservation.
Historical Claude conversation admissions keep these values on the round attempt or the
Deep submission.

Claude returns errors from explicitly read-only external MCP tools to the model. The server
rechecks `readOnlyHint` before dispatch. A `destructiveHint: true` annotation requires effect
journaling even when the tool also declares itself read-only.
On resumption, the Service catalogue and skill reads use current permissions even when an
older checkpoint classified them as effects. These reads use the normal tool budget and
cannot bypass an unresolved effect.

Before each model request, history is compacted according to the resolved context window.
Service call/return pairs remain atomic units, and the most recent elements are retained within the
remaining budget. The JSON arguments of a tool call remain structurally valid: compaction bounds
their large values without removing required fields. The historical Chat adapter locally
summarizes large old results with their fingerprint. The internal harness retains outcome,
pagination and revision controls in valid, bounded JSON previews, including collections
of small values. New results too large for the context also receive an explicit preview.
Original results and call identities remain recorded; a preview proves neither an empty
source nor a failed read, and its marker prevents accidental writes of abbreviated content.
See [0103](../../../../_bmad-output/decisions/0103-tool-errors-return-to-agent.md).
When the provider policy permits it
(OpenAI/Codex and xAI), the Responses adapter calls `/responses/compact` on the old prefix,
retains the last two atomic blocks, and reinjects the encrypted element. Other Responses policies
use local bounding. Storage, summarization, context, and reasoning replay options are likewise
specific to each policy. If native compaction fails, local bounding remains the explicit fallback.

## Usage and Cost

Drivers report a shared `AgentUsage`: input and output tokens, cache, reasoning, requests, tool
calls, and cost. Each dimension carries an explicit quality. The internal harness normalizes
Rig Core usage; Hermes aggregates its correlated LLM calls through the Galaris gateway and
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
neither reconstructed from these projections nor used as the Work's business result.

When a successful step reports a difficulty with `BLOCKED:`, the plan keeps its result
and continues with the remaining steps. The summary identifies the affected step numbers
in a warning also available in `execution_result.metadata.warnings`. The report triggers
neither another planner call nor a repeat of the action. Execution failures, cancellation
and access denials still apply.

During graceful shutdown the Work worker lets active embedded Claude calls finish.
It maintains their leases and continues to process cancellation requests while it
waits. The next worker recovers committed results.

Receipts for calendar reads, upcoming reminders, private memory searches, native
documents, private files and Data queries preserve the original observation.
Delivery checks current access to the disclosed resources. A change in title,
ranking or revision alone does not require recomputing the answer. New queries
still check any requested revision.

## Working Set and Deliverable Postconditions

An explicitly requested independent closing action, such as updating a durable report even
after failure, uses a trailing `run_after_failure=true` leaf. Other dependent steps are skipped;
only closing actions execute, with failure diagnostics in their context. `plan.failure_work_id`
retains failure across closing actions and restarts. A successful report does not make the plan
successful: synthesis communicates the partial result, cause and requested decision, and the
parent ends in `ERROR`. Failed work is never retried automatically. A manual retry rearms closing
actions to update their reports, preserves other successful work and resumes at the first
unfinished step.

The Working Set is a versioned registry stored in `Work.data["working_set"]` on the plan root. A
typed entry carries at least a stable role, a resource type, an exact reference, a state
(`active`, `superseded`, `stale`, or `failed`), and the producing Work. It copies neither a
document's content nor a file's bytes. A new active reference for the same role marks the old one
as `superseded` without deleting it; delegated work items read and update their root's registry under a lock.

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
originated Work has no delivery receipt. Recovering a failed direct execution with an empty model
response requires a delivered artifact and its matching native receipt. A direct execution reported
as successful retains its driver's terminal result, as specified in
[ADR 0101](../../../../_bmad-output/decisions/0101-dispatch-without-action-judgment.md).
Plan leaves retain explicit messaging tools, but their terminal
text is never sent automatically: only the root work item carries the automatic fallback delivery.
A separate progress message does not qualify as delivery of the result: the fallback is removed
only if the exact terminal text has already been successfully sent through Messenger.

The terminal check correlates the artifact and its receipt through the producing Work, source URI
and recorded destination. A receipt for a different file, destination or Work cannot validate the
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
See [0103](../../../../_bmad-output/decisions/0103-tool-errors-return-to-agent.md).

During an internal harness Work, a second consecutive read of the same versioned HTML
page prompts the model with the exact continuation arguments or confirms the end of the
document. From the fourth consecutive read onward, the harness stops the loop if another
read followed that guidance. It waits for the current tool batch to finish. The work item retains
recorded results and exposes a failure without automatic retry. Duplicate receipts in
the model context keep their page coordinates and cursor. One copy of the full blocks is
retained within the context budget.

## Conversational Rounds and Real-Time Audio Sessions

Service cards represent invocation updates rather than text fragments. `tool_call_external_id`
(together with the retry number when present), or otherwise `stream_id`, matches live events
with snapshots without concatenating or double-counting the result. Hermes preserves this
identity through session history and checkpoints. The terminal Work projection includes
AIMessages with bounded content and without arguments or structured results; its tool list is
authoritative, including for harnesses without invocation IDs. Distinct invocations of the
same tool remain separate cards even when their content is identical.
Hermes also publishes text and `thinking` blocks with a persisted identity and
`stream_mode="snapshot"`: their cumulative content replaces the block already received
over HTTP. The default `delta` mode appends only the incoming fragment. Terminal results
remove extra live copies of legacy reasoning blocks; the HTTP snapshot of a completed
Work applies the same reconciliation when the terminal event was missed.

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
See [ADR 0062](../../../../_bmad-output/decisions/0062-identified-message-streams.md).

A human Messenger message is linked directly to a round in its `Room` by `app.conversation`.
Its scheduler claims only the round and uses the effective agent profile's `low` text level.
New rounds use Rig Core. The selected harness executes work items. Earlier rounds without a
checkpoint or effect also move to Rig Core. Rounds with a checkpoint or effect close with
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

The embedded SDK uses the Galaris proxy for external MCP tools. The effect journal and the
active run lease govern each dispatch. Authorization and continuation metadata stay inside
Galaris. The proxy reserves native function names for their original tools.

When a plan step selects tools, Claude initially sees that selection and its companion tools.
`search_deferred_tools` uses the shared catalog to find other authorized tools.
`call_discovered_tool` uses their exact names and arguments. Search and dispatch both recheck
current visibility. The effect journal and approval recovery use the physical tool's identity.
Search results expire at the end of the attempt.

Embedded Claude and Rig Core use the same library and personal skill assignments. Claude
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

In ordinary Chat, Rig Core stores its journal in the round's encrypted checkpoint. A newer message can invalidate
a pending authorization. A tool already running settles before the earlier turn stops. Messages
and model calls retain their original round.

The conversational dispatcher profile responds directly to humans and arbitrates `EXEC`/`END`
for a message emitted by another AI. This `END` terminates only the conversational round without
a response; `EXEC` always launches the direct controller with `standard` effort. This profile
exposes neither `PLAN` nor `high` effort. `END` is no longer part of the active
Work dispatcher contract, which is limited to `EXEC`/`PLAN`. Neither structured output asks the
model for a justification: they contain only the routing fields that are needed and are capped at
256 tokens. The historical field on the durable decision remains reserved for locally produced
diagnostics and deterministic decisions.

The conversational system prompt is distinct from the executor's, but reuses its identity
contract: name, gender, position, personality, and job description. It adds the current temporal
and social context, the authorized native inventory, and the compact catalog of Processes
assigned to the agent. It separately renders the Services from active connections reserved for Work
mode, without repeating those authorized in conversation, and prohibits inferring a lack of access
from this: if the request requires one of them, admission through `work_run` is
mandatory. Its rules require an immediate response for short work; long work first launches a
matching Process with `process_start_conversation`, or otherwise creates a work item with
`work_run`, without ever waiting for completion.

Text rounds carry live data in a `galaris_turn_context` block in the user message.
It contains the current agent's active Goals, active work items and Processes, pending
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
the work item dispatcher. Direct voice paths retain this responsibility in the executor.
See [ADR 0194](../../../../_bmad-output/decisions/0194-conversation-decision-routing.md).
The executor chooses tools and durable work admission.
The controller no longer judges a successful response: missing admission, missing tool activity,
or repeated wording never trigger another execution. Execution errors reach the scheduler,
whose retry budget and protections against duplicated effects remain applicable. `requires_action`
also disappears from Work dispatcher and Lab contracts. Internal and Hermes drivers accept a
successful result without subsequent action or artifact judgment; effect receipts and delivery
recovery retain their own contracts.
A directive containing `@work`, `@plan`, or `@effort`, regardless of its position in the message,
short-circuits the dispatcher and conversational runtime even earlier. In native Chat, these
controls are removed from the visible message and projected into metadata before admission;
tags still present on external transports are parsed deterministically, then the canonical
operation creates a work item linked to the round before its confirmation is published in the room.
The prompt proactively requires fresh wording in a single pass. For AI peers, the dispatcher
retains its loop limits and `EXEC`/`END` gate. It performs no validation retry: malformed
structured output immediately triggers its deterministic `END` fallback.
Every new root, including one requested by `work_run`, nevertheless goes through a
dedicated structured call at the effective profile's `standard` level. This call directly
reconstructs the standalone `label` and `objective` from the canonical chronology, frozen turn,
Memory, continuity, related work, URLs, and attachments. Service arguments are only hints, and
references absent from the context are rejected. Its system instruction is the administrable
Markdown Param `ai.work-objective-system-prompt`. The server separately injects the room,
interlocutor, and dispatch controls. It verifies idempotency before the call and round freshness
afterward; no intermediate object is persisted.
When the source request already quotes the exact current messages, the prompt refers back to
that quotation. Distinct annotations remain in the chronology, and provenance checks still
use the full context.
These directives never make the conversational controller plan: they use a deterministic `EXEC`
path, then call the canonical admission operation before any
conversational LLM runtime. On a durable Work, a message directive is a preference negotiated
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
and call `work_run` with `AMEND_CURRENT` or `AMEND_QUEUED`. `app.work` remains the
sole owner of durable interruption and resumption.

In **Preferences → Instructions**, each custom prompt replaces its own default.
The shared `ai.galaris-operating-prompt` combines with `ai.executor-system-prompt`,
`ai.conversation-executor-system-prompt` or `ai.voice-executor-system-prompt`.
The `ai.conversation-action-policy` prompt guides conversational actions, including what
to do after an unchanged `work_resume` receipt. The receipt describes the outcome of resumption.

Routing, step execution, recovery and synthesis use conditional blocks in a single Work
prompt. The server
supplies context data, available choices and the output schema. It enforces permissions,
revisions and limits independently of the configured text.
By default, the conversation policy classifies each requested result into four paths: direct response, small governed
conversational effect, assigned Process, or background Work. Bounded Memory operations, state
consultation, and explicitly exposed interaction resolution remain foreground operations; an
external effect corresponding to a Process retains absolute priority over a work item. The Process
catalog no longer repeats this arbitration in short prompts: it provides only the selected metadata,
while the conversational policy is its sole owner.

This policy also owns capability-limit handling: a function absent from the round, incomplete
discovery or an earlier assistant refusal does not prove impossibility in a work item. The work item
can investigate a method; verified limits, ACLs, human denials and pending approvals remain
authoritative. Text, turn-based Voice and realtime receive the same local projection of
Services excluded from conversation, without remote discovery or mounting additional tools.
No additional classifier runs. Updates preserve customized prompts; see decision
[0297](../../../../_bmad-output/decisions/0297-unified-conversation-capability-policy.md).

The three executors share a single `Untrusted data boundary` node placed before context data.
Memory headers and conversational rules no longer repeat this hierarchy. Short prompts also open
with a first-person declarative identity and add an embodiment reminder immediately before the
configurable suffix; this recency repetition is intentional and distinct from policy duplication.

In text and voice conversations, each native message exposes only a visible envelope
`[local ISO timestamp | author]`. Rig Core simultaneously retains its timestamp and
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
it does not replace the current subject with the runtime name. The initial Work projection
filters older work by state and bounds each objective, without limiting the number of still-active
Work items. The model may call `work_list` to find an older Work. This call remains
limited to root work items in the current conversational context, omits their large results, and
retains active Working Set references; `work_get` provides bounded detail by UUID.

Galaris imposes no output cap or cumulative token budget on Work, conversation, and voice
executors, or on specialized LLM mechanisms. An already assembled history or prompt must never
prevent a response because of an application bound. The physical context window and provider-
specific limits still apply. Dream mechanisms likewise do not add a Rig Core
`request_limit`: their validation retries remain bounded by the output contract or by their
explicit business loop. In their tracking, `attempts` counts claimed executions of the mechanism,
while correlated LLM requests are counted and displayed separately: one execution may contain
several. A text round, which must remain short and delegate substantive work, nevertheless has a
five-minute wall-clock timeout: it prevents a suspended runtime or tool from renewing its lease
indefinitely and blocking all subsequent room messages. Its scheduler renews the durable lease
during execution and also cancels the stream if the ownership token disappears; a single round
therefore cannot continue in two provider calls.
Each native MCP tool additionally has a wall-clock timeout bounded by
`WORK_TOOL_TIMEOUT_SECONDS` (300 seconds by default), shorter than the action inactivity timeout.
A suspended file provider or network call thus returns a recoverable tool error to the runtime
instead of immobilizing the entire Work. `WORK_ACTION_TIMEOUT_SECONDS` is a durable progress
watchdog: each checkpoint or semantic event resets it. Total duration is therefore not bounded,
and a work item may remain active for several days; only continuous absence of progress for the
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
periodic job immediately applies the same rule to an `agent.exec` call whose Work is already
`SUCCESS` or `ERROR`.

A substantive request first compares recent work items in the same context. The controller explicitly
chooses to complete the same active deliverable, modify a deliverable still in the queue, create
an independent Work, or request clarification. The backend validates scope, revision, and
amendability. Creation returns its identifier without waiting; an amendment retains the UUID and
records an idempotent `WorkAmendment` row. This work item returns to the nominal flow above and
therefore uses its usual driver. It remains an execution mode of the same agentic identity and
fully retains its Messenger address: the planner, driver, approval interactions, and tools may
speak, ask a question, and publish the final result through the ordinary Work flow. The
conversation link serves lineage and tracking; it does not make the work item silent or duplicate its
output.

The controller admitting it always remains internal, including when the agent is configured with
Hermes; only the newly persisted Work then goes through normal resolution of its driver. The
conversation guard therefore modifies neither the `AgentDriver` contract nor the Hermes path.

An LLM call from the controller carries `agent_run_id` and `conversation_round_id`, with
`work_id=NULL`. The proxy therefore cannot assign it the active external Work heuristically. The
external Harness limit of one work item and the search for its single durable lease correlate its work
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
builds an `AgentRunRequest(work_id=None)` with `ConversationRound.id` as `run_id` and
`conversation_round_id`, composes the same context providers, then freezes the `internal` driver
and the effective profile's conversation model (with the same no-fallback behavior as text).
The Rig Core executor uses the conversational prompt and exactly the `conversation_only`
projection; the configured Work driver, especially Hermes, and its full catalog never participate
in the round. The terminal stream contract remains unchanged. The scheduler, leases, and
`WorkAttempt` do not participate in this path.
The normalized terminal result is retained on the round and loaded on demand in monitoring,
without inflating the call list. `LLMCall` records remain a separate correlated projection.

`LLMCall` traces are audit and accounting records: deleting a work item never deletes them. It
immediately closes any calls still marked `running` as `cancelled`, without modifying usage,
token counters, cost, or partial output.
The presentation `prompt` field of an `agent.exec` call projects the Work's durable objective;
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
process crashes between Work deletion and this closure.

In the STT pipeline, local detection during playback first pauses output without
consuming retained audio or cancelling the run. An empty final transcript removes
the provisional indicator and resumes retained playback. A nonempty final transcript
confirms the interruption: it cancels the current run and ends the round as
`INTERRUPTED`. If no effect has started, its effective objective remains pending in the session
and is prefixed to the next transcript. The shared
prompt authorizes speech and bounded consultations. Any other action must launch an assigned
Process asynchronously through `process_start_conversation`, or a self-contained Work through
`work_run`; the conversational runtime never performs this action directly.

The voice pipeline uses Rig Core for each new round. Calls are logged as `conversation.audio`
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
creation, amendment, and reading of a work item, discovery/reading of assigned Processes, and
asynchronous launching of a Process. The control names (`work_list`,
`work_run`, `work_get`, `process_start_conversation`) and the
action policy are the same as for the pipeline. `work_run` uses
`AgentWorkPort`, creates or amends the durable Work before returning its UUID, then wakes the
scheduler. Process functions go through the `app.process` facade. The provider model therefore
has no direct access to `app.work`, ORM models, or PostgreSQL.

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

A new Deep message replaces earlier submissions without a final reply. A queued
input is cancelled without calling the harness. A running submission follows the
same rules as Stop before the new turn begins. `@steer` remains an explicit Claude redirect.
Final publication and stopping contend for the submission lock in the Messenger journal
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
goes to the selected harness. Standard Chat text normalization follows the mode decision.
A pending standard Chat round or interaction does not block admission to Deep.
In Deep, a short publication deadline flushes pending fragments even if the
harness pauses. After an assignment change, Claude submissions
already admitted keep their target until completion, including while waiting for approval.
The next message admitted after they settle opens a session on the new harness.

If the worker stops after Messenger records the reply, Deep attaches the message
to its submission and completes the turn. Harnesses with native sessions resume from
their own history. If that history is unavailable, they start a new native session with
the current input. Earlier exchanges remain visible in Chat.

A tool authorization belongs to one submission. Deep releases its lease while it waits.
A new ordinary Deep message cancels the pending authorization. After a decision for a
submission that is still active, Deep restores the encrypted checkpoint
under a new lease. If the worker is interrupted after recording the wait, Deep recovers that
wait from the checkpoint. Stopping a waiting submission cancels its authorization and releases the queue.

For an earlier ordinary Chat round with a checkpoint or effect, lease expiry closes the
round and preserves its evidence. The next round uses its own input messages.

## Execution Matrix

Rig handles ordinary conversations and structured routing and planning decisions.
Claude Agent executes new native Works regardless of the profile model. The SDK
speaks Anthropic Messages to the local gateway. For other provider protocols,
the gateway translates each request and response. Claude Agent controls tools
and subsequent turns. Recorded attempts retain their original driver.

| Driver | `standard` effort | `high` effort |
|---|---|---|
| `internal` | Direct Rig Core execution | Direct Rig Core execution |
| `claude_embedded` | Embedded Claude Agent SDK | Embedded Claude Agent SDK |
| `openai_messages` | Previously reserved external executions | Not available |

## Error, Cancellation, and Resumption

- Tool search uses short transactions to read and write the index and releases the
  connection before each embedding call. Concurrent searches for the same catalog and
  model share one index refresh within the process.
- Text conversation streaming checks for controls and new messages on a post-commit
  wakeup, with a PostgreSQL reconciliation every two seconds when no signal arrives.
  The durable guard before an effect still applies.
- LLM supervision fragments and periodic Work text or reasoning snapshots are produced
  for interested clients. Each live Work run keeps the latest pending snapshot while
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
- The internal harness records every active run under its `run_id` and `work_id`.
  A cancellation requested from the driver uses the driver’s `CancellationToken`; a work item pause
  or lease loss may retain its external asyncio cancellation. In both cases, the runtime
  retrieves the run's detached history, persists an `interrupted` checkpoint, interrupts the
  current provider request and MCP call, stops the active console command, then closes all
  registered resources. Resumption provides this history to Rig Core, which repairs incomplete
  tool calls before the next turn; the Galaris effects journal remains solely authoritative for
  deciding whether resumption is safe.
- The internal harness accepts parallel tool calls and bounds them to the run limit.
  Native tool calls have independent transaction boundaries. Checkpoints and events are locked
  in journal order and then persisted in an independent transaction. A local failure therefore
  rolls back without invalidating another tool's session or the Work's durable transaction.
  Services declared `exclusive` remain barriers, while only tools explicitly marked `safe` execute
  simultaneously. The work item scheduler and conversation controller sequential sessions remain
  available during runtime initialization (catalog, model, context), then their transaction is
  released before the first model request; no parallel branch uses them.
- Three identical consecutive failure results for the same tool and arguments interrupt the
  internal run: the model cannot turn a deterministic error into a loop of thousands of calls. An
  invalid skill-resource read additionally uses the harness retry protocol with at most two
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
  conversation history make the checkpoint resumable after it changes to `completed`, or to
  `failed` for a proven rejection before effects. `ModelRetry` alone proves no such rejection:
  a timeout may follow a mutation. Native rejection evidence is tied to the operation UUID.
  Historical structured validation errors can repair matching calls; text errors are insufficient.
  Resumption reinjects this history and serves already journaled results without calling the tool
  again. An effect left `started` must first be reconciled; without a receipt it remains blocked.
  Unanswered tool arguments are never compacted.
- Fallback Messenger delivery, executed outside MCP, follows the same protocol. After durable
  acknowledgment, resumption returns the terminal result directly without calling the model or
  resending the message.
- A checkpoint bound to a retired harness cannot be restarted on a different engine.
- `Work.paused` and pause reasons suspend scheduling without replacing the phase.
- `PAUSE` remains a legacy PostgreSQL value and must not be reused.
- Expected coordination suspends progress and then returns through the explicit
  `RESUME_COLLABORATION` event, without replaying tools that have already run.

## Entry Points to Read

- Contracts and execution — `back/app/agent/mod.rs`, `back/app/harness/mod.rs`.
- Driver selection — `back/app/harnesses/configuration.rs`.
- Tool discovery — `back/app/services/inventory_router.rs`.
- Persistence and commands — `back/app/work/mod.rs`.
- Context — [memory flow](memory.md).
- Conversations — `back/app/voice/mod.rs`, `back/app/chat/mod.rs`, [Messenger](messaging.md).

## Sourced scope and coordinated replacement

Server admission stores `ExecutionScopeV1` (`galaris.execution-scope/v1`) in
`Work.data["execution_scope"]`. The original demand becomes requirement `demand`; sourced
amendments and clarification answers add requirements and increment its revision. Grants
use exact references. At conversation admission, preparation can resolve an existing resource
implicitly named by the current request, such as the same tracking document. It retains
verbatim quotes of that request and the context identifying the URI; the server checks
their provenance before granting only `file.write`. A reference in the objective or memory
alone is insufficient. This resolution grants neither deletion nor transport.
See [0206](../../../../_bmad-output/decisions/0206-contextual-task-write-targets.md). Children inherit
the parent scope even when their prose or payload supplies other grants. Historical work items
without a scope preserve their existing execution path.

The planner emits `requirement_ids` and `target_refs`. Deterministic validation rejects
omitted requirements, unknown keys and unsourced targets. It checks declared coverage,
without replacing semantic result evaluation. Necessary clarification uses the same Work.
Runtimes and `AgentRunEnvelopeV1` receive the scope.

The filtered `app.services` catalog optionally exposes owner-defined `EffectDescriptorV1`:
capability, kind, targets, visibility, reversibility, idempotence and receipt. Preflight
persists before the effect and rechecks the revision after native authorization. Reads and
descriptor-defined ordinary creation remain autonomous. Verified creation in the Working
Set permits updating that artifact; reading a resource does not. Unknown versions, stale
scopes, stopped work items and divergent targets prevent the effect. Services without descriptors
remain usable and record an unknown effect under existing controls. Domains retain their
ACLs and final validation.
Process declares autonomous selection from its assigned catalog when the request specifies
no exact workflow: `allow_and_record` retains this decision under live assignment and native
authorization. An explicitly requested workflow cannot be replaced with another one.
Goal cycles source their scope from the description; tracking never creates grants.
Judgement appends its mandatory rules to the system prompt after the editable Param
`ai.goal-tracking-system-prompt`. The judgement request carries the observations and
tracking needed for the decision.

Bounded decisions live in the active attempt, or the work item projection when no attempt exists,
without changing the Work's business revision. `WorkActivitySnapshot` exposes a scope summary
(version, revision, source, owner and requirement/grant counts) and preflights through existing
activity, with no second timeline. The complete scope remains in `Work.data` and the runtime
envelope; each activity refresh does not repeat it. Produced-resource checks batch provenance
without reloading each producer's objectives, messages and execution history.

Explicit replacement freezes the descendant tree and calls external owners outside Work
locks. The successor remains suspended until each run has stop evidence, leases are released
and the Process owner confirms termination. Tree expansion, a new run, deletion or an unknown
owner produces a conflict. Human holds and independent work remain preserved. Goals and
unknown waits are explicitly refused. See [0170](../../../../_bmad-output/decisions/0170-execution-scope-and-durable-controls.md).
