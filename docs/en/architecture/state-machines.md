<p align="right"><a href="../../fr/architecture/state-machines.md">Français</a> · <strong>English</strong></p>

# Durable State Machines

This document makes states searchable, but the code constants and tests remain authoritative. Any matrix change must update this file in the same diff.

## Action authorizations

The `service_action_authorizations` journal has `pending`, `approved`, `denied`, `expired`,
`invalidated`, `executing`, `completed`, `failed`, and `outcome_unknown` states.

| Event | Source | Target |
|---|---|---|
| Committed preparation requiring agreement | absent | `pending` |
| Matching remembered runtime permission | absent | `approved`, then claim `executing` |
| Authorized human answer | `pending` | `approved` or `denied` |
| Loss of authority before effect | `pending` / `approved` | `invalidated` |
| Atomic claim after revalidation | `approved` | `executing` |
| Effect receipt | `executing` | `completed` / `failed` / `outcome_unknown` |
| Late authoritative remote evidence | `outcome_unknown` | `completed` / `failed`, without redispatch |

The first valid decision wins. Authorization requests remain open while their context is valid.
Historical expirations remain visible. Reconciled outcomes stay terminal. Waiting returns
`galaris.execution-result/v2` with `disposition=waiting_for_authorization` and exact request UUIDs.
UUIDs are serialized as JSON strings before JSONB result persistence; their identities survive
reloading.
The Task attempt ends in `WAITING_APPROVAL`, releases its lease and retains its checkpoint;
the Task returns to the resumable `DISPATCH` phase with an authorization pause reason.
When resumed execution returns an outcome without an authorization wait, old
`authorization_requests` are removed from current Task data; historical attempt states
and checkpoints retain the evidence of their wait.
Agreement remains recorded, but the runtime still sees its call as pending until an attempt
starts after the decision and its grant transfers to that active lease.
Orphan recovery ignores suspended Tasks. An independent human pause
still takes precedence on wake. Rounds and voice retain the same disposition.
See [0153](../../../project/decisions/0153-common-action-authorizations.md).

## LLM inferences

`LLMInference` owns the request and `LLMInferenceAttempt` each attempt. Operation states are
`prepared`, `queued`, `running`, `pausing`, `stopping`, `paused`, `stopped`, `completed`, `failed` and
`interrupted`. The attempt remains `running` while a pause or stop is requested.

| Event | Source | Target |
|---|---|---|
| Committed admission | absent | `queued` |
| Committed preparation | absent | `prepared`, no worker/provider |
| Explicit start | `prepared` | same `queued` attempt |
| Lease claim | `queued` | `running` |
| Result | `running` | `completed` or `failed` |
| Pause | `prepared` / `queued` / `running` | `paused` / `pausing`, then `paused` |
| Stop | `prepared` / `queued` / `running` / `pausing` | `stopped` / `stopping`, then `stopped` |
| Global deadline exhausted | `queued` / `running` | `failed`, partial journal preserved |
| Stop after suspension | `paused` or `interrupted` | `stopped`, previous result preserved |
| Worker shutdown or lease expiry | `running` | `interrupted`; pending pause/stop takes precedence |
| Explicit resume | `paused` or `interrupted` | new `queued` attempt |
| Explicit replay | any state | new `queued` inference, original unchanged |

Commands are idempotent by UUID. A requested stop cannot become a pause. Completed attempt
results are immutable; writes using a lost lease are rejected. Resuming submits the frozen
request again, without resuming remote computation. Each attempt streams committed messages
followed by exactly one terminal result. Unsubscribing does not stop autonomous execution.

Authority: `back/app/llm/contracts.py`, `inference_store.py` and `inference_execution.py`.
See [0097](../../../project/decisions/0097-durable-inference-lifecycle.md).

## Agent Harness

### Recovering a Deep submission with the Rust Harness

| Event | From | To |
|---|---|---|
| Approval required with a checkpoint bound to the call | `running` | `waiting_approval`, lease released |
| Approval or denial applied | `waiting_approval` | `queued`, same submission |
| Worker exits or lease expires with a checkpoint free of uncertain writes | `running` | `queued`, same position |
| Lease expires with an uncertain write | `running` | `interrupted` |
| Stop while awaiting approval | `waiting_approval` | `cancelled`, approval invalidated |

A response already recorded in Messenger takes precedence. Recovery checks the
submission identity and checkpoint before replaying the recorded streams.

### Provisioning

Persisted states of `AgentHarness.lifecycle_status`: `absent`, `provisioning`, `ready`,
`deprovisioning`, `error`. The absence of a row selects the internal harness.

| Event | Sources | Target |
|---|---|---|
| `SELECT_CONTAINERIZED_HARNESS` without an old runtime | internal | `absent` |
| `SELECT_CONTAINERIZED_HARNESS` with an old runtime | `absent`, `ready`, `error` | `deprovisioning`, then `absent` after cleanup |
| `SELECT_REMOTE_CONFIGURATION` | internal, `absent`, `ready`, `error` | `ready` after any required cleanup |
| `SELECT_INTERNAL` | `absent`, `ready`, `error` | `deprovisioning`, then assignment deletion |
| `RESTART` / `UPDATE` | `absent`, `ready`, `error` | `provisioning`, then `ready` or `error` |

A selection never provisions. Cleanup, restart, and update respond with
`202` and then run in the background. `restart` and `update` destructively recreate the single
stable container `<agent.code>-agent`; no non-terminal Task may overlap a transition.

## Tasks

A tree pause adds the `user` hold without clearing independent wait reasons.
An attempt that owns a lease receives a durable stop request. An active
`EXEC` returns to `DISPATCH` without releasing that lease. A resume received
before the stop is acknowledged does not withdraw the request or start a new
attempt. The old lease must first be settled.

A manual retry requires every task it reopens to have no outstanding lease.
For a delivery-only retry, the parent returns to a held `PLAN` and the child
to `DISPATCH` in the same commit. The child's existing receipt remains intact.

Phases: `CREATE`, `DISPATCH`, `EXEC`, `PLAN`, `SUCCESS`, `ERROR`. `PAUSE` is a
historical PostgreSQL value; current suspension uses `Task.paused` while preserving
the resume phase.

A required milestone blocked at the end of normal execution yields the `SUCCESS` phase and
the `BLOCKED` business outcome. An open durable wait preserves the resume phase. The business
outcome is exposed through `outcome`. See [0299](../../../project/decisions/0299-task-objective-blockers.md).

| Event | Sources | Target |
|---|---|---|
| `ROUTE_TO_EXECUTION` | CREATE, DISPATCH | DISPATCH |
| `ROUTE_TO_PLAN` | CREATE, DISPATCH, PLAN | PLAN |
| `START_EXECUTION` | DISPATCH | EXEC |
| `EXECUTION_SUCCEEDED` | EXEC | SUCCESS |
| `EXECUTION_FAILED` | EXEC | ERROR |
| `PLAN_SUCCEEDED` | PLAN | SUCCESS |
| `PLAN_FAILED` | PLAN | ERROR |
| `FAIL` | any active phase | ERROR |
| `INTERRUPT_EXECUTION` | EXEC | DISPATCH |
| `RECOVER_EXECUTION` | EXEC | DISPATCH |
| `RETRY` | ERROR | DISPATCH |
| `RETRY_PLAN` | ERROR | PLAN |
| `RETRY_BLOCKED` | SUCCESS with BLOCKED outcome | DISPATCH |
| `RETRY_BLOCKED_PLAN` | SUCCESS with BLOCKED outcome | PLAN |
| `RETRY_CLOSING_ACTION` | SUCCESS | DISPATCH |
| `RETRY_DELIVERY` | SUCCESS, ERROR | DISPATCH |
| `RETRY_ROUTING` | ERROR | CREATE |
| `REVISE` | DISPATCH | CREATE |
| `REASSESS_ORGANIZATION` | PLAN | CREATE |
| `CANCEL` | any active phase | ERROR |
| `FORCE_TERMINATE` | any active phase | ERROR |
| `ACTIVATE_PLAN_STEP` | PLAN, DISPATCH | DISPATCH |
| `RESUME_COLLABORATION` | suspended DISPATCH | DISPATCH |
| `COORDINATION_SUCCEEDED` | CREATE, inherited PAUSE, DISPATCH | SUCCESS |
| `COORDINATION_FAILED` | CREATE, inherited PAUSE, DISPATCH | ERROR |

Scheduler actions: `CREATE → dispatch`, `DISPATCH → execute`, `PLAN → advance_plan`.
A paused task retains its phase without being executed.

In the automatic queue, calendar Tasks and Goal-linked Tasks remain background work, behind
discussion-originated work. Their age and a messaging channel used for result delivery do not
make them interactive. Fairness promotion does not apply to these Tasks. They retain the
interactive capacity reservation; this queue ordering does not interrupt an ongoing execution.
Fast resumptions of this work return to the background queue. New calendar subtasks and
delegations inherit their trigger provenance; Goal descendants retain their Goal association.

A domain-owned input request suspends the existing Task for reason `input`, without a
technical child. At the end of the turn, `INTERRUPT_EXECUTION` keeps a `DISPATCH` resume point.
An answer received during `EXEC` is folded at finalization; an answer received later releases
only `input`. Independent user holds remain effective.
The marker retains the turn that asked the question. Reconciling that turn after network
loss does not complete the Task if a reply received since then has not been used yet:
a fresh `DISPATCH` turn handles the reply without sending the question again.

An organization question suspends in `PLAN`. Its answer retains the clarification and
applies `REASSESS_ORGANIZATION`; routing selects again with that answer. Another `clarify`
choice opens a new `PLAN` wait on the same Task only after earlier rounds were answered.
Replies to older interactions are ignored. An unanswered deadline or unavailable question
channel applies `FAIL`, ending the Task in `ERROR` without automatic retry, including when
the failure is recorded during `CREATE`.

Collections use existing phases: the group stays in `PLAN`, while discovery and item Tasks
follow `DISPATCH → EXEC → SUCCESS/ERROR`. Each new wave is persisted before activation.
Retrying a fully terminal plan applies `RETRY_PLAN` to failed groups and `RETRY` to failed
leaves, then activates only the cursor path. Successful items, frozen inventories and effect
journals are retained.

A trailing `run_after_failure=true` closing action may execute after failure without
resuming dependent work. Its parent stays in `PLAN`, retains the cause in
`plan.failure_task_id`, then ends in `ERROR`. Only a manual retry rearms an already
successful closing action through `RETRY_CLOSING_ACTION`: the new report reads current
state without reusing the completed run. Other successful outputs and evidence remain intact.

For an internal execution, the effect checkpoint follows `absent → started → completed`.
`completed` authorizes resumption and the return of the logged result without re-executing the tool.
In v4, an observed tool error gives `started → error_reported`, preserving a structured
result with a `rejected` or `unknown` outcome. The model receives that error and decides
whether to continue or stop; it does not terminate the run or consume schema-correction
retries. Resumption returns the recorded error without executing the call again.
Historical proven rejection before effects gives `started → failed`. Disconnection without
a recorded response gives `started → outcome_unknown` while dispatch remains uncertain.
After lease replacement, recovery resumes a tracked MCP call without a dispatch claim
under its original identity. It reuses an approval request already persisted even when
the checkpoint was interrupted before recording it. `ModelRetry` alone does not prove rejection. A console v2 receipt
allows `outcome_unknown → completed` through reconciliation on the same target. Without a receipt
or replay-safe policy the Task fails explicitly. Manual retry retains the journal, and replaced
or expired attempts cannot overwrite checkpoints.
A console receipt can also resolve `error_reported → completed`. See
[0103](../../../project/decisions/0103-tool-errors-return-to-agent.md).
If the current native contract explicitly corrects an earlier conservative classification to
`read` or `idempotent`, resumption reclassifies that effect, closes it as interrupted, and allows
the model to call the tool again. Unknown and non-idempotent tools never benefit from this fallback.
A Pydantic AI or asyncio cancellation additionally persists the run history with the status
`interrupted`. This history allows a partial response to continue and incomplete tool calls to be
closed. Resuming a non-idempotent effect requires independent evidence.

Attempt statuses: `CLAIMED`, `SUCCESS`, `ERROR`, `RETRY`, `CANCELLED`,
`WAITING_CHILDREN`.

An explicit deletion is authoritative in all phases. The service first applies
`FORCE_TERMINATE` to active Tasks in the eligible subtree, cancels their local action, closes any
`CLAIMED` attempt, invalidates the durable lease, and then performs logical child-before-parent
deletion. A late worker therefore cannot rewrite or resume a deleted Task.

An accepted conversational instruction before the first execution uses `REVISE` to return to
the dispatcher. With a compatible checkpoint, the Task resumes directly in `DISPATCH` once
the previous execution stops. The internal harness gives the agent the revised instruction
and a preview of recorded tool outcomes. The Task trace shows these calls after reopening by
reading the retained attempts. A Task suspended on coordination retains its phase and correlation
until fan-in. The states `QUEUED`, `RUNNING`, `WAITING`, `PAUSED`, and `TERMINAL` describe the
operational state in read views.

During active delegation, accepted amendments remain in `task_amendments` with a null `applied_at`,
without interrupting colleagues or changing the parent's revision or lease. The parent lock
serializes admission with fan-in. Once all contributions are available, instructions are applied
in admission order, in the same transaction as parent resumption and consumed-contribution markers.
Synthesis uses the revised objective and existing results without replaying effects. Human pauses
delay application; terminal states prevent it. An incompatible checkpoint retains the pending
instruction and suspension with a diagnostic. A materialized root plan remains unsupported.
The queue is limited to 100 instructions, each at most 8,000 characters.

A conversational amendment tolerates a newer technical revision only when the server-frozen
definition fingerprint for the requested revision still matches under the row lock. Changes
to objective, plan, overrides, scope or terminal state remain conflicts; without a known
fingerprint, revision checks stay strict. The amendment receipt preserves idempotency.
An unavailable amendment returns `CONFLICT` without an implicit new Task, including generic
live voice submission. Independent creation requires an explicit `CREATE_NEW` decision,
which remains available after a conflict. See the
September 19 addendum to decision 0029.
Amendability also checks checkpoint rebasing with the driver, both on inspection and under
the row lock before interruption. A lease or execution identity without a checkpoint, or an
incompatible checkpoint, makes amendment unavailable without changing the Task. Independent
outcomes within one document use `CREATE_NEW`; the new objective retains only its scope and
requires reading the current resource when execution starts. The existing per-agent external
runtime limit keeps the second Task queued.

`REPLACE` is a separate explicit decision. The stop and paused successor are persisted
together; `source_task_id` links the roots. Reconciliation requires lease release and stop
evidence for the captured execution. `requested`/`unknown` cannot release the successor,
and removing its pause cannot bypass the scheduler guard. Confirmation removes only the
replacement pause. A scope change or predecessor restart causes a conflict. Active children,
Goals and external waits remain outside this initial scope. The barrier checks the entire
descendant tree, remaining leases and Process-owned evidence registered at bootstrap: an
active Process or logical cancellation with `remote_may_continue` still blocks replacement,
even after soft deletion. Independent work and terminal Processes without uncertainty remain
available. See [0123](../../../project/decisions/0123-explicit-task-replacement.md).

Task and round heartbeats only renew a still-valid lease: an expired owner cannot regain
authority by sending a late heartbeat.

In a conversation, `task_cancel` reads the Task under a row lock after freshness and scope
checks. If it is already in `SUCCESS` or `ERROR`, it returns its state without another
transition or changes to its revision, result, or termination cause. An active Task keeps
the existing `CANCEL` command. This does not change the HTTP expected-revision contract
or prove that a worker still performing cleanup has physically stopped.

In conversation, `task_resume` chooses under a row lock after freshness and scope checks.
It releases a user pause, retries a settled failure or an eligible blocked Task, or returns
the current state. Automatic waits keep their own resumption conditions. The receipt reports
`resumed`, `retried`, or `unchanged`. HTTP commands use their existing transitions.

Authority: `back/app/task/models.py` and `back/app/task/workflow.py`.

## Text Conversations

A Messenger `Room` is ready when it has at least one incoming message without a consumed link.
Admission creates or enriches a `FROZEN` round; the scheduler claims it as `CLAIMED`, then its
recoverable lease moves to `RUNNING`. While a round is being processed for a room, no other round
for that room is claimed. A heartbeat renews the lease with its owner token throughout
execution; loss of that token cancels the local flow before any concurrent recovery.

| Round state | Transition |
|---|---|
| external receipt without contact permission | `PAUSED` for reply authorization; messages visible in activity monitoring |
| `PAUSED` for contact authorization | manager consent → `FROZEN`; denial → `CANCELLED`, without a reply |
| `PAUSED` for contact authorization | another message from this person → same wait; Resume/Reply/Restart cannot bypass consent |
| `CLAIMED` | turn construction → `RUNNING` |
| `FROZEN`, `CLAIMED`, `RUNNING`, `WAITING_APPROVAL` | human Pause, after the running tool → `PAUSED` |
| `PAUSED` | Resume, safe checkpoint and no pending successor → `FROZEN` |
| `PAUSED` or Pause pending | new input → `SUPERSEDED`, unconsumed inputs carried into the `FROZEN` successor |
| active or `PAUSED` | Stop, after the running tool → `CANCELLED`, no answer delivered |
| `CANCELLED` | Restart → new linked `FROZEN` round; old round remains terminal |
| active or `PAUSED` | Reply now → `FROZEN` with tools disabled, then a normal attempt |
| `RUNNING` without new input | response delivered → `SUCCEEDED` |
| `RUNNING` with new input, without effect | final guard → `SUPERSEDED` |
| `RUNNING` with new input, after effect | response deleted → `SUCCEEDED` |
| active, interrupted worker, safe recovery | graceful stop → `FROZEN`; expired lease → new `CLAIMED` attempt |
| uncertain effect or exhausted failure budget | degraded resolution → `ERROR_RESOLVED` |

Human commands persist `control_action` and target the observed attempt number. Preparation
polling and model hooks observe them between effects; the effect guard rejects any new action
after the command. The lease remains owned until the checkpoint is saved. Human pause and stop
finish attempts as `USER_PAUSED` and `USER_STOPPED`, without consuming the failure budget.
Restart copies only a safe checkpoint into a new round, preserving acquired tool results.
Reply now bypasses dispatch and removes tools, tool search and skill capabilities from the run.
The HTTP commands require `CHAT_SEND` and access to the native room; they do not control voice
or background work.

A worker stop finishes its attempt as `INTERRUPTED` and does not consume the budget of two
actual execution errors. Attempt numbers remain monotonic. During shutdown, preparation and
model calls stop; an already running tool has twenty seconds to finish and persist its receipt.
Encrypted history allows continuation without repeating confirmed effects. Expired leases
after abrupt stops follow the same rule. Corrupt checkpoints and unacknowledged non-idempotent
effects block replay.

Final responses enter delivery `SENDING` before transport. Recovery links an already journaled
Messenger receipt and finishes as `SUCCEEDED`, without resending. With no receipt, delivery
becomes `UNKNOWN` and requires reconciliation; no automatic fallback is sent. Notification
recovery does not take the lease of an active round.
See [0178](../../../project/decisions/0178-conversation-worker-recovery.md).

`SUPERSEDED` does not consume its input links: the next round re-aggregates the same messages
with the new ones. After an effect, the current round's links are consumed and the new message
remains available to its successor. Terminal statuses are
`SUCCEEDED`, `SUPERSEDED`, `ERROR_RESOLVED`, and `CANCELLED`.

Chat accepts an HTTP projection only for the selection and viewer that requested it,
and only if no newer projection has already been accepted. The same guard covers errors:
an old access denial cannot clear another conversation, while a current denial still
purges protected content. A failed newer request does not itself invalidate a useful older
response. Purging or changing the viewer invalidates pending reads. Stream gaps rearm
recovery when received during an HTTP request; a new selection does not wait for a blocked
request belonging to an older selection.

While generating a text response, an admission or control commit wakes the room’s
harness. It checks the current lease and any `FROZEN` successor or pending command in a
short session without marking an effect. A check every two seconds covers commits
from another worker. The signal cancels inference
through the Pydantic AI token; hooks between inference and tools prevent a newly stale
call from starting. An already started tool finishes before interruption. The final guard
preserves the transitions above and the partial trace, marked `interrupted_by_new_input`,
without publishing the draft as a durable answer. Administrative cancellation, lease loss
and audio retain their own paths.
If the successor has disappeared at completion, an interrupted round without effects returns
to `FROZEN` with unconsumed inputs; after effects, it closes without publishing the draft.

Each failed attempt may enrich the round's partial `ExecutionResult`. At the
`ERROR_RESOLVED` transition, the delivery state of the fallback response is carried by the
round and its text is derived from its language; the
`LLMCall`s from the attempts remain separately queryable.

Round and Process notifications use `PENDING → SENDING → DELIVERED`. Terminal
results of Tasks launched by a conversation use on their link
`IDLE → SENDING → DELIVERED`, or `IDLE → SKIPPED` when their terminal result already carries
proof of a successful Messenger delivery. The worker claims the notification only after the
Task lease is released and a final durable attempt is in `SUCCESS` or `ERROR`; a
cancellation and an error that is still retryable therefore produce no message. A distinct
progress message does not mask the terminal result. A transport exception after dispatch or
expiration of a `SENDING` lease produces `UNKNOWN`, never a blind retry. The Task attempt
number rearms a new notification after a subsequent human retry. The fallback state is carried
by the round, and that of a Task or Process result by its link; there is no separate
Conversation outbox anymore. Task links predating this contract retain a zero notified-attempt
counter and trigger no retroactive message.

An authorized operator can resolve `UNKNOWN → DELIVERED` or `UNKNOWN → SKIPPED` from the round
detail, including Task/Process links. This command records evidence per attempt, rejects active
leases and stale or conflicting decisions, and replays neither a send nor a Task/Process
transition. Repeating the same decision with the same evidence is idempotent.

Authority: `back/app/conversation/models.py`, `service.py`, and `scheduler.py`.

## Mail Sending

Each `mail_send`, `mail_reply`, or `mail_forward` call has a durable row identified by
`(connection_id, idempotency_key)`. The final MIME content is persisted before entering a state
that authorizes sending.

| Event | Source | Target |
|---|---|---|
| claim without human approval | absent | `claimed` |
| claim with human approval | absent | `pending_approval` |
| approval by the responsible USER | `pending_approval` | `submitting` |
| rejection by the responsible USER | `pending_approval` | `rejected` |
| SMTP submission | `claimed` | `submitting` |
| SMTP acceptance | `submitting` | `sent` |
| definitive SMTP rejection | `submitting` | `error` |
| unknown network issue | `submitting` | `uncertain` |
| Message-ID found in Sent | `submitting`, `uncertain` | `sent` |
| Message-ID not proven | `submitting`, `uncertain` | `uncertain` |

`sent`, `rejected`, and `error` are terminal. `uncertain` remains a safety state: a replay
never starts SMTP again; it only attempts IMAP reconciliation. Two concurrent approvals are
serialized by a row lock; once the first enters `submitting`, the second can no longer approve
the mail.

Authority: `back/bridge/mail/models.py` and `service.py`.

## Voice Conversations

A call session uses `ACTIVE`, followed by exactly one terminal state among `COMPLETED`,
`CANCELLED`, and `ERROR`. Each call has its own session, but multiple successive sessions
may reference the same Messenger room to continue a single multimodal conversation.

A turn uses `RUNNING`, followed by exactly one terminal state:

| Event | Source | Target | Effect on pending objective |
|---|---|---|---|
| complete response | RUNNING | COMPLETED | consumed |
| user barge-in | RUNNING | INTERRUPTED | retained for the successor |
| technical failure | RUNNING | FAILED | retained for the successor |

Terminal transitions are idempotent. At the start of a turn, its
`effective_objective` immediately becomes the durable pending objective; a subsequent interruption
therefore cannot lose any user fragment. A successor references the previous turn through
`source_turn_id`, which in turn points back through `resolved_by_turn_id`.

Authority: `back/app/voice/models.py` and `conversation_service.py`.



### Administrative force hangup / Raccrochage forcé administratif

`POST /api/voice/conversations/turns/{id}/force-hangup` requires `VOICE_HISTORY_CONTROL` and the agent management scope. It retains canonical messages, rounds, tasks and process runs. With session-before-round locking, all active audio rounds (`FROZEN`, `CLAIMED`, `RUNNING`, `WAITING_APPROVAL`) become `INTERRUPTED`; leases, encrypted checkpoints and pending authorizations are revoked. An ACTIVE session becomes CANCELLED; an already terminal session keeps its status and timestamps but its orphan rounds are retired. Commit precedes bounded local cancellation. The durable session fence stops classic/realtime owners on other workers; `audio_stopped` (and its legacy alias `local_audio_stopped`) acknowledges owners across workers through PostgreSQL advisory locks held until transport cleanup completes. Transport teardown errors prevent acknowledgment. Repeating the action is safe. This does not undo effects dispatched before revocation.

### Deferred audio round deletion

Deletion first durably fences the session and round, then stores a request in `voice_turn_deletions`. Active cleanup or a transport error retains the round and returns an explicit pending response (HTTP 202). A periodic job retries requests every two seconds, including after restart, without relying on the original worker’s in-memory registry. `GET /api/voice/conversations/turns/{id}/deletion` exposes status and the last error; the UI follows the request through completion. Canonical deletion preserves related business records according to conversation deletion rules.

The schema adds the request table and `voice_sessions.teardown_error`: run the DbAdmin workflow (`make sync-db` in development, `make update` during deployment) before activation. Automated qualification covers non-cooperative owners, a PostgreSQL lock held by a separate connection, processing resumed without a local registry, and teardown failures. It does not replace an end-to-end test with two audio processes and an actual restart.


## Objectives

| Object | States |
|---|---|
| Goal | `ACTIVE`, `PAUSED`, `COMPLETED`, `ERROR` |
| GoalCycle | `RUNNING`, `JUDGING`, `DECIDED`, `ERROR` |
| Verdict | `CONTINUE`, `STOP` |

Monitoring exclusively uses the Agent profile's **Decision** model for one closed
`CONTINUE`/`STOP` choice, with at most one call and no text fallback. It generates no tracking
synthesis, progress commentary or review Task. `STOP` requires evidence that all original
criteria are satisfied; a blocker, unknown method or success claim is insufficient. Goal
and tracking revisions invalidate stale decisions. Human pauses remain authoritative.
Without a decision model, monitoring is disabled: the cycle records `CONTINUE` and ordinary
Tasks continue on schedule. A provider failure retains its diagnostic and cost and also
records `CONTINUE` without stopping the Goal. The complete Task result becomes context for
the next cycle without another model rewriting it. Authorized users and tools can still
edit the tracking Document.
The worker gradually resumes former `BLOCKED` and `REVIEW_UNAVAILABLE` pauses, preserving
`MANUAL` and `REFERRER_NO_RESPONSE`. DbAdmin removes the cycle reference and obsolete control
metadata. The corresponding Tasks remain ordinary Tasks: cleanup does not delete, cancel
or wait for them, and their content, state and costs remain intact. See
[decision 0296](../../../project/decisions/0296-decision-only-goal-monitoring.md).

A cycle creates an ordinary Task, waits for its terminal state, moves to judgment, and then
persists a verdict. `CONTINUE` schedules the next time-based cycle when a frequency exists; `STOP`
closes the objective. A pause prevents the creation of new cycles without erasing history.

A Goal with a configured process admits its cycle and run in one transaction under the
agent's identity. The cycle stays `RUNNING` until the run finishes, then becomes `DECIDED`
with `CONTINUE` (or `STOP` if the Goal was completed manually). A delay-based Goal measures
its next delay from the run's finish time. A failed admission sets the Goal to `ERROR`
and preserves the configured process.

A reply to a failed cycle's question remains attached to its Messenger interaction. The
worker supplies it to the next eligible cycle of the same Goal, which can start before
the next scheduled date. Admission respects pauses, operating windows, and cycle
exclusivity. If recovery fails, the next scheduled or manually requested cycle receives
the answer without an immediate retry loop. Reminders from the failed cycle can no
longer pause the Goal. The thread receives an acknowledgement and the observed outcome
of the cycle that uses the answer when the transport is available.

The system-assigned self-learning Goal uses a fixed-date recurrence that defaults to weekly.
A terminal Task produces a locked `CONTINUE` verdict without model judgement. Each cycle reviews
one interval of the cadence in force at its passage. Provisioning preserves the identity and pause
state of any existing self-learning Goal.

Each Goal chooses exactly one automatic trigger: delay after work, fixed-date recurrence
or a parent Goal cycle. Fixed cadence retains versioned planning segments and durable
passages, uniquely associated with their cycles and Tasks. Edits replace only the future;
elapsed passages and running cycles keep their planned time. Future passages are calculated
on reads and materialized when due by the Goal worker. Expired passages are retained as
skipped without a Task; cycles never overlap. Agenda creates no ordinary actions for these
passages. See [decision 0283](../../../project/decisions/0283-goal-agenda-passages.md).

The delay-based mode requires a
frequency and may use the default global window or add a Goal-specific weekly restriction. The
relational mode designates a single parent Goal, with neither its own frequency nor window.
Each completed parent cycle idempotently deposits a durable trigger for each of its
direct children. The runner consumes it to create a `RELATIONAL` cycle carrying the source
cycle's identifier; cascading to subsequent levels occurs only once their own cycle
is completed. Relationships are acyclic, and the tree API exposes descendants to the interface as well as the parent and child count in a Goal's details. A manual command remains possible
in all three modes and does not constitute another configuration mode.

A global weekly schedule bounds
new cycles and reruns for all Goals. Each Goal may add an individual weekly restriction,
without ever reactivating a slot closed globally. A manual cycle request is persisted until its
Task is created and bypasses global and individual time restrictions. Pausing the **Goals** or
**Self-learning** group blocks new cycles for that group, including manual requests.
The persisted deadline retains the minimum delay after work finishes. Read projections
announce the first instant compatible with both windows, in the application timezone,
without moving that deadline or consuming the pending cycle. A closure, schedule change,
or restart therefore preserves its eligibility. The next automatic instant requires overlapping
windows and an unpaused group.
If “Run a cycle now” first needs to recover a failed evaluation, the manual request remains
pending: `CONTINUE` allows a new Task to start without waiting for the schedule, while `STOP`
cancels the request. “Retry tracking” only retries the evaluation. Both commands preserve the
previous Task and its result.
Force-closing a Task ignores the expected revision, makes its attempt terminal, and releases
its lease in an initial commit. Cycle cleanup, notifications, and the terminal lifecycle then
run in separate transactions with a five-second wait per followup; failures are logged without
failing the committed stop. A repeated command retries cleanup of a cycle still open.
That cleanup applies `CONTINUE`, without assigning progress to it. The Goal
remains paused if it was paused voluntarily; otherwise its tracking is rescheduled for the next
cycle.
An explicit resumption of `COMPLETED` retains documents, costs, and historical cycles, clears
`completed_at`, returns the Goal to `ACTIVE`, and makes a new cycle immediately eligible according
to the pause, global schedule, and individual restriction.

Authority: `back/app/goal/models.py`, `goal_service.py`, and `runner.py`.

## Dream

| Receipt state | Transition |
|---|---|
| absent | topic claim → `running` |
| `running` | successful application → `success` |
| `running` | recoverable error or preemption → `retry` |
| `running` | error with budget exhausted → `error` |
| `retry` | new claim → `running` |
| `running` with expired lease | reconciliation → `retry` or `error` |
| `success` | terminal, except for explicit resumption of a missing derived projection |

For `topic.classify_message` and `topic.classify_task`, a reuse decision is
applied directly. A creation proposal follows the checkpointed policy: `forbid`
terminates without assignment, `auto` creates and then assigns, and `propose` persists a Messenger
`PENDING` interaction before the Dream receipt becomes `success`. The authorized response moves
the interaction through `PROCESSING`, applies at most one creation or reuse, and then makes it
`RESOLVED`; a rejection resolves it without `topic_id`. An application error leaves `PROCESSING` for
idempotent resumption after its lease expires.

If an already successful direct assignment (`reuse` or `create/auto`) disappears from the topic, the
scheduler may claim the `success` receipt again, reset its attempt counter to zero, and
reapply its checkpoint without a new LLM call. The `pending` count includes only this
resumption or a topic that still has no receipt; `error` receipts, successes without direct
assignment, and human approvals are not presented as claimable work.
During a database synchronization, the DbAdmin reconciler restores still-active targets in one
pass; the scheduler retains single-item resumption for checkpoints that cannot be resolved by
this direct projection.

A Task created by a conversational round directly receives the Topic and contact persisted
by the round in the creation transaction. Creating a child Task likewise copies the scope of
its parent or source Task. If classification of a message or Voice turn finishes after the Task
is created, that same classification pass propagates its scope to derived items still without a Topic;
no separate Dream inheritance mechanism is executed. Automatic memory extraction
still waits for a non-null `topic_id`: before that, it creates neither a receipt, nor a reminder, nor
an LLM call. This dependency is carried by the predicates of the Task, text-round, and Voice-turn
extractors, not by the scheduler's rotation order. Conversational sources additionally require the
exact contact that seals their memories; an ambiguous voice identity intentionally remains blocked.

Link maintenance has no Dream state machine. A durable `link_reconcile` job converges
directly from current provenances, projections, and vectors. Targeted jobs follow successful Dream
operations; a daily global job is admitted and executed only when no Task or Voice conversation is
active. Deferral due to foreground load returns the job to `pending` without consuming its attempt
budget.

Voice preemption makes the receipt immediately available without consuming its failure budget. The
prepared output may exist as early as `running` and remains reusable during resumption.
The scheduler executes only one operation per pass and rotates the priority mechanism to
prevent starvation. `DREAM_POLL_SECONDS` starts after that operation finishes before another
can start; the operation duration therefore never consumes this pause.

Authority: `back/app/dream/models.py`, `service.py`, and `scheduler.py`.

## Media generations and Lab operations

These operations retain state in their own domain; they create no business process definition
or run. Duration or recovery requirements do not change that ownership.

| Durable object | Owning domain | Read and control |
|---|---|---|
| Media generation | `app.multimedia` | `multimedia_get_run`; final files must be written before success. |
| Dataset generation, expected-output proposal or Lab analysis | `app.lab` | `lab_operation_get` and `lab_operation_cancel`. |

Their snapshots accept `queued`, `running`, `waiting`, `cancelling`, `success`, `error`,
`cancelled` and `unknown`. `success`, `error` and `cancelled` are terminal: late observations
cannot replace their results. Ambiguous media submissions are not repeated; interrupted
delivery requires checking the destination. A media callback alone proves no result:
the provider is queried using server credentials. Lab cancellation is a durable request
without a guarantee of stopping an already submitted call. Media generation does not
advertise remote cancellation without provider confirmation.

Authority: `back/app/multimedia/generation_contracts.py`, `generation_store.py`,
`generation_execution.py` and `back/app/lab/operation_contracts.py`, `operation_store.py`,
`operation_execution.py`.

## Processes

Before native v2 run admission, Conversation may retain an input dossier:

| Event | Source | Target |
|---|---|---|
| Missing inputs or launch consent | absent / `collecting` / `ready` | `collecting` |
| Every input supplied or defaulted, launch requested | absent / `collecting` | `ready` |
| Human cancellation | `collecting` / `ready` | `cancelled` |
| Admitted launch and recorded conversation link | `ready` | `launched` |

Unrelated messages leave the dossier unchanged. Scope includes the participant; revisions
and freshness guards reject stale results. `cancelled` and `launched` do not reopen collection.
Retries recover the same invocation; a new human message may request a fresh execution.
Requested execution records a `waiting` run without activities or a start job. Authorized
completion moves the same run to `queued` and creates its single job; only input preparation
permits this `waiting → queued` transition. Refresh and debugger controls cannot bypass
collection; cancellation requires no engine call. Authority:
`back/app/conversation/process_inputs.py`, `back/app/process/input_preparation.py` and decision 0270.

Native v2 normalizes inputs before activity intent.
MCP/REST effects are prepared as `tool_ready`/`rest_ready`, claimed as `claiming`, then
marked `started` immediately before dispatch, fenced against cancellation and stale workers.
Each job owns an independent DB session; slow calls do not hold graph progression for
other branches. A pre-dispatch claim can be recovered; a `started` effect without a receipt
is never automatically resent. Validated output is retained before
integration: an acquired external response goes through `returned` before `completed`,
without resending the call after interruption. Acquiring a result and integrating it are
separate steps; a run receipt makes integration idempotent. Contract failures prevent
integration and successor admission. Before advancing, the engine reloads the occurrence
context under the run lock. This includes any Task receipt submitted after batch selection.
Multi-predecessor activities wait for all arrivals
of the same invocation. Code phases retain invocation keys and observations in their
occurrence: `queued`/`running` wait, and `success` is usable only with `stopped=true`.
A Python capability moves from `broker_ready` to `started` before dispatch. An acquired
MCP reply is persisted as `broker_settling` before its Task completes or suspends.
Recovery finishes only the Task and then publishes `broker_returned` or
`broker_authorization`. Results without a context Task move directly to `broker_returned`.
Cancellation also waits for physical stop; late output cannot reopen a terminal.
The Monty adapter closes its isolated worker before confirming stop. Only this pure
computation may repeat after a lost result; external effects are never replayed.
A configured IF follows exactly one True/False output after validating its boolean.
Human mode reuses `human_waiting` and Messenger choices, without an AI waiting Task or
integrating the boolean into run data.
A return to the test admits a new IF occurrence as `ready`, or as `waiting` with a
persisted deadline when a pause is configured. At the deadline, it becomes `ready`
and follows the ordinary admission controls before evaluating the test.
For FOREACH, the gateway occurrence stays `waiting` while its current item is processed.
When the last active descendant of that pass finishes, the gateway becomes `ready`.
After the array is exhausted, the gateway moves to `success` and admits the Done branch once.
A parallel completion condition is evaluated when the final descendant of an
instance finishes. At the threshold, the parent records the scopes to stop and
marks remaining descendants as `cancelling` in the same transaction that
completes the instance. Workers reject new admissions in those scopes. Once
Tasks, runners and child processes confirm their stop, the descendants become
`cancelled` and the parent activates the outgoing flow once. Recovery restores
the same scopes.
A Terminate End Event enters `waiting` and moves active occurrences in its
scope to `cancelling` in the same transaction. After their stops are confirmed,
it moves them to `cancelled` and finishes in `success`. At the root the run
ends. In an embedded subprocess, the engine delivers scope completion to the
parent activity. Recovery reuses the scope recorded on the event.
An Error End records the first compatible handler's scope and stops its
descendants before delivering the token to the boundary. The interrupted
activity becomes `error` and the boundary path starts in the same transaction.
With no handler the run ends in `error` after its activities stop. A call
retains the code in its attempt receipt to recover propagation.
For an event subprocess handler, the end occurrence records the handler and
the interrupted scope. After shutdown is confirmed, the engine completes the
interruption and admits the Error Start in the same transaction. The run
stays active until the handler completes.
A Timer Start arms a deadline in the transaction that opens its scope.
At the deadline, the engine removes the subscription and admits the handler
under the same lock. Interrupting mode fences the affected activities and
waits for shutdown confirmation before running the body. A non-interrupting
cycle records its next deadline in the transaction that creates the handler.
Once the main flow finishes, admitted handlers can complete and later
deadlines no longer start activities.
A boundary timer belongs to an activity occurrence. Interrupting mode
marks the activity and its descendants `cancelling` and waits for their
shutdown before the timer's outgoing path. In non-interrupting mode, the
end of the activity's work removes remaining deadlines and persists the
normal continuation until admitted boundary paths complete.
A parallel gateway queues arrivals by incoming flow and scope occurrence.
When a group is complete, it consumes the oldest arrival on each flow and
makes the firing executable in the same transaction. Excess arrivals stay
queued. The resulting flow retains the dependencies on all joined boundary
branches' attached activities.
An inclusive merge uses the current marking of its scope. It waits for a
token that can reach empty inputs only. When that token leaves the relevant
paths or reaches the gateway, the engine re-evaluates the merge, including
after recovery.
Within a BPMN scope, each arrival at an activity admits a separate occurrence.
A returning sequence flow uses the same transition as other flows. A Timer
on that path owns its deadline, and the engine resumes the same occurrence
after a restart.
Within AI processing, the `task` submode retains the agent Task; `llm` marks the attempt
`llm_waiting` and observes durable inference. Only a successful validated answer completes
the attempt. Failure or interruption selects no branch. Process cancellation waits for
inference to stop; engine recovery reuses an acquired answer without calling again.

Terminal states: `success`, `error`, `cancelled`.

An intermediate wait freezes its deadline or correlation in `waiting`. A gateway arms
its waits together and keeps only the first result. An accepted event and its deduplication
receipt are persisted under the run lock. A manual pause keeps successors in `ready`
until the run resumes.

For internal processes, the first uncaught execution error stops admissions and requests cancellation
of active tasks and child runs. The run goes through `cancelling` to `error` after confirmed
stops, preserving `error_code` and data. Cancelling a network harness that is waiting for MCP
approval revokes its context and pending approval. The Process waits for that run to stop.
A REST request rejected locally before sending fails
the REST activity. For a Python REST capability, the broker stores and delivers a rejection
receipt. An uncertain external effect returns
`effect_outcome_unknown` and remains stopping until reconciliation. For an admitted
Python broker call, the diagnostic stays visible if the runner stops before the call
receipt is recorded. Once a late receipt for the original call and all stops are
confirmed, the run can become terminal. The diagnostic remains in its history and
the tracker clears the active reconciliation blocker. A confirmed error recognized by an
error boundary can start its branch while the source occurrence remains in `error`.
A retry requires an explicit action.
For an approved local file creation, the Services journal receipt can close the
context Task while stopping. The sandbox must still confirm its own stop.
A queued run without an external identity remains under the start worker's control.
Reading it cannot move it to `unknown`.

Waiting-task finalization is separate from run status: `await_resolved_at` remains null until
the child Task is closed and its parent resumed. Callbacks, refresh and periodic reconciliation
can replay this step. Runs in `cancelling` remain eligible for polling.

| Current state | Allowed targets |
|---|---|
| `queued` | running, waiting, success, error, cancelled |
| `running` | waiting, success, error, cancelling, cancelled, unknown |
| `waiting` | running, success, error, cancelling, cancelled, unknown |
| `unknown` | running, waiting, success, error, cancelling, cancelled |
| `cancelling` | cancelled, success, error |
| `success` | none |
| `error` | none |
| `cancelled` | none |

A transition to the same state is idempotent. Every attempt, accepted or rejected, may
be logged as an event. `started_at` is set upon the first entry into `running` or
`waiting`; `finished_at` upon entry into a terminal state.

Authority: `TERMINAL_STATUSES` and `TRANSITIONS` in
`back/app/process/process_service.py`.

A native `human_task` creates a `human_waiting` attempt and a `waiting` occurrence.
Only a valid reply by its assigned user moves the attempt to `completed`; the next engine
pass marks the occurrence `success` and continues the flow. An identical reply replays the
receipt; a different reply after completion conflicts. Another user, an inactive user, or
a cancelling/terminal Run cannot admit a new receipt. Cancellation closes the Run without
admitting an AI Task for the human activity. These guarantees are exercised by
`test_human_activity_waits_for_assignee_and_replays_one_receipt`.

## AI Lab Evaluations

A Lab evaluation run follows `queued → running`, then exactly one terminal state among
`completed`, `partial`, `failed`, and `cancelled`. A cancellation request is durable; a run in
the queue is cancelled immediately, while a run already in progress completes the current
isolated call before stopping.

Each run freezes the cases, candidate LLM, judge and rubric version before starting.
The Lab selects candidate and judge separately. Without an explicit `judge_llm_id`,
the API uses the **Lab** usage of the current profile. A case result constitutes a single durable
checkpoint for the run/case pair.
The registry covers Dispatcher, Planner, topic classification, memory extraction,
learning, and objective tracking. Each mechanism declares the
native format of its input and output (`text` or `json`), its production system prompt, and
its output schema. Dispatcher workers and generic mechanisms have disjoint claims. They process
only one case per pass and have a recoverable lease, without creating or transitioning a Task and
without triggering a tool or message.

Planner benchmarks have an editable copy of the decomposition system prompt, initialized
from the production Param. The run freezes the exact value before any execution, as with
memory extraction.

The `memory_extraction` benchmark is specialized: each case contains a classified source and its
own corpus of existing memories. It classifies this local corpus and then directly evaluates
`CREATE|LINK|IGNORE`, without reading or modifying production memory. Its prompt belongs to the
dataset and its exact value is frozen in the run.

For mechanisms other than Dispatcher, `score_percent` is semantic relevance weighted
by a rubric specific to the mechanism. The expected output is a non-normative reference example:
another correct answer loses no points for its wording, order, or strategy. Structural similarity
to this reference remains a separate diagnostic and does not contribute to the main
percentage. A failure that the judge qualifies as invalidating caps relevance at
50%, so that it is not diluted by good secondary subscores.

`completed` means that all cases received an actionable result and judgment; `partial`
means that at least one candidate case failed or that its semantic judgment is unavailable. An error by
the judge alone preserves the candidate output and similarity diagnostic, but leaves its relevance
score at null (`null`) instead of substituting a misleading percentage. A candidate error is worth
0% and remains explicitly distinguished from an incorrect answer.

Authority: `back/app/lab/models.py`, `dispatcher_evaluation_service.py`,
`mechanism_registry.py`, `mechanism_rubrics.py`, and `mechanism_evaluation_service.py`.

## AI Failure Patterns

Each failed LLM or tool call adds an immutable occurrence. Its aggregate pattern follows the
review cycle below; this status never modifies historical occurrences.

| Event | Source | Target |
|---|---|---|
| first occurrence | absent | `new` |
| human analysis | `new`, `regression` | `triaged` |
| fix decided | `new`, `triaged`, `regression` | `fix_planned` |
| fix verified | `triaged`, `fix_planned`, `regression` | `resolved` |
| decision not to act | any state | `ignored` |
| new occurrence | `resolved` | `regression` |
| new occurrence | other state | state unchanged |

A terminal success of the same run marks its earlier occurrences as recovered without
deleting them or resolving their pattern. For text conversations, the scheduler applies this
mark only after durable `SUCCEEDED`, for that round alone. Approval waits, interruption,
supersession, lease loss, cancellation, failure and uncertain delivery do not suffice.
Reopening `resolved → regression` is atomic with
the addition of the occurrence. The other transitions are administrative review decisions and
may be corrected manually.

Authority: `back/app/incident/models.py` and `service.py`.
