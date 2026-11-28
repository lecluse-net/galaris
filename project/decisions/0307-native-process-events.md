# 0307 — Durable events in native Processes

Status: accepted.

Process runs can wait for deadlines and externally observed events between activities.
The typed executable profile supports timer and correlated message catch events,
exclusive event-based gateways, and attached interrupting error events. BPMN export uses
the corresponding model elements.

The occurrence stores armed waits, absolute deadlines and the winning receipt. Event
acceptance and deduplication use the existing run lock and journal. A producer addresses
the run, event name and correlation value explicitly. A producer handling mail, files,
or other events can use the same Process contract. Its own routing and delivery policy
belong to the producer.

For BPMN collaborations, a Message throw records a delivery per
outgoing Message Flow in `process_message_dispatches` in the same transaction as
its occurrence completes. The route comes from the frozen BPMN document. The
delivery worker matches the collaboration and both process and event identities
against the receiver’s frozen document. The matching wait must have the same
qualified Message and correlation. Current definition ownership, launcher agent,
and requesting user must match. Ambiguous or absent waits leave the delivery
pending for retry. The worker accepts the signal under the receiving run lock and
records delivery in the same transaction, using the dispatch UUID as the signal ID.
When several pools reference the same Process, the run can freeze its participant
as the namespace, Collaboration identifier and Participant identifier in
`launch_snapshot.bpmn_participant`. Admission validates that the participant
represents the selected Process. A pool-addressed Message starts the selected
participant or resumes a run of that participant. Retries and invocation
deduplication retain the selection. The selection determines routing and grants
no additional access to the Process.
Direct associations on Send and Receive Tasks and Message events use BPMN Properties and an
ItemDefinition shared with their Message. The dispatch saves the typed value
while waiting for delivery. The receiving element publishes the value through
the run-data integration contract in its completion transaction.
A Message End Event consumes each arriving token after staging the dispatch.
The remaining tokens in the scope continue to run.
A Multiple End Event binds data inputs in definition order. Results that share
a Message Flow receive independent delivery receipts. If they use different
Operations or mix a declared Operation with an absent one, the receiving
endpoint must identify which case applies to that flow. The worker validates
all Message Flows and correlations before staging any of the token's dispatches.
Completion and its dispatches commit together.
A Multiple End Event can combine Message and Signal results. A single
transaction stages both forms of delivery. If a Signal wakes a handler in
the emitting scope, the end waits for settlement and stores a marker on the
occurrence so resumption does not republish the results.
Escalation results use the same local handler resolution and caller
acknowledgment as other Escalation events. The engine records Message flows,
Signal deliveries, and Escalation routing in one transaction. A distinct
Escalation receipt for each result allows the end to wait for its caller
without recording the results again.
A Multiple Intermediate Throw Event uses the same durable publication and
per-result routing. The event resumes its outgoing sequence flows after any
required compensation and escalation acknowledgments. An interrupting
escalation activates the scope handler and closes the normal path.
A Link result directs this continuation to the matching catch in the same
scope. Its definition and references use the same Link rules as a single
Link dispatch.
An Error paired with Message or Signal results stores typed detail in the same
transaction as their emissions. The existing Error interruption and Call
Activity paths use this persisted detail when activating a handler or reporting
an unhandled Error. Resumption continues that interruption without emitting the
other results again.
Terminate has no data port. On a Multiple End Event with Messages or Signals,
the worker stages the deliveries before fencing the interrupted scope. It
stores the emission marker with the interruption and resumes the existing
physical-stop protocol after restart. Terminating an embedded scope leaves its
parent eligible to continue.
Cancel has no data port and requires a Transaction with an interrupting
Cancel boundary. A Multiple End Event can stage Message or Signal deliveries
before entering the existing cancellation protocol. The stop and compensation
receipts govern resumption before the boundary branch can start.
When Terminate accompanies Cancel or Error, the same interruption stops the
activities covered by both results. Cancel retains transaction compensation
and its boundary. Error retains its matching handler or propagates the fault
and its payload.
Compensation results have no data port. They resolve the same target scope
as standalone Compensation and stage their handler receipts with Message
and Signal emissions. Synchronous requests retain their pending handler IDs
on the end occurrence so resumption can finish without repeating any result.
When a Multiple End Event combines Compensation and an Escalation that may
interrupt a scope, the engine persists the Escalation payload and waits for
the newly admitted compensations before dispatching it. Propagation to a
caller uses the same sequence because the caller can interrupt the child.
Non-interrupting local handling can proceed while compensation runs.
When the same event also ends work with Error, Cancel, or Terminate, the
engine persists its explicit compensation requests, fences the interrupted
scope, and waits for physical stops before scheduling handlers. The
schedule combines the explicit targets with the targets of the interruption
and admits an activity occurrence once, in dependency order. The compensations
run before the interrupting branch or normal parent continuation is released.
The dispatch freezes the sending and receiving Operation references and
rechecks them against the receiving model.
One top-level Multiple Start Event can listen to alternative Message
and Signal definitions. Admission selects the matching definition
and freezes the received event. An ordered output port for each Message
or Signal can write its payload into a process property. The engine
integrates that output when consuming the start token.
When the destination is a top-level Message Start, an instantiating Receive
Task, or a Message branch of an instantiating Event-Based Gateway,
the worker selects
one active receiving definition with the same owner and matching BPMN route.
It uses the existing Process admission checks with the sending launcher and
requester. The receiving run, its start job, and the dispatch acknowledgement
share a transaction. The new run freezes its selected entry and signal. The
instantiating Receive Task consumes that signal through the normal wait receipt.
An exclusive Event-Based Gateway consumes the start receipt as its winning
event and forwards it to the corresponding catch event or Receive Task.
In parallel mode, the first Message opens one run for the definition, gateway,
launcher, requester and correlation. An advisory lock serializes admission
of that group. The other branches retain correlated waits, and deliveries
match the frozen receiving model.
Message Starts in one Conversation group by the recipient pool. A
pool-boundary Message Flow uses the declared Message from the flow or
from the sender. If the pool declares several non-instantiating receivers
of that Message, the frozen route stores the possible endpoints. Delivery
identifies a single active wait and rechecks it under the receiving run
lock. If at least one of several matching endpoints can start the process,
the direct incoming flows identify which participants can trigger each
endpoint. An automatic start requires a single matching endpoint after
checking the sending participant.
A declared sending operation also restricts the receiver to the same
qualified BPMN operation. The route freezes this operation with the Message
and delivery requires a compatible receiving revision.
Starts in two pools stay in separate runs even when they share the same
Process and correlation key.
Retries copy the accepted root-branch Messages into the new launch snapshot.
The latest definition must still accept those Messages. Replayed receipts
carry the previous run identity and leave the original dispatch records intact.
Message event subprocesses register one wait per active scope. Receiving a
matching Message creates the handler occurrence and durable receipt under the
run lock. In interrupting mode, the same transaction fences other activities
in that scope. The handler uses the existing scope cancellation path.
A Message boundary shares the same subscription mechanism with an activity
occurrence as its anchor. An interrupt fences that activity and its descendants.
Non-interrupting Message handlers use independent tokens in the BPMN profile.
The activity completion transaction removes its waiting subscriptions.

Qualified BPMN Signal emissions record deliveries to the subscribed occurrences
in the same completion transaction. Delivery survives a restart and settles
once under the receiving run lock. A wait that arms after the emission does not
join that broadcast. A pending delivery recorded before a competing Timer
holds the gateway’s Timer path until the delivery settles.
Boundary Signals and event subprocess Signal Starts use the same durable
scope subscriptions as Messages. Each matching subscription receives its own
delivery. A pending scoped delivery fences a natural exit from its scope until
delivery settles. Interrupting handlers reuse scope cancellation.
Top-level Signal Starts publish one durable delivery per matching entry in
eligible definitions. Admission rechecks the live owner and entry. The new
run, start job and delivery receipt commit together. A retry carries the frozen
trigger and selects the matching entry in the current revision.
Signal data shares the direct event association model used for Message data.
The occurrence transaction records the typed payload on its deliveries. A
bound receiver checks the type before admission and writes the value in its
completion transaction.

A top-level Parallel Multiple Start collects one receipt per trigger before
admitting an instance. Pending groups are keyed by definition revision, Start
Event, and launch identity. Each arrival joins the oldest group that can
accept that trigger and has compatible Message correlation values. A
transaction-scoped lock serializes groups for the same entry and launcher.
Admission of the last trigger removes the group and commits the run and its
start job in the same transaction. The run retains the receipts in definition
order and applies the typed payloads within a single Start Event occurrence.
Revising or archiving the definition clears pending receipts.

Multiple event subprocess starts subscribe within each active scope.
Alternative starts admit the handler for each eligible trigger, subject to
interruption. Parallel Multiple starts retain one queue per trigger and
consume one receipt from each only once all are present. Partial receipts
commit under the same run lock as delivery and data writes. Interrupting
handlers fence their scope on admission. Scope exit or interruption clears
unconsumed receipts. A Message received while the group is incomplete
acknowledges the subscription anchor and marks the start as pending.

Multiple intermediate catches record their pending triggers on a token.
An alternative receipt latches a winning branch. A Parallel Multiple receipt
removes its subscription and stays with the token until the last trigger.
A non-instantiating Event-Based Gateway owns the pending subscriptions of
its targets. A partial group leaves the other branches eligible. A winning
branch transfers its complete receipt to the target catch, where its data
associations run once. Timer arbitration distinguishes elapsed partial
triggers from deadlines that can win the branch.

A combined boundary uses the activity occurrence as its subscription anchor.
It shares receipt aggregation with event subprocesses. The interrupting
boundary fences the anchor and its descendants only when its set is complete.
The non-interrupting boundary opens a separate BPMN token and keeps receiving
while the activity is active. Completion discards that occurrence's partial
sets, independently of other occurrences of the same activity.

A None Intermediate Event completes on arrival. A throwing Link schedules
the matching catch in the same scope as part of the completion transaction.
Link transitions participate in topology and convergence while the stored
Sequence Flows remain those defined in BPMN. The catch is eligible only as a
Link destination.

An error boundary may handle a qualified, confirmed activity failure. Unknown operation
outcomes keep the existing reconciliation path. A caught failure keeps its occurrence
and effect receipt in the execution history.
