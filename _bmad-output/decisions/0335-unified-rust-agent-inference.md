# 0335 — Unified agent inference in Rust

Status: Accepted

This decision extends the [standalone Rust backend](0334-standalone-rust-backend.md).
The Python backend remains the behavioral reference during migration.

## Inference boundary

`app.agent` owns agent identity, relationships, preferences and administration.
`app.dispatch` defines the permitted routing choices and validates proposed
plans before execution. Work and Conversation own their authority, demand,
state transitions and delivery. A proposed plan cannot grant access.

`app.harnesses` manages assignments, catalogue and effective capabilities.
Driver support for streaming or cancellation does not enable that capability
on a remote account. The OpenAI Messages transport lives in
`bridge.openai_messages` and the Claude SDK integration in `bridge.claude_agent`.
Remote text responses are buffered until the transport validates the complete
answer and the owner rechecks publication rights. Local cancellation closes
the transport without claiming that the remote service stopped.

Work requires the remote authorization protocol and a hidden MCP principal
before sending an objective. Discovery of a model alone grants no execution
authority. A lease takeover observes the same actor with the sealed credential
and never repeats creation. An approval wait retires the observing attempt.
Work transfers the grant to a fresh attempt only after the recorded requests
have settled and the requester, assignment and objective still match. A
remembered decision applies to one agent, manager, policy version, action
and assignment revision. Each operation still has its own claim and receipt.
A stopped actor awaiting children relinquishes its grant. Only Work can
consolidate registered children and admit a new synthesis.

The managed model gateway requires the run credential in addition to the
system token. Its immutable binding selects the Work, model, agent, caller
and attempt. The physical call journal provides usage across observer
changes. Work projects that aggregate once instead of adding remote estimates.

`app.harness` owns the provider-independent contract for agent inference.
A request combines the prompts, ordered history, model parameters, output contract, deadline
and execution origin. Consumers receive normalized `AIMessage` events followed by
one terminal `AIResult`. Streaming and buffered consumers share the same execution
and result assembly. A candidate result becomes final only after the adapter
closes. A second result, a later message, a missing result or a close timeout
produces a single protocol failure. Usage reported before failure stays billable.
Partial output remains available in the event stream and the journal after failure
or cancellation.

Logical observations identify the call, attempt and ordered sequence. Each
physical call journals its own identity and, when admitted by a logical
execution, a parent call and attempt. The embedded gateway receives the
attempt identifier in its encrypted credential independently of the domain
lease. A legacy credential without this identifier leaves the parent unset.
The relationship grants no authority and does not create another charge.

`app.llm` owns model resolution, provider admission and transport, the PostgreSQL
inference lifecycle and physical-call accounting. Rig Core supplies model and
protocol implementations. Each adapter preserves the provider's supported inputs,
parameters, usage counters and terminal events. Structured output undergoes local
validation against its contract even when the provider enforces a schema.

An explicitly supported protocol fallback requires a provider rejection before
the first output. The alternate protocol acquires a new physical permit and
writes its own receipt. The inference keeps one terminal result and reports
usage across both calls.

For saved API-key connections with no catalog code, text routing can resolve
the provider from an exact catalog URL. Existing provider codes take precedence.
A recognized legacy URL keeps its saved path. A stale catalog code keeps the
legacy Chat protocol, including for a custom OpenAI-compatible endpoint.
Managed Codex still requires its owner-bound OAuth connection.

For authenticated standalone inference and eligible native Chat rounds, the
agent's profile determines the secondary model and its effort at admission. A
qualifying provider failure may use that frozen route. For standalone text, a
qualifying transport interruption or overload can trigger the switch after text
fragments. Both physical calls use one logical request allowance. Their stream
identifiers, receipts and metering stay distinct. The terminal text comes from
the selected provider.
Managed Codex uses the selected account's encrypted OAuth session, with a
fresh ownership and credential check at physical admission. The journal
records billed cost and inference value separately for subscription models.
The metered profile can replace a subscription refused before dispatch. A
confirmed upstream Codex 401 can trigger one renewal for the same account and
model, followed by a separately admitted physical call. A native private Chat
round proves attribution from the original authenticated message, the current
room membership and the exact lease.

The versioned output registry verifies the saved schema against its registered
contract before dispatch. The same definition supplies the model's output schema
and validates the returned value for both tool and prompted modes. A rejected
candidate can be sent back to the same provider with validation feedback and
the original output tool call identifier. Correction counts toward both the
validation retry counter and the physical request limit. The invalid candidate
stays in memory. An explicit resume starts an attempt from the saved request.

The named profile decision endpoint freezes the selected decision model and
the profile's permitted text alternate. The connection determines the transport
for the existing `decision` capability. OpenRouter retains `/api/alpha/decisions`.
Custom decision providers and Ollama use `/v1/systemone`. Both endpoints receive
the same closed choices through `bridge.systemone`. Decisions use the same
inference lease, physical accounting and terminal result as text generation.
A recoverable failure can use the registered
decision-selection contract once on the frozen text model. The journal preserves
validated usage on rejected provider answers.

`app.work` owns Work execution, and `app.conversation` owns conversation rounds and
Deep submissions. They supply the authenticated origin, apply the result to their
own state and retain control of their leases and continuation. The execution owner
revalidates the live attempt after acquiring provider capacity and before dispatch.
The standalone inference API admits its own authenticated requests. Runtime lineage
comes from the owning domain and is recorded with each physical call.

Rust can create and run eligible manual text work items. Creation reserves the
scheduler before the work is visible. Work owns the durable attempt, lease and
terminal projection. The native worker recovers its own leases, and the Python
scheduler excludes those owners from automatic lease recovery and preemption.

A V5 `PLAN / high / direct` decision can start a native plan for an eligible
root text Work. A plan may contain ordered groups. Only its leaves execute.
An ordinary text leaf receives no tools. A tracked leaf can report progress
on its own Work. The leaf count limit is frozen at admission. The planner,
each leaf and the synthesis use their own admitted inference through the facade.
Work advances the cursor only after recording the current leaf's receipt. The
next leaf reads the ordered results that precede it. If a leaf fails, Work
closes the remaining leaves before scheduling them. If synthesis fails, Work
can finish with the aggregate result. Separate receipts let recovery apply
each outcome once.

A forced `PLAN` route with high effort can start the same workflow directly.
Work records the deterministic `CREATE` phase at zero cost and reserves `PLAN`
with a new lease. The planner makes the first provider call. The worker verifies
the forced route against the original Work attempt before it admits that call.
Forced `EXEC` uses the same deterministic `CREATE` phase followed by its own
execution lease. Work freezes the chosen profile slot and records when an
unconfigured high-effort slot falls back to the same profile's standard model.

An explicit text-only Chat request for an internal agent with `@work @exec @standard`
or `@work @exec @high` uses the standard profile model to prepare the Work
objective. Preparation belongs to the conversation and journals one structured
result. The original message stays in the objective alongside the generated
context. Only an authorized receipt for that input and round may create the
Work. Admission and the Messenger acknowledgement commit together. The Work
then uses its own execution lease and the requested effort. A separate
notification worker applies the terminal Work receipt to the original Chat room
and records the delivery in the same transaction. Both workers can recover the
receipts after restart without submitting work or publishing a message again.
With a configured dispatcher, a bare `@work` uses that same preparation and
lets the dispatcher choose standard execution, high execution, or a plan.
The parent Work retains its Chat proof across planning and synthesis. Each
leaf has its own execution receipt and the parent publishes the single Chat
notification.
When Work capacity is full, the conversation can commit an acknowledged Work
in `CREATE` with its original receipt and no execution attempt. Conversation
revalidates that receipt before asking Work for the first execution lease.
Work checks capacity atomically and an authorized cancellation can close a
queued Work before it makes a call.

Work commits a forced stop before reconciling Goal and collaboration state.
The stop keeps the key-share locks of in-flight traces compatible with lease
revocation. A peer response must match the admitted question, the inbound
journal, both agent identities, the connection, platform and room. Work
consolidates settled contributions in creation order under the parent lock.
The context, round count and consumed markers commit together. A manual hold,
an active claim or an unapplied amendment prevents automatic resumption.
This reconciliation never issues an inference or transfers a runtime session.
During coexistence the current scheduler owns the Harness action that stops
paused roots. Its Nginx route remains on Python.

The standalone Chat Work panel requires current room membership and
`WORK_ACCESS` or `WORK_EDIT`. The message window selects linked Work roots.
Their descendants remain visible across Agent delegations. The Python panel
also includes unrelated ongoing Work of the room's Agent for every reader.
Rust limits those extra items to that Agent's manager or a user with
`AGENT_MANAGE_ALL`, because permission to read one room does not grant access
to work requested in other rooms. Viewing as an Agent additionally requires
`CHAT_IMPERSONATE`, management rights over that Agent and its room membership.

The Process panel uses the same window and Work tree. It includes direct
Process launches and runs whose Work or awaited Work belongs to that tree.
Python resolves summaries from the links alone. Native Chat also applies the
live run policy used for Process details before counting and paging, because
summaries contain inputs, outputs and engine metadata. A revoked grant hides
the entire run, including its contribution to the count.

The Document panel filters room metadata, message references, round tools and
active Work resources through the Document library’s current access rules.
Python resolves titles of some referenced documents from the link alone. Native
Chat requires access through the user or a managed Agent before displaying the
title or counting the document. Creating a room document also requires control
of its owning Agent. The initial revision and the document store the room ID
together. The editor’s preferred room remains a separate per-user setting.

## Chat profile and external identities

The profile can read the external messaging identities linked to the signed-in
human. Unlinking affects that user only, never a native Chat membership or a
provider bot. Native Chat notifies the authenticated user of a scope change
after commit. While Python owns websocket delivery, it also handles unlinking.

The profile currently sends only a service and a typed external identifier to
`PUT /api/chat/identities/{service_id}`. The Python implementation accepts
a previously unclaimed identifier and thereby exposes the remote sender’s room
history. An Agent’s connection cannot authenticate the human sender.
Keep this write outside the native router until the service can verify control
of that external identity. During coexistence this legacy route stays on Python.

## Claude Agent and effects

The embedded Claude Agent harness uses the same event and result contract.
Its native Anthropic traffic passes through the local gateway with a signed,
lease-scoped credential for a Work attempt or Deep submission. The gateway derives
the authorized agent, model, attribution and request budget from the stored origin.
Ordinary Chat rounds follow the internal inference path. The lifecycle follows
[embedded inference authority](0327-embedded-conversation-inference-origin.md) and
[Claude Deep continuity](0333-claude-deep-continuity.md).

For Work, the private Claude MCP server publishes the native execution catalogue
for the current agent, including revision-bound skill tools. The signed origin
commits to the sorted names, schemas, descriptions, account bindings and policies.
The gateway rebuilds the declarations before provider I/O. A callback must match
the actual provider turn, including its arguments and call ID. The shared worker
dispatches the operation and saves a sealed receipt before another turn may use it.
Claude keeps its own transcript and does not receive a Rig recovery record.
Lease checks and the SDK stream must make progress concurrently. A callback
may hold the very attempt row that the check needs to read before the next
model call. Settlement releases any unfinished check and revalidates the
origin before accepting the terminal result.

An explicit retry of a forced, owner-requested Claude execution can reuse its
frozen request only if the previous attempt failed without tool activity.
It retains the original logical run and request ceiling. A pending operation,
a tool turn without a receipt or an incompatible checkpoint blocks this path.
Chat checks the observed revision before changing the Work. Subsequent
verification authenticates the saved reply and checks access to the same Work.
A scheduler transition cannot invalidate an accepted control receipt.

Work approval waits release the transaction while the SDK waits for the decision.
An authorized direct Work may request one text contribution after directory
reads only. The worker commits the authenticated tool receipt, child and paused
parent in the same transaction before closing the SDK turn. The scheduler
checks the caller, recipient, conversation and service access again before
using the result. Rig produces a text-only synthesis with the same run and
request budget. It receives the authorized contribution as untrusted evidence.
It cannot replay the SDK tools or continue its transcript.

An eligible direct Goal or native Process activity can ask its authorized
human one question. The worker persists the question, tool receipt and
paused Work together before ending the SDK turn. Only a reply matched by
the owning domain can open a fresh Rig attempt. It keeps the original run,
model, request limit and incurred costs. Goal finishes in text. Process
retains only the tools of the assigned activity. Deep submissions use their
own grants. A Work credential cannot authorize a Deep tool or a local SDK
command.

For a Chat dispatch, Rig owns the routing decision and the frozen EXEC claim
identifies the intended executor. Chat publishes the terminal result only
after matching both phase receipts and the live audience. Earlier dispatches
could bind Claude at handoff. Their original model, budget, attempt and run
must still match the signed origin.

Chat accepts a stop against the exact attempt the requester observed. A queued
round can close before any model call. An in-flight stop prevents both lease
renewal and the publication of a late reply. Once acknowledged, the round
consumes its queued inputs and releases the room for the next turn.

Eligible direct text rounds can pause and resume under their original round
identity with a new attempt. Chat can reserve a successor and append its inputs
in journal order while the previous attempt is draining. The successor acquires
its lease only after the pause or stop is acknowledged. A pause preserves the
original inputs for the successor. A stop consumes the original inputs and
preserves the new inputs.

An ordinary Chat turn can attach one PNG or JPEG already published in the same
private room. The selected sending role and receiving agent authorize the
canonical URI, which stays in the Chat journal. Rust verifies the immutable
file after checking the round, then checks the attachment again before the
physical call. The image goes to a compatible OpenAI Responses model in memory.
The operator can provide the existing file store as a read-only mount. Image
turns support Stop. Their reply appears after terminal authorization.

A native Claude Deep image turn uses the same canonical source, with a one
megabyte transport limit. The embedded credential binds the current file's
media type, length and digest. The gateway checks that binding and the live
file access before generation and token counting. Claude processes the image
in its temporary workspace and starts the next turn from canonical Chat
history. This image route runs a text reply with tools disabled.

The Chat request commits the native Deep submission and its inference together.
A bounded Claude worker claims the exact submission lease before starting the
SDK. Recovery can publish an already committed result under the same lease
identity. The next provider call requires a current lease.

Deep publishes public Claude text fragments through its ordered HTTP event
journal before the turn completes. A reader resumes from its last cursor.
Stop and steering preserve the fragments already committed. Tool activity uses
a public name and state. Once a tool receipt can affect the answer, the prose
waits for terminal authorization. The terminal result controls the canonical
Chat reply.

A Deep message received during an active turn or an approval wait stays queued
in the canonical journal. Promotion waits for the previous submission and
inference to settle, then takes the oldest eligible entry. For a supported
Claude image turn, the queued entry binds the published file and the sending
role without storing the image bytes. Promotion checks the same attachment and
current rights before creating an inference. Revocation closes that entry
without contacting the provider. In a workspace-free
native Claude text session, admitted `@steer` requests have priority over
ordinary queued inputs. The worker requests a cooperative CLI interrupt and
binds its acknowledgement to the existing lease and exact replacement. Only
the acknowledged interruption adds the previous user input to the replacement
prompt. The replacement rechecks that input and the original sending role before
dispatch. A natural completion publishes the original reply. Each replacement
builds the visible history from Chat and keeps any contextual SDK transcript out
of future turns. A fork copies the visible prefix through the selected reply.

A workspace-free Python embedded session can move to the Rust worker when its
completed turns use only the canonical text journal. The transition keeps the
session identity and checks the current room, requester, agent and driver under
lock before admitting the next turn.

A workspace-free Python Claude session carrying an opaque transcript can close
and hand off its visible messages to a Rust successor in the same room. The old
transcript and tool checkpoints stay with the archived session. A private
digest binds the successor's admitted history to the canonical messages. The
worker and the Anthropic gateway revalidate that history under the live lease
before use. Subsequent turns in this successor read the canonical journal.

Native Claude Deep continuation encrypts the SDK transcript in a private
checkpoint bound to its submission lease. For eligible text replies and
automatically authorized directory calls, it promotes the checkpoint with the
canonical reply. The next turn checks the journal inputs, owner and model before
restoring the transcript and starting the SDK with the saved session identity.
It rechecks the rights and encrypted receipts of historical directory calls
without executing them again. Forks of eligible text replies copy the initial
canonical message segment into an independent room. A tool-free SDK transcript
from the selected reply seeds the branch only when its journal witness matches
the entire copied prefix. The branch gets distinct SDK session and message
identities and its own encrypted checkpoint. No inference, approval or effect
receipt is copied. If the checkpoint is absent, invalid or no longer matches
the journal, the branch starts from the visible messages alone.

Model attempts keep the durable lifecycle defined in
[ADR 0097](0097-durable-inference-lifecycle.md). Each explicit replay has its own
identity. A resumed calculation has a new attempt and uses the frozen request.
A consumer can resume reading the journal without starting another calculation.
Cancellation closes the local transport and preserves committed messages.
The request version identifies its worker runtime. Each worker resumes its own
executable requests, and the standalone API can read previously stored public
requests across the two runtimes.

Tool execution belongs to the governed service boundary. A call needs the live
lease, current permission and a durable identity before dispatch. Recovery reuses
a confirmed receipt or reconciles an unresolved outcome before any further dispatch.
The inference journal accounts for model work and the effect journal proves tool
outcomes. Native Claude Deep uses this boundary for the Agent Service's
`team_list` and `team_members` reads. Their enabled policies are checked by
tool name. They share the submission's tool budget and each private receipt
is recorded with its debit. Before the provider receives a `team_members`
result, the gateway matches it to its sealed receipt and checks that the
listed roster is still current. If the team has disappeared, a sealed error
receipt preserves the debit and lets Claude continue the turn. Later turns
after a `team_members` read use the canonical Chat history.

When `team_list` or `team_members` requires a decision, the worker commits an
approval and seals the pending SDK tool call before releasing the Deep lease.
The existing permission route records the decision under the approver's current
rights. The queue claims the same submission with a fresh lease and resumes the
SDK session with the exact tool result or refusal. The tool budget and deadline
come from the original submission. A refusal needs no directory read. If a
`team_list` receipt precedes a pending `team_members` call, the queue reuses it
after rechecking access. An expired or revoked approval ends locally.
Subsequent turns can use the canonical Chat history.

When a previous turn retained a directory transcript and an Ask policy is active
at the next admission, the worker starts a fresh SDK session with the visible
Chat history. It verifies the history before dispatch and preserves the earlier
encrypted transcript and receipt with their original submission.

A new turn also falls back to the verified Chat journal if the published SDK
history cannot be read. Admission retires only a pointer backed by a completed
submission in the same session and keeps that submission's encrypted evidence.
An unanchored pointer is refused. This recovery does not apply to a waiting
approval or to a lease that already admitted a particular runtime history.

A manager can remember a decision for an exact directory tool and connection.
The authorization and the connection rule commit together. The waiting turn
still presents its sealed decision before using the tool. A later turn applies
the connection rule through the ordinary service policy. A change to the
bound configuration can invalidate the waiting decision before execution.
Permissions can cancel a pending or approved directory decision before it is
consumed. The selected role needs the revoke privilege and authority over the
agent. The cancellation invalidates the signed operation and wakes the waiting
submission. The saved rule on the connection remains independent of that decision.
An owner reviewing the decision does not have to wait for the team directory
when ownership already proves their dialogue authority.

### Console commands in a Work

The embedded SDK receives a private MCP catalogue scoped to the current
Work lease, the agent's owner, the active Console account and the effective
function permissions. The local gateway binds each command to the physical
model call, provider call ID and exact input with a keyed digest. The SDK
callback must match that digest and the observed pre-tool hook. Deep and
standalone MCP credentials cannot authorize a shell.

The Work keeps its lease while a Console decision is pending. The server
releases the provider slot and holds no database transaction across the
decision or SSH I/O. It records a direct remote operation before dispatch.
An approved operation uses the existing authorization claim. Only a
confirmed result can replace the pending state with a sealed receipt.
A previous checkpoint cannot authorize a retry after an interrupted send.
Session controls also require a matching launch receipt and remote Work
identity. The next provider request must reproduce the verified exchanges.

## Qualification

Qualification starts with ordinary text conversations and embedded Claude Agent
on its supported origins. It expands per provider protocol and supported capability.
The Rust and Python backends replay the same synthetic inputs and upstream responses
in isolation. Compare request semantics, message ordering, terminal results, usage,
cost and errors. PostgreSQL cases cover access scopes, concurrent claims, replay,
lease loss and a restart at the effect boundary. The embedded Claude qualification
exercises the pinned CLI across the local gateway.

Each proof covers its tested route, provider capability and runtime. For the
current qualification scope after the Python server retired, see
[0343](0343-retire-python-server.md) and the
[execution journal contract](0340-agent-execution-journal.md).
