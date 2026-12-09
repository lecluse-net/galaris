# 0335 — Unified agent inference in Rust

Status: Accepted

This decision extends the [standalone Rust backend](0334-standalone-rust-backend.md).
The Python backend remains the behavioral reference during migration.

## Inference boundary

`app.agent` owns the provider-independent contract for agent inference. A request
combines the prompts, ordered history, model parameters, output contract, deadline
and execution origin. Consumers receive normalized `AIMessage` events followed by
one terminal `AIResult`. Streaming and buffered consumers share the same execution
and result assembly. The driver supplies the authoritative final answer.
Partial output remains available in the event stream and the journal after failure
or cancellation.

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
the profile's permitted text alternate. The OpenRouter decision operation uses
the shared HTTP transport and the same inference lease, physical accounting and
terminal result as text generation. A recoverable failure can use the registered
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
root text Work. The plan supports flat standard text leaves with no tools or
resource grants and uses the leaf count limit frozen at admission. The planner,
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
lets the dispatcher choose standard execution, high execution, or a flat plan.
The parent Work retains its Chat proof across planning and synthesis. Each
leaf has its own execution receipt and the parent publishes the single Chat
notification.
When Work capacity is full, the conversation can commit an acknowledged Work
in `CREATE` with its original receipt and no execution attempt. Conversation
revalidates that receipt before asking Work for the first execution lease.
Work checks capacity atomically and an authorized cancellation can close a
queued Work before it makes a call.

## Claude Agent and effects

The embedded Claude Agent harness uses the same event and result contract.
Its native Anthropic traffic passes through the local gateway with a signed,
lease-scoped credential for a Work attempt or Deep submission. The gateway derives
the authorized agent, model, attribution and request budget from the stored origin.
Ordinary Chat rounds follow the internal inference path. The lifecycle follows
[embedded inference authority](0327-embedded-conversation-inference-origin.md) and
[Claude Deep continuity](0333-claude-deep-continuity.md).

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

## Qualification

Qualification starts with ordinary text conversations and embedded Claude Agent
on its supported origins. It expands per provider protocol and supported capability.
The Rust and Python backends replay the same synthetic inputs and upstream responses
in isolation. Compare request semantics, message ordering, terminal results, usage,
cost and errors. PostgreSQL cases cover access scopes, concurrent claims, replay,
lease loss and a restart at the effect boundary. The embedded Claude qualification
exercises the pinned CLI across the local gateway.

Each proof covers its tested route, provider capability and runtime. See the
[migration plan](../plans/migration-progressive-rust.md#inférence-agentique-native)
for qualification scope.
