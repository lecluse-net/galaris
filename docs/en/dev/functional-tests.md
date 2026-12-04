<p align="right"><a href="../../fr/dev/functional-tests.md">Français</a> · <strong>English</strong></p>

# Functional guarantees catalogue

`app/document/tests/test_mindmap.py` covers structural interchange, library import,
revision export under the document ACL and atomic MCP branch commands.
`front/browser-tests/mindmap.spec.mjs` exercises keyboard branch creation,
reopening the saved document and the export request. A chart edited in a node survives
reopening and appears in print and in the shared PDF snapshot.
`e2e/specs/mindmap.spec.mjs` connects real import, editing, reopening and FreeMind
download in the assembled application.

`document-resources.spec.mjs` protects mode availability by type, the distinction between
preview and reader, and reopening an image with its appearance and caption.
`document-print.spec.mjs` covers static rendering and a specialized BPMN command.
The assembled `e2e/specs/mindmap.spec.mjs` journey exercises Text ↔ Mind map references
and the fallback on a cycle. The editorial codec validates persisted attributes and
retains attachments used by a saved alternate presentation.

Recovery scenarios in `front/browser-tests/preferences.spec.mjs` and
`request-lifecycle.spec.mjs` check operation-specific read errors, retry and preservation
of a Service form reopened during a save. Pinia interactions run in real Vue with its
development proxies. The central `front/core/util/sessionStore.test.mjs` also protects
proxy identity and response ordering; store tests cover mutations and session changes.
`task-panel.spec.mjs` preserves Task details across a message-boundary change and closes
them when the conversation changes. `llm-calls.spec.mjs` exercises shared resource details;
`agents.spec.mjs` covers retry and clearing revealed MCP tokens when changing agents.
The frontend baseline enforces acyclic module dependencies and no private cross-module
imports. These guarantees do not replace assembled-application E2E tests.

The service catalog and self-contained YAML are covered by
`app/services/tests/test_service_catalog.py`: SVG/PNG/GIF icons, legacy YAML, secret-free
presets, compatibility and atomic refresh with offline fallback.
`app/services/tests/test_naming_migration.py` checks identities, connections, secrets and
permissions as well as Atlas convergence, interruption and recovery.
`front/browser-tests/service-catalog.spec.mjs` covers copying, retry after failed saves,
parameter retention and permissions. For YAML imports it verifies the preview,
replacement confirmation, retry with the same file and isolation from a late response
after reopening.
`e2e/specs/services.spec.mjs` checks creation, reload and a YAML round trip that preserves
the icon and connection in the assembled application. Mandatory-service scenarios forbid
Edit/Delete actions while allowing diagnostics and permission inspection.
The same component suite checks that the MCP diagnostic uses the unsaved configuration,
can be retried after an error, and ignores results from a closed dialog. Candidate
preparation keeps the selected agent and discards a reference generated for obsolete
temporary parameters.

Connection diagnostics and scoped permissions are covered by
`app/services/tests/test_connection_diagnostics.py` and the HTTP scope scenario in
`app/connection/tests/test_connections.py`: saved secrets, preserved inactive state,
independent sources, sanitized errors and out-of-scope denials. Browser scenarios in
`front/browser-tests/connection-actions.spec.mjs` and `connections-loading.spec.mjs`
cover testing, failure/retry, late responses, decision privileges, saving, reopening
and connection isolation using the shared Permissions table.
The scoped read preserves these guarantees with 0 or 500 unrelated, large Services
without materializing their configurations; an unknown connection triggers no MCP
discovery, and reopening exposes the current label.

`make tests-document-formats` groups documentary guarantees and browser workflows.
`app/document/tests/test_formats.py` covers contribution registration, exact-evidence
qualification, the common Text/Data/synthetic lifecycle, owned asset copies, imports,
binary retention and recovery without a plugin. `front/browser-tests/document-formats.spec.mjs`
covers contributed editing, inert fallback, source downloads and catalogue retry;
existing suites retain preview, printing and PDF export guarantees. See the
[format contract](document-formats.md) for declarations versus qualification.

`app/document/tests/test_sample_drawing.py` reads historical pixels, compares versions
and regions, and checks access denials. `chat-document-workspace.spec.mjs` verifies that
Chat submits the revision loaded in history. `app/plugin/tests/test_plugins.py` covers
Process worker restart recovery, durable revocation, catalogue attestations and
preserved Connections after protocol removal. `plugin-release-lifecycle.spec.mjs`
checks that the editor and its revisions survive Python and JavaScript loading failures.

`app/services/tests/test_action_authorizations.py` exercises the mounted Sample MCP
over Streamable HTTP, form retrieval, filtering and refusal when the tool is no longer
enabled. `app/chat/tests/test_attachment_http.py` verifies that history restores the
initial table without a network call and that filtering stays bound to its room.
`chat-document-workspace.spec.mjs` checks that the filtered table is saved as editable
HTML, restored on reopening and included in the PDF export request.

`app/calendar/tests/test_contacts.py` protects optional event references to the agent's private
Contacts: MCP creation/updates, explicit removal, preservation across edits and remote refreshes,
history, merge/forget lifecycle, recurrence splitting and due-Task context without expanded
rights. The creation journey in `front/browser-tests/calendar.spec.mjs` also preserves the
selected contact after a save failure.

`app/calendar/tests/test_dbadmin.py` checks that the Rust dataset fills missing tool
settings without overwriting existing denials or approval requirements. The native
startup test checks that they are created after the Calendar Service on a blank database.

`app/calendar/tests/test_context.py` protects bounded automatic agenda context and access to
personal agenda functions from Tasks and conversations, with live function permissions.
The conversation projection exposes only `calendar_list` and `calendar_events`. The tests
also check revocation on an already mounted MCP server and calendar writes in Tasks.

`app/calendar/tests/test_providers.py` exercises Google Calendar and Microsoft Graph on
a synthetic HTTP boundary: discovery/read-only access, DB round trips, creation retries
after lost replies, ETags, incomplete-response preservation, all-day dates and recurrence
exceptions across daylight-saving changes. `test_mcp_oauth.py` also covers calendar consent
for Google/Microsoft/CalDAV, refresh-token rotation and independent MCP grants.
`mcp-oauth.spec.mjs` exercises both authorizations together, error recovery and targeted
disconnects with real components.

`app/goal/tests/test_calendar.py` covers passage identity, exact Task association, future-only
planning edits, interruption recovery, lateness, pause/resume and timezone boundaries.
`goals.spec.mjs` checks fixed recurrence save/reopen. `calendar.spec.mjs` checks projected
then cycle-linked passages, Goal/Task links and absence of competing Agenda actions on mobile
and desktop, in light and dark themes. HTTP checks separately enforce privileges and Agent scope.

`front/browser-tests/calendar.spec.mjs` exercises the full Agenda workspace: creation and
reopening, timezones, all-day dates, recurrence, moves, drafts retained on conflicts or failures,
Task actions and access, settings, CalDAV conflicts and late responses.
Calendar menus cover right click, button, keyboard, reference copying, visibility and synchronization.
`app/calendar/tests/test_resources.py` protects stable references, search, previews without
thumbnails and agent isolation; resource attachments retain the Calendar privilege check.
`e2e/specs/calendar.spec.mjs` checks the main journey with the real backend, persisted events
and launches, and the Create action in the assembled shell. `app/calendar/tests/test_native.py`
also protects per-occurrence state aggregation and idempotent action saves after a lost
response. Existing authorization tests cover privileges, connections and batch limits.

`app/services/tests/test_protocols.py` covers Mail/Calendar protocols on provider Services,
connection and secret isolation, explicit selection and idempotent migration of the former
Services while preserving identities and calendars. `system-services.spec.mjs` exercises creation,
inline Mail/CalDAV settings and parameter references, failure recovery, reopening and independent protocol
disabling through real components. The HTTP journey in `test_capabilities.py` verifies atomic
Service/settings writes and privilege denials.

`app/calendar/tests/test_service.py` runs the actual CalDAV adapter against a stateful synthetic
HTTP boundary: standard parameters, discovery, differential reads/multiget, conditional writes,
lost acknowledgements, token expiry, conflicts, malformed responses and remote permissions.
Independent PostgreSQL sessions verify leases and configuration fencing. Failures preserve
the replica, cursor and secret-free durable diagnostics.
Synchronization scenarios protect the shared connection interval (2 h by default),
old short deadlines, pending writes and failure/interruption recovery without early polling.
HTTP checks cover whole-hour validation, persistence and authorization.
`connections-loading.spec.mjs` exercises the standard connection parameter, reopening and
the absence of calendar reads. The former connection diagnostic listing calendars and Tasks
is retired; links and histories remain covered on the Agenda page in `calendar.spec.mjs`,
including live attempts, retained history and reopening after failures on mobile and desktop.
Discovery from the DAV root follows the account and its calendar home, ignoring delegation
group homes regardless of response order. The same scenario protects writes and discovery
after a DAV redirect.
The synthetic provider uses private IPv4 through the actual transport resolver.
`test_transport.py` verifies HTTPS reads over public/private IPv4/IPv6, DNS pinning,
redirects and credential isolation. Special-purpose addresses remain rejected, including
IPv4-mapped addresses and mixed DNS answers.
`test_native.py` covers local CRUD, history, revisions, exceptions/rule splitting, independence
of browsing and actions, lost admissions, Task outcomes and idempotent relaunches.
`test_ical.py` covers cancellations, exclusive dates and daylight-saving timezone behavior.
`test_volume.py` loads 10,000 and 100,000 synthetic events, verifies complete windows above
1,000 occurrences and rejects source parsing during warm reads.
`test_source_domain_boundaries.py` protects HTTP reads/mutations/conflicts by privilege and scope.
Former expectations of live provider reads, full native-feed rewrites and retired-setting
compatibility are removed: the contract is local, with no historical data to migrate.
Qualification against an actual Nextcloud server remains separate.

`app/services/tests/test_capabilities.py` verifies one protocol per capability, consistency
with configurations, custom identifiers retained across edits and exports/imports, and
Rust backfill recovery through Atlas after malformed historical settings, with explicit
choices preserved and no writes on replay. `app/connection/tests/test_mcp_oauth.py` verifies
that the Rust migration restores OAuth without contacting the provider, changing encrypted
grants, or overriding an explicit Bearer choice.
`app/services/tests/test_protocols.py` verifies Atlas recovery of the Rust Mail and
Calendar migration, including connection identities, encrypted parameters, customized
settings, policies and history. A protocol configuration saved before retry is preserved.
`app/services/tests/test_file_indexing.py` verifies Rust Service parameter
reconciliation, preserving forced values and secret references, recovering
after invalid configuration and preserving a concurrent edit.
`app/services/tests/test_builtin_merge.py` verifies Rust tool policy and history
transfer. Conflicting policies or open authorizations roll it back, new
connections for archived agents stay inactive, and unrelated resource policies
remain in place.
The Audio, Image and Search scenario also covers a composite cascading
foreign key absent from the ORM, retry after explicit removal of that
reference, and preservation of each agent's independent access.
The Administration and Voice scenario covers delegation, activation and
auto-answer conflicts, rebound authorizations and archived accounts.
`core/dbadmin/tests/test_fresh_schema.py` checks that Service merges and renames
run before the assistant proposal at Rust startup.
`app/agent/tests/test_native_default_agent.py` covers retry from DbAdmin and
signup after the proposal transaction rolls back, without granting private document access.
`system-services.spec.mjs` also covers the selector and **+**
button, duplicate prevention, catalogue failure recovery and reopening a plugin catalogue entry.

`app/agent/tests/test_operating_instructions.py` checks editing, disabling and resetting the
common Task/text/voice guide, preservation of executor-specific additions and frozen Lab
prompts. `app/lab/tests/test_operating_benchmark.py` checks real reference contracts, detection
of missing effects, equivalent clock notation and clustered repetitions/translations with
infrastructure failures excluded. `test_reference_corpus.py` covers authenticated import and
persistence. The [paired campaign](lab-reference-corpus.md)
uses real models with simulated tools; its scores do not prove business effects.
Conversation-boundary cases require a Task attempt when means are unknown and protect
prohibitions, human choices, Process priority and direct reads. Mutations remove a required
call or add a forbidden Task to verify the oracles. The benchmark can reuse complete prompts
from a prior freeze, rejecting different models, effort, inputs, tools, fixtures or oracles.
Composition tests cover unique policy injection and shared capability context for text,
turn-based voice and realtime voice. None of these judgments is added to the runtime.
`test_executor_outcomes.py` also reproduces raw argument equality rejecting defaults bound
by the framework. Earlier references supplied arguments explicitly; new cases exercise
omission and genuinely different values.

`app/goal/tests/test_autonomous_goal.py` exercises continuation without reviews or automatic
pauses, unchanged tracking, retained Task results, stale decisions, leases, human pauses and
obsolete pause recovery with PostgreSQL. `test_review_retirement.py` uses PostgreSQL and real
Atlas to prove reference removal, idempotent metadata cleanup, rollback and preservation of
every Task and its state. Review cancellation tests are retired because Goals no longer control
those Tasks. The unused generative Goal schema and its specific tests are removed; editable
tracking and the generic JSON adapter retain their coverage.
`test_decision_monitoring.py` requires one native
choice without text inference or fallback. `test_goal_runner.py` retains cost, scheduling and
recovery coverage; a monitoring failure preserves its diagnostic without blocking the Goal.
Mandatory reviews, generated synthesis and blocker pauses are intentionally retired by
decision 0296. `test_supervision_benchmark.py` measures seven current-contract lifecycle scenarios
with a scripted model boundary; synthetic prices do not measure monetary savings.
In the development backend, `python -m scripts.qualify_goal_autonomy --output /tmp/goal-trial.json
--max-cost 1` runs six synthetic cases against the configured native decision model, with no
tracking generation or text fallback. Expected decisions
stay outside the prompt; `--prompt-file` permits an earlier reference. Reports retain fingerprints,
decisions, cost and duration; failures or exceeded budgets return nonzero. This qualifies real
judgement, not complete autonomous problem solving with tools.

`app/conversation/tests/test_process_input_provenance.py` checks separation of audit data
from AI context: rejected implicit ORM loads, absence from ordinary responses and identical
prompts even with a large stored audit. Corrections/history remain atomic and duplicate-free;
HTTP permissions, revoked access and PDF/image lineage use real synthetic resources. The
performance journey retains two auxiliary model calls; journaling adds five SQL reads to
the reference scenario (99 → 104). This does not qualify real provider latency.

`app/conversation/tests/test_process_outputs.py` covers typed and historical output delivery:
preserved summaries, named values, deduplicated nested files, access denials and timeouts
without losing other results or resending the notification. The
`app/chat/tests/test_attachment_http.py` journey uses real resources to verify the Process
reply, reopening, attachment cards, downloads and denial of a private file.
`chat-internal-attachments.spec.mjs` verifies that the reply's values and file/document
cards remain visible together on mobile and desktop.

`app/conversation/tests/test_direct_process_inputs.py` covers structured contributions,
HTTP permissions, stale revisions, real uploads, progress despite a vanished file, confirming
an unchanged value after a validation issue, agent reuse and one launch without AI
extraction. `native-processes.spec.mjs` exercises entry, upload, draft retention during a
concurrent revision change and releasing the same run on mobile/desktop.
`app/file_share/tests/test_operation_memos.py` checks actual conversion reuse, content/parameter
keys, live access, expiry, search refresh and the 200-receipt per-agent cap.

In development, `python -m scripts.qualify_process_inputs --output /tmp/trial.json` inside
the backend container performs at most eight calls with the configured conversation model
(`--llm-id` selects another candidate). Cases are entirely synthetic and expectations stay
out of the prompt: beneficiary versus requester, missing facts, cancellation, unrelated input,
ambiguous date, multiple launches, absent consent and conflicting sources. Reports retain
results, cost, duration and prompt/corpus digests; failures return a nonzero exit code.
The trial creates no business run and qualifies input assessment, not the entire controller
journey or every model. Do not run it as part of the automated suite.

`app/conversation/tests/test_process_input_reliability.py` and
`app/process/tests/test_input_preparation_contract.py` cover boundary values and coercion
denials, concurrent updates without lost fields, interrupted lock waits, unavailable defaults,
nested nulls and receipt replay after source deletion. New contributions, withdrawn consent
and changed scope cannot reuse an old permission. Values added after assessment retain
their final parameter-scope check. Resource evidence uses exact authorized references;
assistant questions are not evidence.
`test_process_input_performance.py` measures a complete journey with a real DB and synthetic
provider: one request, two reads, added values, start and replay. It bounds SQL reads and
auxiliary model calls. Resources shared by 1, 10, 50 and 200 fields require one metadata
lookup per batch; the next call rechecks access. These measurements do not qualify real
provider latency.

Goal store tests cover deferred cycle loading, non-overlapping event batches, error recovery,
late responses, closing and jumping directly to the last remaining page. `goals.spec.mjs`
exercises real components on mobile and desktop: opening/reopening, errors and retries,
permissions, and retaining a draft and its revision during concurrent updates. Captures
include light and dark themes. Runner tests compare SQL reads for 1 and 25 Goals assigned
to a busy agent, while retaining the locked check before cycle creation and the journey for
another available agent. Tracking remains in the cycle prompt without an additional read
to reconstruct the original demand. The deferred migration scenario expects DbAdmin's
existing blocking exit code and still verifies recovery without losing content, rights or filing.

`app/conversation/tests/test_process_inputs.py` exercises native v2 input collection before
business execution: a waiting run continues across messages and starts with the same identity,
without activities or a start job before completion, and its input wait is visible to the agent.
Other guarantees include known values, false/zero/defaults, attachments and
birth dates, explicitly confirmed null, invalid formats/dates, participant isolation,
cancellation and unrelated messages. Scenarios also cover stale AI results, provider failure,
pronoun relaunches using actual history and replay without duplicate execution. Only the
external model provider is replaced; persistence, constraints and Process admission are real.
Run inspection scenarios cover variable cards, absent/null values and file preview/download.
Previous variable-table and global JSON assertions are retired; value preservation and technical
activity inspection remain covered. Backend tests verify inherited access and revocation for
variable previews using real synthetic files.

The `app/process/tests` suites verify the single process variable registry, BPMN persistence,
independent run values, frozen contracts after definition edits and partial updates without
reapplying defaults. They cover typing, human replies, loops, child processes, conflicts,
receipts and access denials. The `native-processes.spec.mjs` journey checks registry saving,
invalid drafts and ordering, plus absent, null, scalar and nested values in run inspection.
`test_wait_events.py` verifies importing and exporting a BPMN Message wait,
QName persistence, and rejection of a same-named reference or an unauthorized
caller. Chromium checks the inspector, rejection of the wrong signal ID, and
resumption with the matching message.
`test_bpmn_message_dispatch.py` checks durable emission, late receivers, message
correlation, and isolation by collaboration and owner. Chromium launches both
participants and verifies resumption without a manual signal, with intermediate
events and with Send and Receive Tasks. Backend tests also cover the race
between receipt and a timer, and emission once per task instance.
`test_bpmn_message_data.py` checks association XML round-trips, incompatible
types, durable payload recovery, and publication to the receiving variable.
Chromium displays that variable and verifies the final value after automatic delivery.
Structured payload cases cover preserving qualified types on export, nested
objects, collections, and rejection of incompatible elements. Chromium also
checks delivery of a nested object.
Transformation tests cover a constant, combining properties, waiting for a
missing source, and writing a result of a different type. Chromium verifies
order number extraction.
Assignment tests cover execution order, targeted updates within objects and
arrays, ambiguous targets, and resumption. Chromium verifies that an imported
assignment writes the order number from the received message.
The BPMN correlation scenario checks both fields of a composite key, deferral
of ambiguous delivery, and resumption after one receiver's data changes.
An invalid extraction on one flow prevents queueing every flow of that send.
The structured case reads a nested field and distinguishes messages with two
different qualified XSD types.
`test_bpmn_message_start.py` covers Message Start selection, coexistence with a
manual start, missing or ambiguous destinations, and rollback on admission
failure. Chromium verifies rejection of a manual launch and creation of one
receiver run after sending the message.
The correlated scenario starts two orders via a Message event, a Receive
Task, or an exclusive Event-Based Gateway. It checks replay of the first
message on compatible revisions, rejection of an incompatible revision, and
routing out-of-order replies that add a key to the conversation.
Several Starts in an explicit Conversation join the same queued or waiting run,
including concurrent deliveries. The scenario checks replay of accepted Starts
and isolation for different keys and Starts outside that Conversation.
The same scenarios cover flows to a pool, mixed flow endpoints, and
two pools sharing a process definition. They check Message inference
from the sender, concurrency, pool isolation, and replay in the
original pool. Chromium verifies that two Starts open in a single run
when both flows address that pool.
Scenarios with two pools sharing a process check automatic start in the addressed
pool, participant retention on retry, and rejection of an invalid selection.
Chromium starts two waiting runs through the API and checks that only the
addressed pool resumes.
`test_bpmn_message_dispatch.py` also covers several possible receivers of the
same Message in a pool. Delivery waits until a single intermediate or boundary
event is active. The message stays pending if several receivers are active in
one run or in two runs. Chromium checks that a flow addressed to the pool wakes
its sole active Receive Task.
`test_bpmn_message_start.py` checks how a flow addressed to a pool selects a
start when two participants use the same Message. A direct flow to the other
entry identifies its sender, including a pool without a modeled process.
Chromium verifies import and execution of the selected start path.
The same suite checks two operations for one Message and sender, start by an
event or a Receive Task, qualified operations from imports, and reference
preservation after graph edits. A changed operation in the receiver's model
makes the delivery incompatible. Chromium verifies that only the branch for
the sent operation starts.
`test_bpmn_receive_start.py` checks the BPMN `instantiate` attribute, coexistence
with a manual start, saving the graph, and consumption of the first Message.
Chromium checks rejection of a manual launch and automatic execution with the received value.
`test_bpmn_event_gateway_start.py` covers XML round-trips for an instantiating
Event-Based Gateway, rejection of invalid connections, and independent
execution of the selected branch for each Message. Chromium checks the
displayed gateway and its execution path.
The parallel case checks concurrent admission, isolation between correlation
values, and branch resumption after recreating the engine. With BPMN keys it
covers keys specific to each branch, contradictory shared values, and replay of
the correlation rules. Chromium verifies
that both correlated Messages reach one run.
Retry scenarios cover partial delivery, replay of accepted Messages,
incompatible revisions, and access control. Chromium retries a run cancelled
after receiving both Messages.
`test_bpmn_message_subprocess.py` covers delivery to a nested scope,
interrupting handling, and repeated non-interrupting starts. Chromium edits
the Message Start mode and verifies interruption and the received value.
`test_bpmn_message_boundary.py` covers the XML attachment, interruption
limited to the attached activity, independent normal flow, and closing the
wait after activity completion. Chromium saves the mode and checks the
boundary path and received value.
`test_bpmn_message_events.py` checks Message Start and End XML associations,
reference preservation after graph edits, and delivery for each arriving token.
Chromium checks the bound variables in the inspector and verifies typed
delivery from a Message End to a Message Start.
Multiple and Parallel Multiple event subprocess cases in
`test_bpmn_message_subprocess.py` cover three trigger families, received data,
resuming partial groups, and an interruption limited to the scope after the
last trigger. Chromium imports the diagram, sends two Messages, and checks
the pending receipt and single subprocess activation.
`test_bpmn_multiple_catch.py` covers three trigger families in normal flow
and after an Event-Based Gateway. It checks payloads, resumption, and a competing branch winning while
the aggregate is incomplete. Chromium imports the diagram and sends two
Messages to verify that one path continues after the second delivery.
Intermediate throw cases in `test_bpmn_message_events.py` and
`test_bpmn_compensation.py` verify associations, operations on the same
Message, rollback of all emissions on error, resumption, and continuation
after Message, Signal, Escalation, or Compensation. An interrupting
Escalation prevents the normal continuation. Chromium opens the diagram and
checks both receiving runs and continuation of the sender.
Cases combining emissions and a Link verify one continuation per occurrence,
qualified references in a multifile revision, and local renaming that keeps
the other results.
`test_bpmn_multiple_boundary.py` covers all three triggers, received data,
interrupting and non-interrupting modes, activity completion, and receipt
isolation across two concurrent occurrences. Chromium changes the
interruption mode, reopens the diagram, and checks cancellation after the
second Message.
The Multiple Start Event checks inline and referenced definitions. Message
and Signal deliveries start separate runs after resumption and write to
the property associated with each trigger. Chromium opens the receiving
diagram and checks both triggers at the same Start Event.
The Multiple End test covers port and result order, shared definitions,
XML editing, and one emission per Message and token. A failed flow leaves
no dispatches for the token. Chromium renders the end in the process editor and
checks both receiving runs.
A Multiple End Event with a Message and a Signal checks both payloads, an
event subprocess in the emitting scope, a separate process started by the
Signal, and suppression of both emissions when Message routing fails.
Results sharing a Message check operation references after XML edits, correct
payload delivery, rejection of an ambiguous pool, and receiver revision checks.
Tests also cover repeated results with the same or absent Operation and a mix
of exact and absent Operations, with independent deliveries after resumption.
Chromium covers a Message plus a Signal, two operations sharing one Message,
and two results that reach the same receiving start.
The Multiple End Event with an Escalation checks typed data, interrupting and
non-interrupting local handlers, resumption without a second emission, and
acknowledgment by a caller. Invalid Message routing also prevents Escalation.
Chromium verifies the Message recipient and the Escalation handler.
The Multiple End Event with an Error checks inline and shared declarations,
typed detail in the local handler or caller receipt, the unhandled case, and
no effects when Message routing fails. Chromium checks that the handler and
the Message recipient each complete once.
The Multiple End Event with Terminate checks inline and shared declarations,
the Message port, termination at the root or within a subprocess, and a single
dispatch after resuming an interruption. An invalid Message Flow prevents
termination. Chromium checks the Message and Signal recipients and the
interruption of a parallel Timer branch.
The Multiple End Event with Cancel checks the Message payload, inline and
shared Cancel definitions, and rejection outside a transaction with a Cancel
boundary. Resumption preserves one emission, and the engine waits for
compensation before opening the Cancel branch. Chromium checks the Message
and Signal recipients and the order of compensation and cancellation.
The Multiple End Event with Compensation checks inline and shared
definitions, rejection of an out-of-scope activity, synchronous and
asynchronous requests, and absence of duplicate delivery or compensation
after resumption. Chromium checks both recipients and parent continuation
after the compensation handler.
End Events combining Compensation and Escalation check both XML definitions,
non-interrupting local handling, and resumption before an interrupting
Escalation or propagation to the caller. Chromium checks compensation before
subprocess interruption and both recipients.
End Events combining Compensation with Error, Cancel, or Terminate check
stopping active work, resumption during compensation, and deduplication when
both an explicit request and Cancel target the same activity. Chromium also
checks that a parent can continue after nested Terminate and compensation.
End Events combining Terminate with Cancel or Error check XML round trips and
stopping active work. After resumption, either the transaction takes the
Cancel boundary once after compensation or the handler receives the Error and
its payload. Chromium covers both interruptions and the associated deliveries.
`test_bpmn_signal_events.py` covers XML references, durable broadcast to
multiple active waits, namespace and owner isolation, late waiters and racing
a Timer. It also checks stopping or continuing an activity and a scope, and
emission from the final End Event. Chromium checks automatic resumption across
runs and persistent interruption settings for a boundary and a Signal Start.
Top-level Signal Start tests cover admission per subscription, removal by a
definition edit, retry, and admission failure without a partial run. Chromium
checks saving the start and automatic execution.
`test_bpmn_signal_data.py` verifies direct associations, preserving type and
value on pending deliveries, and rejection of incompatible types. The Signal
Start Chromium journey checks the bound variable and transfers boolean `false`.
The Signal authoring journey selects an unreferenced imported declaration,
creates a second declaration and reuses it on an instantiating gateway branch.
After reopening, one emission launches one run through the expected branch.
`test_bpmn_event_gateway_start.py` also covers mixed Message, Signal and Timer
branches, simultaneous Signal matches, payload compatibility, and retry.
Chromium connects a Timer branch and observes separate runs for Signal and Timer.
`test_bpmn_link_events.py` verifies None and Link XML round-trips, scoped Link
references, multiple throws targeting one catch, and inclusive convergence
through a Link after restart. Chromium edits and reopens the imported graph,
then verifies the execution crosses both Link events. Model validation
rejects reversed connections, missing names, duplicate catches, and
references to a different level. A persistence test verifies that an
incompatible imported definition leaves the revision and its dependencies
intact. Another persistence test runs a pair whose definitions share an
identifier in different namespaces after validating, editing, and saving
the graph. It covers rejection of a stale revision, an actor without access,
and a deletion that would leave a dangling dependency. Chromium validates,
saves, reopens, and runs a Link pair that references an imported file.
The Call Activity journey verifies that each incoming flow retains its chosen child entry through saving and execution.
`test_bpmn_terminate.py` verifies inline and referenced BPMN definitions,
termination on the first token, recovery while stopping a task, and isolation
of the affected subprocess or instance. The Chromium journey saves the event
and verifies that a parallel timer is stopped.
`test_bpmn_error_end.py` verifies BPMN error references, exact-code priority,
propagation through nested subprocesses and calls, stopping before delivery to
the boundary, and the uncaught failure code. The Chromium journey saves an
Error End and verifies the boundary path executed by the process.
`test_bpmn_event_subprocess.py` verifies interrupting Error Start XML,
precedence over a boundary, recovery while stopping a task, outward
propagation of a new error, and the current instance's context. Chromium
journeys cover saving, reopening, and triggering the event subprocess.
`test_bpmn_event_timer.py` verifies Timer Start XML, recovery of its
deadline, concurrent execution, confirmed shutdown, scope closure and
independent deadlines per instance. It also covers anchored ISO intervals,
calendar months, import without Galaris extensions, overdue occurrences
after recovery, and the end of
admission when the main flow finishes. Chromium verifies saving and running
interrupting and recurring timers.
XPath tests cover all three timer forms, invalid results, typed variables,
and recovery of the armed deadline.
`test_bpmn_timer_boundary.py` covers boundary XML and BPMN DI, cycle
recovery, waiting for admitted branches, and convergence with the normal
flow. It also verifies confirmed shutdown of an attached task and all
instances of an attached subprocess. Chromium verifies creation,
reopening, and interruption with an XPath duration computed from a process variable.
The suite also checks that a parallel gateway consumes one arrival per input,
retains excess arrivals across recovery, and waits for a missing input.
It covers implicit convergence of repeated cycles and retains dependencies
on all attached activities. Chromium creates and reopens a gateway, then
imports, saves and exercises a mixed gateway that fires twice.
`test_bpmn_exclusive_gateway.py` verifies flow ordering across an XML
round-trip, first-match routing, fallback, routing errors and access to typed
variables. A merge with two inputs forwards each arrival across recovery.
Chromium verifies creation and reopening, then checks the actual execution
order after editing an imported gateway.
`test_bpmn_inclusive_gateway.py` covers multiple matching branches, fallback
and routing errors. Across recovery, the merge distinguishes a reachable
empty input, an occupied input reachable by the same token, and a branch
that leaves the merge region. Chromium edits the default of an imported
gateway and verifies that both matching branches run.
`test_bpmn_complex_gateway.py` covers XML round trips, per-input token counts,
one-token consumption per input, and scope-local reset across recovery. It
checks late arrivals, paths that bypass an input, and reset with or without
an outgoing flow. Chromium edits and reopens an imported gateway's activation
condition and default flow.
The **Synchronization** scenarios cover export and import of all three modes
and task activation with two distinct links despite a duplicate and a late
third arrival. Chromium saves and reopens all three modes from the same node.
`test_bpmn_activity_flows.py` covers export of conditions and the BPMN
default, flow reference validation and routing based on integrated results.
It verifies mixed outputs, errors before admission and single routing after
a multi-instance activity completes. Chromium edits the default and
condition of an imported subprocess and runs the saved paths.
`test_bpmn_sequence_cycles.py` covers an ordinary return flow, three distinct
activity occurrences with recovery during the timer, and the conditional exit.
It also checks that a BPMN activity with two inputs handles each arrival.
Chromium creates and reopens a drawn return and runs an imported cycle until
its Terminate End Event.
`test_bpmn_implicit_events.py` covers implicit starts and ends in XML,
completion across multiple paths after a restart, terminal merges, and
multiple entries in repeating subprocesses. Chromium removes the events in
the editor, reopens the saved diagram, runs the implicit model, and restores
the explicit events.
`test_bpmn_explicit_starts.py` covers alternative starts, selection across a
restart, conflicting retries and inputs specific to each event. Chromium adds
a second start, saves the diagram and verifies the path launched by the API.
`test_bpmn_call_starts.py` checks round trips for the called reference and the
start per incoming flow, child creation across a restart, multi-instance
calls, and rejection of an unknown start. Chromium chooses two starts in the
editor and checks the children’s paths.
`test_bpmn_document.py` covers selecting one process from a collaboration,
preservation of the other process and its diagrams during edits, revision
restoration, and execution from a frozen revision. It also covers collaboration
edit permissions, revision conflicts, and joint removal of a participant and
its flow. Retained references block removal, related diagram objects are
removed, and the preceding revision can be restored. Chromium adds and removes
a participant and its flow through the API, saves the graph, and launches the process.
The Chromium journey also opens an old editor link and checks the saved XML
download.
Validation tests reject flows inside one pool, events in the wrong direction and excess
connections to single Message Events. They cover a Message Start with multiple
inputs, Multiple Events, a main pool without a boundary, and preservation of
legacy connections.
`test_bpmn_conversations.py` covers nested groups, calls to a Global Conversation,
links to pools and activities, preservation of keys and associations, and removal
of their BPMN DI objects. It checks write permissions, revision conflicts and
restoration.
`test_bpmn_imports.py` covers direct, indirect and cyclic BPMN imports,
shared identifiers across files, reference types and pool membership.
An invalid edit to a dependency preserves the published revision and its sources.
A message flow edit connects two pools sharing an imported process and checks
qualified references, removal of the former BPMN DI anchor, and preservation
of the imported files. A missing or ambiguous endpoint leaves the revision
intact.
Call Conversation validation tests cover a nested local call and an imported
call. They reject an association with no called definition or with a participant
outside the call or the called Collaboration.
The HTTP scenario checks permissions, creation, rejection of invalid or stale
revisions, and restoration of the files in a multi-file collaboration. It also
checks a revision that changes only an imported file and preservation of the
files during edits to the main model. Two runs retain their respective sources
after deletion of an older revision.
`test_bpmn_import_execution.py` sends an imported Message to a waiting process
and to a Message Start Event. It checks duplicate process, activity, and
flow identifiers across files. Tasks can infer a Message from an imported
flow. The test checks flow selection when a process specifies its defining
collaboration. Two equally named correlation keys each route the value to the
corresponding instance. It also covers a Signal Start that receives typed
data from a transitive import, an Error caught by its Boundary Event, and
recalculation of a Timer Start when only its source changes.
`test_bpmn_callable_imports.py` calls a local or imported Process and checks
nested call paths with cyclic imports after revision, archival, and restart.
It covers recovery from a lost admission receipt, catching an error,
retrying the called process, rejecting a non-executable target,
and cancelling the child run.
`test_bpmn_call_data.py` covers XML round trips for ports, imported types, input
available at launch or produced after a wait, output remapping, and restart
recovery. It checks rejection of an incompatible interface before the called
process starts and prevents applying an incomplete result.
The XPath scenarios cover multiple sources, an input assigned without a declared
source, assignment order on return, and atomic output integration. Graph edits
preserve XML identifiers and expression namespaces.
Port set cases cover XML precedence, waiting, optional inputs and outputs,
links between sets, and recovery. An incompatible output set leaves the
caller's data intact.
`test_bpmn_global_tasks.py` covers local and imported Global Tasks, port
contracts, non-operational elements, and script execution by the isolated
runner. It verifies the admitted revision after edits and restart, and
prevents integration of an incompatible output.
`test_bpmn_global_user_tasks.py` checks call-level performer precedence,
XPath assignment, inbox and delivery ports, rejection of unauthorized or
invalid replies, and response replay after recovery.
`test_bpmn_global_rule_tasks.py` checks the Service operation binding,
permissions and approvals, result recovery after restart, rejection of
incorrectly typed input collection items, and atomic failure when the result
does not match the output ports.
Process import tests verify import and restoration of the complete
XML, revision conflicts, read and write access, and preservation of a timer
schedule after a rejected update. They reject a missing target
namespace, invalid or duplicate XML identifiers, and invalid execution
declarations. The BPMN 2.0.2 schema also rejects unknown BPMN elements,
sequence flows without a target, BPMN DI shapes without bounds, and imports
without a location. Tests verify the diagnostic file and line, revision
rejection with no saved changes, and restoration of a historical document.
The historical revision test also checks rejection in the collaboration editor
and a successful save after the BPMN is repaired. The execution projection
rejects the same document on creation and update. A restored historical
revision that compiles still completes a run. Chromium checks that a schema
error in a neighboring process blocks validation and saving, then imports
the repaired document.
Sequence Flow tests reject cross-process flows,
non-node endpoints, incoming flows to Start and Boundary Events, outgoing
flows from End Events, and connections to an Event Sub-Process or a
Compensation Activity. They cover an Event on an expanded Sub-Process
boundary with and without diagram data, a diagnostic in an imported document,
and rejection of another copy of an invalid historical flow. Routing tests
reject a default that references an incoming flow, a condition on the only
outgoing flow of an Activity, and a condition on an outgoing flow of a
Start Event, Parallel Gateway, or Event-Based Gateway. They cover preservation
of an expression on the default flow. Chromium checks the diagnostic for an
invalid condition in a neighboring process. Graph tests check the generated
XML against the schema. One scenario combines a Message typed by an imported
schema with an Error End Event and recompiles the generated document to recover
both declarations.
A documentation model sharing an executable receiver's flow does not make
Message admission ambiguous. The single-process graph edit test checks that
an unrelated BPMN category remains in the XML. A separate check read 22 BPMN MIWG
reference documents without changes. It renamed each of their 39
processes while preserving the rest of the document. All 22 inputs
and 39 results passed the BPMN 2.0.2 schema.
[BPMN MIWG reference corpus](https://github.com/bpmn-miwg/bpmn-miwg-test-suite)
`test_bpmn_subprocess.py` verifies embedded subprocess round-trips, implicit
starts and ends, nesting and completion of all paths across a restart.
Chromium exercises editing an imported empty body and executing a saved
subprocess in its parent run.
`test_bpmn_standard_loop.py` verifies standard loop XML round-trips, testing
before and after the first iteration, iteration caps, XPath conditions,
engine recovery and cancellation. Chromium scenarios verify saved settings
and run a capped task.
`test_foreach.py` verifies saving, BPMN import, restoration, and sequential
traversal, including duplicates, empty arrays, and a type mismatch. Chromium
checks insertion from connection handles and persistence of both branches and
bindings after reopening.
`test_bpmn_multi_instance.py` verifies BPMN round-trips, restart-safe parallel
admission, isolated convergence and cancellation. The Chromium scenarios verify
selecting, saving and reopening both modes and instance sources. The end-to-end
journey executes the parallel subprocess saved in the editor.
The same suites cover task collection associations, retained input and output
selections, and the overall activity state before the final instance. The
application journey executes a sequential task against an array and verifies
the business output and the current item's scope.
`test_bpmn_call_collections.py` covers outer collection associations and the
ports of each invocation. Its sequential and parallel scenarios verify
waiting for an array, recovery, output order, empty collections, and XML
preservation after editing.
Cardinality tests cover the expression language, preservation of the expression
ID and namespaces after editing, reads from a BPMN collection input port, and
rejection of invalid values before admitting any instance. The calculated count
stays fixed after a data update and engine restart, including between parallel
batches. The browser also runs a parallel subprocess with a count supplied at
launch.
The Chromium component test verifies entry, empty-field validation, saving,
and reopening an XPath calculation.
Completion-threshold tests cover BPMN round-trips, restart between instances,
thresholds below and above the initial count, and a single outgoing
continuation. The end-to-end journey saves the threshold in the editor
and verifies the resulting execution.
XPath conditions cover counters, current items, private collection results,
recovery in both modes, and prevention of publication when the expression
returns a non-Boolean value.
Tests verify that `numberOfInstances` equals the sum of active, completed,
and terminated instances, including after `Terminate`. The Chromium
journey saves a cardinality of four and verifies that the second completion
stops the loop.
Multi-instance notifications cover the shared Signal Event Definition,
single delivery on the first or every completion, counter payloads,
restart between emission and delivery, and interruption of sequential and
parallel loops.
Default completion signals cover XSD validation, XML round-trips with inline
or shared definitions, saving in the editor, isolation across concurrent
occurrences, and binding the counters to a BPMN Property.
Chromium journeys create a first-completion signal with an interrupting
boundary and a named signal on every completion with a non-interrupting
boundary. They save, reopen, and run the processes. The component test
verifies that a default boundary stays in place while repairing invalid
settings.
In `Complex` mode, multiple rules can emit the same Signal on the same
completion. Tests cover distinct payloads, Signal Starts, recovery, and
transactional rollback when a later condition is invalid.
The Chromium journey creates two rules that emit the same Signal after one
completion and verifies both boundary activations. The component test covers
cancelling a draft, removing a rule, and preserving imported data associations.
The backend test covers a `Complex` mode without rules, its XML round-trip,
and successful execution.
Message rules cover inline and shared definitions. Two true rules on the
same completion create distinct deliveries with their XPath payloads.
Delivery resumes after restart. An invalid condition prevents all deliveries
for that completion. A Chromium journey edits the condition and verifies
that the receiving process starts.
Parallel cases cover completion of all branches in an instance, recovery
during cancellation, stopping Tasks and child processes, rejecting late
admission, and preserving independent branches.
Compensation cases exercise independent handlers after a parallel merge and a
non-interrupting boundary whose downstream activity finishes before its host.
The engine restarts while compensation is waiting and keeps each predecessor
blocked until its dependent handlers complete.
The data scenarios distinguish a consumed variable from an unused variable
and cover local properties and activities inside separate Sub-Processes.
A broadcast also waits for an asynchronous targeted request without starting
its handler twice.
Call Activity scenarios cover the frozen handler revision, data from the
completed run, recursive compensation, restart, duplicate requests, and
caller cancellation. Repeated calls compensate each sequential or parallel
instance. The Chromium journey saves a root handler, reopens the model,
and verifies invocation by a caller.
Transaction tests verify XML round-trips with inline and shared Cancel
definitions. They distinguish normal completion, cancellation that waits for
active work to stop and compensation to complete, and Error hazards. They
verify restart and rejection of an external method before activity admission.
The Chromium journey configures the boundary and End Event, reopens the saved
model, and runs the cancellation path.

Output-collection tests verify BPMN associations, admission order despite
out-of-order completion, an empty collection, early completion, incomplete
outputs and conflicting writes. The application journey configures the array
in the editor and verifies it in the run result.
Subprocess cases verify local values across steps, nested scopes, conflicts
between branches, and the BPMN binding after saving and reopening the model
in the application.
Input/output selections reference this registry, including inside loops: tests verify launch
and result boundaries, rejection of unselected writes, technical IF decisions without business
writes and frozen run selections. They reject Start/IF outputs and End inputs, and verify
that only Start inputs are exposed to agents and accepted at launch. The browser journey verifies editing from either the step or the variable,
saving and renaming without losing bindings.
Process outputs come only from End nodes: unvisited branches do not publish their variables,
and no generic Process usage is added.
AI Task and simple IF scenarios verify the actual transmitted contract: selected values,
file/document URIs, absence distinct from null, output expectations and constraints,
prepared parameters and exclusion of unselected variables. Text and decision LLM variants
retain this context through the provider without creating an auxiliary agentic Task.

`app/memory/tests/test_messenger_contact.py` verifies that contacts store no content
in Memory or its revisions, that every read returns current canonical JSON, and that
DbAdmin cleanup is idempotent without restoring old copies when text migration is
replayed. Ordinary memories and private access rules remain protected.

`app/contact/tests/test_mcp.py` runs through the MCP server with personal, team and global
scopes. It checks pagination, out-of-scope denials, the caller's function permission,
live team removal and creation in the target owner's address book.

`app/contact/tests/test_file_resources.py` exercises Contacts, File Sharing and MCP with the
real database: current names and coordinates, JSON export, isolation between agents, denied
moves/deletes, forgetting, and listing/search pagination across 501 entries. HTTP checks
cover `CONTACT_ACCESS`/`CONTACT_EDIT`, denial with Files privileges alone and managed Agent scope.
Writes and edits check JSON, protected fields, omitted coordinates and the concurrency token.
`app/contact/tests/test_file_resource_concurrency.py` uses independent transactions to prove
that only one writer of the same snapshot succeeds.
The Contacts scenario in `front/browser-tests/file-browser.spec.mjs` now opens the existing
edit dialog, saves, reopens and changes Agent on mobile and desktop; this domain contract
replaces the former generic JSON opening assertion.
`front/browser-tests/contact-references.spec.mjs` covers browser insertion, link/card conversion,
saved content without coordinates or rendering DOM, reading, editing, revocation, retry after
denial and access rechecks before export. The single-card read API also verifies denied
Contacts access and managed Agent scope in the HTTP journey.

`tests/test_pdf_illustrations.py` uses synthetic PDFs to verify separation of editable text
and raster/vector illustrations, nested objects, rotation, scans with and without pictures,
diagram labels, and recovery after interrupted conversion or a missing derivative.
Full-page images remain available for document analysis. `app/document/tests/test_file_import.py`
checks publication with document-owned images, immutable original bytes and preserved access,
including absence of the editable paragraph from imported illustrations. The historical
requirement for a screenshot of the synthetic spreadsheet without illustrations is retired.

## Collect failures before a release

Automatic CI runs quick checks. Complete functional suites require **Quality → Run workflow
→ full** on GitHub or `FULL_FUNCTIONAL=true` in a manually started GitLab pipeline.
Component suites and assembled journeys use `--max-failures=0` to retain all failures
from the same candidate. The three browsers remain isolated, with one pass per browser
and a failing exit status whenever a case fails. Stability repetitions remain explicit.
For batch diagnosis, freeze the
sources, finish collection, then group corrections and verify the affected journeys.
An interrupted collection does not establish functional validation; resume missing cases
without blindly replaying completed cases. Publication requires Security for the final
commit and `make release-check`; Quality results remain separate and do not gate source release.

## Capacity-routed document RAG and file deletion

`app/file_share/tests/test_resource_index.py` covers reuse across agents, edited
summaries, JSON pointers, combined recall, Task and file access, revocation, cleanup,
and graph expansion across linked sales Documents. `bridge/mail/tests/test_inbound.py`
exercises admission to the same index through Dream and denial after mailbox access
is revoked.

`app/file_share/tests/test_resource_search_qualification.py` qualifies federated search
against a synthetic corpus. The sales scenario requires full recall of judged results,
the exact invoice ranked first, and nDCG@5 of at least 0.85. Other cases cover lossless
pagination over mixed access levels, accents, phrases crossing passage boundaries,
distributed query terms, hybrid ranking, order isolation by issuer, and private result
exclusion. Controlled vectors separate ranking behavior from provider quality.
Due date and amount questions require a passage from an authorized source with the
exact reference, including when the reference and field appear in separate passages.
Tests cover neighboring references, private documents, and revoked email access.
Time-based search coverage checks week boundaries, dated evidence across memories
and resources, ranking and pagination, and the distinction between a writing date
and the period covered by a report.
Conversation context and explicit search retrieve relevant shared sources.
First-person requests distinguish contacts with the same name and separate
subjects from recipients. Scenarios also cover unknown contacts, conflicting
evidence, reformulation, and pagination.
The fusion qualification uses four exact sources and five mentions per reference.
It requires all four sources at the top and emits nDCG@4 and latency for 36
lexical queries against the same corpus.

`app/llm/tests/test_document_rag.py` covers local direct/RAG admission against model
context, conversation, tools and output reserve, tail evidence, bounded citations,
embedding reuse and incomplete-index rebuilding. Chat and Responses journeys preserve
the selected protocol and tools. `app/file_share/tests/test_document_rag.py` uses a
real upload and two agents: retrieved passages, reopening without reindexing, denied
access, the same source supplied completely to a larger model, SQL purge on deletion
and deletion during an embedding call. `core/storage/tests/test_derivatives.py`
checks rollback and late publication with independent committed transactions.
Batch deletion query bounds remain covered by `test_lifecycle.py`.

The same File Sharing scenario exercises MCP `file_search` in internal and Hermes
contexts: two questions on one source, reused index, exact pages and offsets, lexical
search without embeddings, denied access and no new MemoryItem or revision. A shared
Document attachment reuses its index across agents and rejects the reader after
the sharing grant is revoked.

`app/file_share/tests/test_document_preparation.py` covers measured immutable reuse,
denied cached access, purge, conversion interruption on deletion and explicit cleanup
failure after confirmed external deletion. `tests/test_document_analysis.py` retains
coverage of resumable analysis, reader upgrades and source changes.
`tests/test_document_rag_qualification.py` verifies rejection of fabricated facts/citations
and unsupported full-reading claims based on base64. With a synthetic provider and PostgreSQL
it also verifies a PDF read, a structured correction in Rust and journaled usage without
Pydantic AI. `make qualify-document-rag` executes real-model cases on synthetic sources,
without entering the Task scheduler or creating memories.
The Dream scenarios in `app/memory/tests/test_dream_attachments.py` reject interrupted
native analysis (`length`, `content_filter`): partial descriptions are not persisted,
the receipt remains retryable and the next attachment can still be processed.

## Agent renaming of Documents and Datasets

Agent title renaming is covered by `app/file_share/tests/test_resource_rename.py`:
the MCP path and Document/Dataset persistence, stable URIs, preserved bodies, revisions,
attachments and shared read access, metadata conflicts, Goal-controlled titles and read-only
Datasets. Path-based files cover parent preservation and collision/traversal rejection.
MCP catalogue tests verify `file_rename` exposure in both runtimes.

## ChatGPT provider Fast variants

`bridge/openai/tests/test_fast_models.py` checks the account catalog, inherited capabilities,
Chat/Responses requests, and saving and reopening Fast and standard variants with PostgreSQL.
`tests/test_codex_provider.py` also exercises Fast with the real SDK, structured output,
stream errors and authentication refresh. `tests/test_protocol_inference.py` preserves an
explicitly selected service tier when the provider rejects it.
`front/browser-tests/provider-resources.spec.mjs` selects a Fast variant distinct from the
standard model and retains that selection while the form loads lazily on desktop and mobile.
Its synthetic users explicitly hold model-creation privileges; provider-configuration rights
alone do not grant that action. These synthetic scenarios do not measure eligibility or
acceleration with a real OpenAI account.

## Hugging Face specialist services

`bridge/huggingface/tests/test_resources.py` covers task catalogs, pagination, live-provider
filtering, native routes, MP3, invalid vectors and HTTP errors with entirely synthetic
responses. The capability scenario fails before correcting the chat-only profile.
`tests/test_profile_gateway.py` also exercises Hugging Face embeddings through HTTP and
PostgreSQL: ordering, dimensions, usage and durable traces. These tests do not qualify
paid inference on a real Hugging Face account.

## Nightly model pricing

`app/llm/tests/test_pricing_sync.py` exercises real HTTP bridges against synthetic
responses and PostgreSQL: provider priority, models.dev cache-rate fallback, explicit
zero, missing/invalid rates, catch-up after downtime, retry cooldown, manual mode,
late responses and timezone/DST boundaries. A new call uses imported rates while
the historical call retains its costs and rates. The null/empty/boolean-price scenario
reproduces the previous normalization defect that confused missing rates with free
usage; it fails before the parser correction.
`front/browser-tests/llm-multimodal.spec.mjs` covers selecting and reopening manual
mode in components. `e2e/specs/llm-pricing.spec.mjs` checks it in the assembled
application, preserving typed prices with keyboard use on desktop and mobile.

## Default privilege categories

`core/authorize/tests/test_default_lists.py` checks default category installation,
adoption of existing organization, rollback and persistent renames, moves and deletions
after synchronization, including HTTP denial for readers.
It also checks catalogue access with `READ_ROLE` and durable grants and removals
with `MANAGE_ROLE`.
`front/browser-tests/privilege-lists.spec.mjs` covers translated and custom labels,
editing categories without losing the key, development access to the **Privileges** tab,
and recovery from a failed role grant.
`e2e/specs/privilege-categories.spec.mjs` checks the redirect to **Users & Permissions**,
installed categories and the hidden production **Privileges** tab. On mobile and desktop,
it exercises scrolling under a fixed header and changes by row click or keyboard across reloads.
`app/chat/tests/test_dbadmin.py` also checks that combined Chat and Authorize contributions
recreate neither the former Chat category nor removed assignments. This replaces the
former expectation of a separate Chat grouping with administrator-owned organization.

## Functional RBAC domains and role projection

`core/user/tests/test_admin_invariants.py` checks combined user filters before pagination,
filtered totals and authorization for membership filters.
`front/browser-tests/user-administration.spec.mjs` exercises text search and all three
filters on **Users**, with assignment editing in the account form.
`core/user/tests/test_invitations.py` covers the HTTP journey, SMTP secret encryption,
authorization, expiry and login after activation. The Playwright user journey also checks
that weak or mismatched passwords block submission and failed invitation emails can be retried.

`core/authorize/tests/test_domain_authorization.py` exercises real routes with readers,
operators, former broad grants alone and neighbouring grants: Contacts, indexing, Dashboard,
text/voice history, LLM calls/models/profiles, harnesses and permissions. It checks per-key
generic parameters, Dream's global scope, Topic provenance, minimal catalogues, file URIs
and denial of enabling a capability with revocation rights alone.
`test_guard_policy_parameters.py` covers policy substitution through query, JSON and form
data, with authoritative server policy and path identities.

`test_domain_projection.py` checks the explicit mapping of former grants, one-time
initialization, new roles, rollback and persistent revocations. `test_reference_labels.py`
also covers privilege deletion and cascading grants without deleting the role or list.
The managed-file HTTP workflow retains Document attachment and Dataset reads after Files
rights are removed. Contacts workflows now use `CONTACT_*`: the former source assertion
requiring reuse of Memory was retired in favour of real HTTP denials for former grants alone.
Forgetting a contact also requires `MEMORY_EDIT` because it erases linked memories; the
HTTP workflow checks denial with Contacts alone and the effect with both privileges.

`domain-access.spec.mjs` checks allowed tabs and requests, role changes, permissions without
Connection administration and independent indexing without Dream/Files on desktop/mobile.
It also preserves the Models tab requested in the URL while permissions are refreshed.
`agent-selection.spec.mjs` retains selection, reopening and session changes, and checks
name search without case or accent sensitivity while preserving the current choice and team sections.
`e2e/specs/rbac-domains.spec.mjs` signs a Contacts-only role into the assembled application,
creates a contact, finds it after reloading and checks denial of Memory, the Agent catalogue
and a foreign agent on desktop/mobile. All fixture data is synthetic.
`e2e/specs/agent-admin.spec.mjs` opens the Agents page with read privileges, shows profiles
from two teams and selects a team agent in the Connections filter.
`app/agent/tests/test_selection.py` verifies profile visibility,
denied changes and loss of access when the shared membership is removed.
The same journey rejects unauthorized domain requests from the application shell.
Connection selectors expose inherited global parameters only to readers of the Services domain,
without secret values or private transport configuration. Connection-only roles retain
their restricted projection.
`front/scripts/navigation-context.test.mjs` also checks that generated parameter rights appear
in both documentation maps while unreviewed imports remain rejected.
`app/chat/availability.test.mjs` verifies that Chat/Mail probes wait for grants and ignore
late responses after revocation; the notification browser scenario checks startup after
granting Chat and stopping after removal.

`test_functional_settings.py` covers every declared key and settings pair: domain-only
reading, writes restricted to its operator, rejection of unknown/internal keys and an
identical generated TypeScript contract. `test_functional_projection.py` also checks
the direct Atlas upgrade across both generations and replay without a schema delta. It
checks that a missing target privilege rolls back both projections, that the journal can
resume them, and that revocations made between the two generations are preserved.
`test_source_domain_boundaries.py` covers the five HTTP audit reproductions, positive and
foreign-scope reads, Calendar and secret-free metadata. Permission choices also check
buttons, typed replies and interrupted delivery after revocation; restoring authority
never replays an old answer.

`e2e/specs/rbac-isolation.spec.mjs` opens assembled application functions using a distinct
role for each reader/operator, including Lab sections, settings, users and RBAC management.
Chat/Team composition exceptions and Dream's global scope are explicit. Unexpected API
denials from neighbouring domains are never ignored. A synthetic document reference makes
the Memory-only role exercise populated content without requesting Documents icons or previews.
Document readers do not load ownership editing options. Component scenarios cover role
changes, preserve authorized personal icons and clear thumbnails after revocation.
Preview scenarios use their source
rights rather than reusing Task access for every object. `useAgentChoices.test.mjs`
checks late responses, role changes, denial and disposal of metadata selectors.

## Batched catalogue reads and file retirement

`app/services/tests/test_catalog_sql_budget.py` bounds delegated catalogue reads at
10, 50 and 500 Services while preserving order, pagination, Unicode search, secret masking
and current configuration after an independent write. Agent tests and
`e2e/specs/agent-admin.spec.mjs` verify allowed targets and denial after revocation.
A ten-Service page retains a Python allocation budget with 0 or 500 large configurations
outside the page; consumers without the projection then retain their complete
configuration in the same session.
Services metadata pages retain this budget at 10 and 500 entries despite large private
descriptions; opening a detail afterwards restores its full configuration with secrets
masked. Filters and revocations remain covered by `app/services/tests/test_service_admin.py`
and the desktop/mobile Services journey.

`core/storage/tests/test_lifecycle.py` exercises retirement of 10, 100 and 1,001 references,
sharing, rollback, bytes retained before commit and purge recovery. Two PostgreSQL sessions
verify that concurrent registration waits for the retirement lock, succeeds after rollback
and rejects a retired identity after commit. `app/file_share/tests/test_managed_http.py`
uses current Document routes and privileges to reach denial and independent-file deletion;
`e2e/specs/file-browser.spec.mjs` exercises that deletion on desktop and mobile.

`app/contact/tests/test_service.py` bounds searches without reachable routes to one
connection read, retaining 0 or 501 canonical contacts. The real journey then enables
Chat and finds its human without retaining the empty result. Existing tests preserve
bot filtering, cross-channel deduplication, ordering and the exact route.
`app/contact/tests/test_coordinates.py` protects phone numbers and postal addresses:
persistence, owner-scoped search, explicit country defaults from localization, preservation
across observations/merges/splits and explicit clearing. The existing HTTP journey also protects
creation without email and coordinate validation. The Contacts Chromium scenario preserves
failed drafts, reopens saved values and exercises default-country loading recovery and mobile
interactions.
Non-empty cases with 0, 501 and 2,001 unrelated contacts also bound canonical reads
and PostgreSQL work while preserving the canonical name, route and owner. Identity
filters match exactly and select their union; an explicitly empty collection does not
scan the directory. Cases with 501 and 1,001 routes traverse the canonical PostgreSQL
contacts, retain every recipient and bound reads per batch without an extra empty page.
Reopening and message attribution independently read changed names despite a retained
session object; contacts owned by another agent remain excluded. Only the transport
directory is simulated.

## Native Document reads

`resource-summaries.spec.mjs` checks read access to current summaries in the Document and
Dataset editors, hidden keywords in the Document view, empty results, errors and retry, fresh reads on reopening and
rejection of late responses after a resource change. The Document summary replaces the editor
and returns to unchanged content; editing, saving, draft preservation after errors or conflicts
and forced regeneration are covered. Readers have no write actions.
The Dataset dialog supports close-button, Escape and backdrop dismissal; the journey is also
inspected at a small viewport and in dark mode.
`app/document/tests/test_summary_editing.py` covers rights, manual summaries, forced regeneration
for short Text and Data sources, long sources, stale inference and preservation of the body,
content versions and keywords.

`app/dream/tests/test_resource_summaries.py` covers strict size and cumulative-change
thresholds, small resources, manual descriptions, coalesced requests, policy changes and
late Dream results for Text and Data documents through common and compatible Dataset contracts.
Summary reads, media type, byte size and hash remain consistent after generation or manual edits.
`app/memory/tests/test_document_retrieval.py` also protects canonical document types,
current Data summary reads and native JSON discovery without adding Data to general
recall or creating a competing Memory index. Only external inference is replaced;
domains and PostgreSQL remain real. `app/document/tests/test_summary_retirement.py` protects
the current summary when retiring its history and preserves metadata during content restore.
Old summary-version and historical-keyword expectations are retired; content versions,
permissions and upgrade scenarios retain their coverage.
Before retiring the old summary-history table, every row is archived with a verified
digest and its files remain referenced. Source changes or archive corruption stop
retirement without replacing the preserved evidence.

`app/document/tests/test_document_read_performance.py` bounds native pointer resolution
to one SQL read, after its consumer's permission checks. Scenarios preserve precedence
across content, content revisions and current summaries, null values, empty and Unicode
text, external providers and archives. A pending row must not be published by autoflush.
Uncommitted local text remains readable without SQL; rollback restores committed bytes.
Independent sessions check freshness after commit and isolation between concurrent pointer
reads. Existing Document/Memory and Storage journeys retain history, restoration, file
fallback and denial after revocation; the Document sharing E2E also exercises mobile
reopening and editing without permission to reshare.

## Frontend startup and deferred readers

`scripts/report-build.mjs` measures the initial gzip graph with budgets of 460,000 bytes
in English and 600,000 in French or Chinese, including the selected catalogue.
The installation build warns without failing on overruns; CI runs
`npm run check:build-budgets` to reject them. Its test covers shared-asset counting
and both behaviors for each language and chat dependencies.
Invalid PWA artifacts remain rejected in both modes.
The PWA precache volume remains separate from startup.

`presentation.spec.mjs`, `context-help.spec.mjs` and `business-references.spec.mjs` cover
the utility facade's consumers: languages and themes, persisted help, and business
reference formatting and dialogs. `attachment-previews.spec.mjs` delays the actual
Memory reader module: cold opening, a context change while waiting, Office downloads,
reopening and released loading after two failed imports. Existing previews also retain
data retries, late-response handling and renaming. `localization.spec.mjs` checks the
actual production bootstrap: the login label and HTML language remain consistent after
Quasar installation in EN/FR/ZH. The assembled `business-references.spec.mjs` journey
preserves the Tasks tab and direct Task links while privileges load;
`domain-access.spec.mjs` retains denials and the absence of unauthorized domain requests.

## Team qualification with real models

`tests/test_agent_team_recovery.py` covers bootstrap without reseeding, rejection of a different
run identity or configuration, backend-only fault injection, retained restart errors and waiting
for a durable instruction before interruption. Completed work proves neither fault injection nor
preserved contributions. The optional real `--restart-after-amendment` run retains before/after
states and still requires review.
`--restart-after-write` additionally requires the committed revision to survive and delivery after
restart; tests reject a lost revision, a changed hash or an earlier delivery.

The [teamwork pilot](agent-team-qualification.md), invoked through `make agent-team-pilot`,
uses an isolated stack and fictional data with the real runtime. `prepare` checks setup without
a mission; `run` submits a Chat mission and retains evidence. `tests/test_agent_team_pilot.py`
protects database isolation, pagination, contributor identity, redaction and the absence of
acceptance inferred from SUCCESS. They also protect consecutive duplicate-heading observations,
without flagging legitimate repetitions separated by content or treating a missing target as checked.
Those tests prove no model ability. `baseline`, `missing`,
`conflict` and `amendment` still require real qualification and human content review. `amendments`
checks two distinct sends after the first instruction is admitted; uncertain delivery is never retried.
`peer_failure` exposes Finance to an actual provider failure. `comparison` supplies the same mission
and rubric for team and solo runs; results require review, without any presumed team advantage.

`app/task/tests/test_amendment_service.py` covers an instruction received during two delegations,
idempotent replay, application order, recovery in a new session and the queue limit. Human pauses,
cancellation and incompatible checkpoints retain their protections. `app/task/tests/test_collab.py`
verifies that concurrent fan-in consumes each contribution and instruction once before synthesis
resumes. Conversation admission and resource tests cover receipts and pending/applied audit records.

## Personal skills, Lab calibration and XLS sources

Global generic suspension is covered by `app/skill/tests/test_mcp.py`: it overrides
agent/category/global grants, removes runtime projections and capabilities, revokes an
already loaded reader and preserves MCP management and grants across rescans and reactivation,
including system packages. `test_agent_reads.py` checks HTTP permissions and revision conflicts;
`skills.spec.mjs` checks the action and conflict recovery. `e2e/specs/personal-skills.spec.mjs`
checks persistence after reload and effective authorizations in the assembled application
on mobile and desktop.

Human personal-skill mutations are covered by `app/skill/tests/test_agent_reads.py`
(privileges, management scope, revisions, content, activation and deletion),
`skills.spec.mjs` (draft preservation after conflicts and conversion receipt reuse),
and `e2e/specs/personal-skills.spec.mjs` (assembled application, persistence, reopening,
conversion and deletion on desktop and mobile).
`skills.spec.mjs` exercises generic/personal list menus: right-click actions, left-click reading,
keyboard access, category assignment, activation, standard owner selection and permissions. Existing consumers of the shared component
remain covered by `context-menus.spec.mjs`.
`app/skill/tests/test_ownership_assignment.py` covers making a skill personal: one active
owner, revocation of all former grants, preserved files and authorship, collisions, quotas,
replay without reactivation, and recovery after failures or interruption.
The HTTP journey also covers transfer between managed owners, refusal of out-of-scope recipients,
recipient homonyms, and restoring the source after an injected filesystem failure.
Lab review coverage adds `test_statistics.py`, `test_stability_and_review.py` and
`test_comparison.py`: equal case weighting despite repetitions, absent intervals with
insufficient evidence, no certainty inferred from zero false passes, and isolation by
reviewer/campaign. `lab-insights.spec.mjs` exercises reporting after judge disclosure.
`test_judge_repeatability.py` covers fixed outputs, separate configurations, equal case weights,
unknown metrics after failures or missing judgments, and real HTTP Lab privileges.
The rejudgment journey in `test_stability_and_review.py` also checks the report against
published history, without additional calls or new candidate generation.
`lab-insights.spec.mjs` exercises this report on desktop/mobile: separate configurations,
coverage, unknown metrics, uncertainty, retry and late responses after changing benchmark
or Lab. `e2e/specs/lab.spec.mjs` opens and reopens the panel against the real API with
entirely synthetic saved judgments.
`tests/test_legacy_spreadsheets.py` protects original XLS caches, formulas/tokens,
hidden sheets and dimensions, formats, merges, diagnostics, limits and full preparation
of XLS generated by the real LibreOffice, without changing the original.

## Home and first mission

The component `work-experience.spec.mjs` covers role changes,
late responses, retrying a mission message with the same identity and reopening progress.
`e2e/specs/work-experience.spec.mjs` exercises real APIs, permissions and persistence through
the saved document and reopening it on Welcome on desktop and mobile; the model is scripted.
These guarantees do not measure a real provider's quality.
The work follow-up block and its dedicated projection have been removed: Home retains
Recent activity without a second Task and result list.
The global search page and its dedicated tests have been removed; search remains in the
resource screens. The first-mission journey remains covered on Welcome.

`app/dream/tests/test_memory_extraction.py` covers ENRICH and CONTRADICT: preserved content and
keywords, provenance, replay and stale revision rejection. Facts already present in a Document
reuse its reference without adding copies or private provenance to the source.
`test_atomic_facts.py` and `test_mcp.py` protect typed values, real links, homonyms, exact
deduplication, separate properties, and rejection of prose and generic coordinate copies.
`test_semantic_search.py` recalls Contact cards with accented and unaccented names without
inter-agent leaks. `test_maintenance.py` prefers a real source over an older copy and protects
its card; `test_mcp.py` forgets a linked fact while retaining its Contact.
`test_conversation_summary.py` and `test_acquisition_automation.py` cover atomic extraction,
secret redaction and checkpoint recovery without repeated extraction.

`test_conversation_recall.py` also covers “my email” without a name, strict scope,
French/English acknowledgements and business identifiers that must not select a Contact card.
`test_document_retrieval.py` preserves embedded URI references, several sources to compare,
links late in long objectives and denial of inaccessible references.
`test_recall_evaluation.py` qualifies 51 queries in each of hybrid and lexical-fallback modes,
against six contacts, three documents and 24 distracting notes. Services and PostgreSQL are
real; only provider calls are replaced, with deliberately uniform vectors. The aggregate report
includes recall@1, reciprocal rank, leakage, p95 and SQL statement count. The corpus requires
100% first-rank recall and zero leakage; it measures neither network latency nor infallibility
for every wording. Simple scoped coordinate lookups also verify that no embedding model runs.

`make tests ARGS='app/memory/tests/test_turn_relevance_benchmark.py -q -s'` measures the items
actually injected across 17 synthetic French and English turns. The report gives precision
over all emitted items, recall, mean reciprocal rank and the fraction of unsupported requests
that yield an empty list, separately for memories and historical documents. PostgreSQL runs
retrieval. Controlled vectors simulate misleading neighbours and one relevant paraphrase.
A test provider supplies historical document references to the context capsule.

`app/memory/tests/test_conversation_recall.py` also checks a bilingual directory with
similar organization names and unrelated notes. The assertions cover the passage delivered
to the agent, abstention for an unknown subject and a compound request with partial evidence.
`app/file_share/tests/test_resource_search_qualification.py` tests the same distinction
when a file and a private memory compete for first place.

`app/memory/tests/test_temporal.py` checks recall across a year boundary with a named
participant, another person with a similar name, invalid dates and multiple dates in
one note. The paired campaign also supports `--memory-benchmark-derived-titles` to
qualify native memory titles derived from visible content.

Relevance tests also check that a count or duration belongs to the requested subject.
They compare a quantity written in words with dates, times, counts in another unit,
and a title announcing a quantity that has yet to be determined. The indexed-document
scenario puts a shared document containing the answer in competition with personal
memory, revokes the grant, and checks the next conversational context.

Role and nickname lookups check whom a passage attributes the fact to. Scenarios cover
two people sharing a first name with only two available slots, project codenames,
reported speech and former projects. The hybrid check retrieves a visit by the right
person with higher vector similarity than their profile, then checks the passage sent
to the agent.
For project contacts, an English question must find the French assignment in a shared
document. The test revokes read access and asks the same question again. Private-note
lookups distinguish an exclusive request for another agent's memory from requests
that allow a shared or alternative source.

Source-language lookups use two records that give different values. Tests check
the French or English passage sent to the agent, a heading as the only topic
anchor, document revocation, and a semantic paraphrase with no shared topic word.
Translation requests and instructions about the language of the answer keep the
general conversational retrieval path.

Storage questions check that the cited passage assigns the location to the
requested object. A competing note mentions the object but locates a different
one. Coverage includes the visible title, French and English questions, negated
locations and shared documents. The `--memory-benchmark-reference` option
compares the rendered context against a frozen version.

The central `app/chat/tests/test_authorization.py` check also covers Document privileges on
conversation listing and creation while preserving the room access assertion.

`app/services/tests/test_management_scopes.py` checks the nine local management scopes
and isolates per-function permissions for every tool in those Services and for shared
inspections. Domain journeys check filtering before
pagination, denial of out-of-scope assignments and revocation after team removal.
`app/agent/tests/test_agent_admin.py` covers team creation and the ban on self-mutation;
avatar, connection and Harness journeys now target a separate managed agent.
Turn and LLM inspection use Services scope. Tasks and their `galaris://task/` projections
use the separate Tasks scope.
`service-parameters.spec.mjs` exercises the shared form, atomic saving, errors and reopening.
`test_conversation_admin_mcp.py` exercises text and voice inspections with Services scope,
Chat function permission and live revocation in one MCP session.
`management-scopes.spec.mjs` exercises the Agent, Services, Processes and Goals forms,
their MCP calls, Galaris inspection and a campaign backed by a native Dataset. Process campaign
tests also cover idempotency, conflicts and the absence of a Document created to
store synthetic inputs.
`app/goal/tests/test_goal_runner.py` checks inline Goal descriptions, the sole tracking Document
and stale judgements. `test_content_upgrade.py` checks current description transfer, replay and
rollback without changing tracking. It also runs the real Atlas expansion/contraction, partial-batch
rollback and recovery, including soft-deleted Goals, comparing tracking resources, revisions,
permissions and personal filing before and after the upgrade. `e2e/specs/goal-content.spec.mjs`
checks saving the description through the UI, reopening tracking and preserving personal filing
after a Goal rename. `app/document/tests/test_goal_folders.py` replaces automatic
filing contracts with unclassified-list visibility, absence from the tree, preserved manual
placement and neutralized historical jobs.
The deferred-contraction scenario creates a new Goal and edits an already transferred
description, then verifies that recovery preserves these writes. Agent migration in
`app/agent/tests/test_column_retirement.py` similarly protects HTML written by an Agent
created during this period and precise diagnostics for rejected historical profiles.
It also removes a transferred membership and checks that recovery and contraction
preserve the revocation. `app/agent/tests/test_dbadmin.py` covers the initial import
and one completed by a published binary, including after staging its journal again.
The Agent upgrade also checks Hermes transfer after rejecting a malformed source,
newer configuration, and encrypted credentials. The bridge's
`bridge/hermes/tests/test_dbadmin.py` checks encryption of legacy environment
values, rollback on malformed input, and replay without rewriting ciphertext.
It also verifies session scoping by connection, agent isolation, ambiguous
routes, and a conflicting digest that must not merge two transcripts.
`app/memory/tests/test_source_projection.py` also checks that linking or removing a derived
Goal projection preserves its edit revision and history metadata: an already open edit can
save, while a genuinely stale edit is still rejected.

This catalogue locates existing evidence before a contract changes. It describes
guarantees covered by suites; their presence does not mean they have run on your checkout.
For commands and the scope of their results, see the [testing method](testing.md).

## Memory evidence quality

`app/memory/tests/test_evidence_quality.py` protects complementary facts, negations,
amounts and dates when equivalence is unconfirmed; generated Task attribution; useful
memory under calendar saturation; accessible conflicts and same-origin receipt grouping.
Existing acquisition tests retain exact deduplication, positive decisions and replay.
`tests/test_document_analysis.py` reuses the same acquired analysis through a direct,
child or delegated Task without another provider call. The conversation benchmark
separates retrieval from injection; real-model qualification is a separate opt-in
campaign that records provider failures explicitly.

`app/memory/tests/test_conversation_recall.py` exercises French/English follow-ups without
embeddings, explicit topic changes, non-human messages and query limits. 360 generated
histories verify bounds and independence of named Tasks. Four simultaneous searches use
real independent sessions/transactions for two agents with two contacts each, then reopen
their capsules without mixing evidence. `test_recall_admission.py` retains interleaved
permission revocations, corrections and deletions. `tests/test_memory_benchmark_query_routing.py`
checks that paired arms use their own query builders, including concurrent arms and legacy
signatures.
The contradiction scenario in `test_evidence_quality.py` also runs with an exact topic
filter: recall must retain the readable contradiction and exclude both an out-of-topic
claim owned by the same agent and another agent's claim. This combination covers scope
filter reuse in the SQL annotation join, beyond ordinary search.

| Guarantee to verify |
|---|
| [Dataset JSON and permissions](#datasets) |
| [Native Processes and human interactions](#processes) |
| [Git editor and session recovery](#code) |
| [Cross-domain workflows](#workflows) |
| [Domain guarantees](#domains) |
| [Shared infrastructure and UI](#shared) |
| [Documents and interactions](#documents) |
| [File catalogue](#files) |
| [Scope, supervision and durable commands](#scope) |

## Shared interface and document editing

`document-conversation.spec.mjs` covers notifications in Documents and Chat on mobile and
desktop: no alert for the displayed conversation, alerts for other rooms, dismissal on
opening and recovery after hiding the panel or tab. Inbox tests cancel timers and late
responses after viewing and close the relevant system notifications; PWA tests check
filtering independently of the page.
It also verifies each document's last conversation after reopening, late responses and
preference retries without losing the draft. `app/chat/tests/test_document_conversation.py`
covers user/document isolation, null selection, live access checks and SQL cascade deletes
for all three references.
`app/chat/tests/test_push_service.py` prevents push admission for visible conversations and
cancels delivery if one opens while queued or during payload preparation, before networking.
The stream-to-saved-message scenario in `chat-performance.spec.mjs` retains the user input
and checks visibility of the new message ID too: the former text-only check missed unread
counts that remained active after the response became visible.

`document-authoring.spec.mjs` exercises checklist state, undo/redo, nesting, reopening and
export, plus hierarchical outline navigation. `document-conversation.spec.mjs` covers
choosing and creating conversations in Documents, filtering rooms and recipients by document
access, refusing sends after revocation, discarding late agent lists after navigation,
manual opening and per-document restoration
after clicking, no conversation loading when opening or switching documents, an empty panel
without a saved conversation, paging and searching more than 100
conversations on mobile and desktop, saving before sending, preserving drafts after failures,
and checking privileges. It also covers mouse/keyboard selection across opening chat,
sending selection after autosave and retry, and invalidating positions when content is replaced.
The keyboard journey waits for the native selection before Tab and for editor focus before
Home, then verifies the range and cursor actually sent to Chat.
Harness activation cancellation uses its named action, including fullscreen mobile
confirmations. Shared dialog scenarios cover dismissing an exposed backdrop.
The `document-authoring.spec.mjs` E2E journey uses
real persistence and streaming, then opens the same conversation in Chat. Consumer fixtures
use `DOCUMENT_*` privileges and `document.update`/`document.delete` events: the old Memory
fixtures had concealed the mismatch in Chat authorization controls.

`metric-card.spec.mjs` protects displayed values, loading, optional mouse/keyboard activation
and selected state in `MetricCard`. Text and voice histories retain their domain filter
parameters and clearing behavior; `execution.spec.mjs` covers mutually exclusive Task filters.
`dialogs.spec.mjs` exercises `DialogHeader` through confirmations and detail dialogs:
accessible titles, closing, reopening and mobile scrolling. `dataset-dialog.spec.mjs`
preserves invalid JSON draft protection when dismissing the dialog.

`panel-state.spec.mjs` covers loading, empty and denied-access announcements, keyboard retry
and its connection to all three chat panels. History scenarios in `metric-card.spec.mjs`
also check `HistoryToolbar` search and dates. `core/util/usePaginatedQuery.test.mjs`
protects existing data on failure, concurrency, context changes, disposal and bounded
out-of-range page recovery. `process-loading.spec.mjs` exercises both Process consumers:
reopening, process isolation, late responses and recovery after errors.

`presentation.spec.mjs` checks browser-language startup, personal preferences and recovery
from a failed catalog download without reloading the page. `core/i18n/loading.test.mjs`
covers shared downloads, English fallback and obsolete responses; `authStore.test.mjs`
prevents an old session from changing the profile. `locale-catalogs.test.mjs` preserves
all generated catalog messages; `report-build.test.mjs` checks startup measurements by language.

`editor-toolbar.spec.mjs` also checks text editing, links and undo in simple fields on
mobile and desktop, preservation of existing references, tables and equations, and the
creation of code, checklists, tables and separators, and checked state after reopening
and reading. The simple toolbar does not offer attachments or equation insertion.
Native selections after Home and Shift+End survive until formatting; mobile and desktop
repetitions also check synchronization after key release.
The document authoring journey checks that clicking a paragraph targets its checklist and
preserves that checklist after saving and reloading.
Nested confirmations retain the requested Cancel focus during browser Back; Files tests
check that cancellation preserves the invalid draft.
Select all restores document focus after searching, replaces the complete body including
tables, and supports undo on mobile and desktop.
`editor-toolbar.spec.mjs` checks contextual toolbars for tables, links, images, cards,
agents, processes, code blocks and HTML objects on mobile and desktop: pointer and keyboard commands, direct targeting, cell merge/split, styles, language,
read-only restrictions and dismissal when switching documents.
The same suite covers text selections, headings and lists, toolbar formatting commands inside links
and cells, the rich clipboard, rejected or delayed cuts, native right-click and keyboard menus, no empty row and absent contextual
toolbars in read-only and viewing modes, with left-click opening links and card backgrounds on mobile and desktop.
`e2e/specs/editorial-html.spec.mjs` also checks table properties through the contextual toolbar,
real persistence and preservation after reload.
This journey also checks changing heading levels through the toolbar **Style** menu,
including persistence and reload.

`context-menus.spec.mjs` protects pointer and keyboard opening without a dedicated button, dismissal, changing
availability, recoverable errors and native menus on selected text. It also checks document
protection, terminal task states and opening a conversation without a custom context menu.
The suite also covers hovering submenus: crossing nested popups, switching siblings,
dismissal, keyboard focus, touch and disabled items.
Outside dismissal also covers the source area, stopped events and embedded frames while
preserving focus and the clicked control's action.

`document-group-move.spec.mjs` checks group order, descendants, rejection of the entire
selection without partial moves, retry and late responses after a session change. Its HTTP
boundary simulates the batch transaction; `app/document/tests/test_bulk_moves.py` verifies
atomicity on PostgreSQL. `library-root.spec.mjs` exercises Text and Data formats in the
shared library on mobile and desktop, without mounting the retired Dataset tree.

`attachment-rename.spec.mjs` checks name entry, recoverable errors and dialog dismissal
in real components. Its E2E journey checks Document renaming, reopening, renaming from
Files and preservation of the body, revision, identity and bytes on mobile and desktop.
Backend Document, Chat, Dataset and Process tests cover permissions and reading the single
name in `files` without rewriting Document metadata. The browser and E2E journeys also open
a cached file after a rename through another surface.

`document-flows.spec.mjs` covers dropping a document from the list and folder tree: a titled
link without moving the source, card conversion, saving, reopening and opening the target in
a modal. `galaris-links.spec.mjs` checks title lookup when pasting a document URI or URL, undo,
denied access and late responses.
`e2e/specs/document-links.spec.mjs` exercises both drag sources with real APIs, persistence
after reload, card/link conversion and preservation of library classification.
The containing document belongs to an agent while the private reference belongs to the user:
title lookup, cards and modals must resolve access to the target independently of the
containing document's agent. Library fixtures distinguish human and agent access; granting
human access to every fixture would hide this regression.
`galaris-links.spec.mjs` checks thumbnails and UUID copying by click and keyboard in reading
and editing on desktop and mobile, including old cards without a saved UUID. Copying neither
edits the document nor opens the target. `document-print.spec.mjs` preserves the thumbnail
and UUID in PDF rendering without a button or active card link.

`document-apps.spec.mjs` checks isolated HTML text contrast with fixed CSS colors and
light/dark panels. Switching themes on mobile and desktop does not restart scripts, clear
fields or emit content changes. Print journeys preserve readable styling and calculated values.
Exporting a form entirely outside the viewport also preserves its current values: capture
does not depend on iframe animation frames, which Chromium suspends offscreen.
Narrow document panels on a large screen keep form buttons reachable when scrolling,
including in WebKit, after resizing and in fullscreen. Closing the editor restores its
host container's own scrolling configuration.

`rich-text.spec.mjs` covers choosing a table preset from its context gallery, undo/redo,
switching and removing styles, fresh reopening, reading and printable rendering on desktop
and mobile. Columns, merged cells and captions survive; new rows inherit the presentation.
`core/util/tests/test_rich_text.py` checks that backend HTML normalization preserves all
18 combinations.
Theme changes adapt rendering without another edit or changing the HTML; reopening and
reading follow the active theme while printing and PDF retain the light presentation.
Find uses the same bar for `document` and `rich-text` profiles on mobile and desktop,
in fullscreen and read-only views: temporary highlights, navigation, reopening and intact
content. Replacement remains limited to editable content.
`document-dialog-navigation.spec.mjs` also checks the bar in document windows and after
navigation, without opening a nested search modal.

`document-print.spec.mjs` checks that PDF exports preserve process diagrams, their participants
and agent portraits. Images and cards have no active links while ordinary text links remain
usable. The scenario generates a real synthetic PDF for visual and link-annotation checks.

`equations.spec.mjs` exercises inline/block equations with real MathLive: input, editing,
cancellation, contextual actions, typing before/after, undoable deletion, reopening,
read-only and mobile views, draft isolation on content changes
and static exports with embedded fonts and no network access. `core/util/tests/test_rich_text.py`
validates their HTML contract; `app/document/tests/test_editorial_content.py` covers persistence,
revisions and permissions.

`document-figures.spec.mjs` creates charts in the document editor, edits their data after
autosave and reopening, and checks the SVG in the PDF snapshot on desktop and mobile.

`front/browser-tests/tiptap-preservation.spec.mjs` covers the HTML corpus through Tiptap,
serialization, reopening and reading: canonical references, tables and opaque HTML/CSS/JavaScript.
`front/browser-tests/resource-links.spec.mjs` covers Service and native URIs in both HTML
profiles: editing, reopening, agent selection, denial, retry and revocation before cached
preview reuse on desktop and mobile. URI, HTML and File Sharing API tests verify syntax,
source-domain privileges and private-file isolation.
The same scenario covers the Markdown reader and legacy editor; document import tests
verify opaque Chat locators survive conversion.
The browser verifies that a JavaScript calculator skips Three.js. A real scene exercises
its local loading in the isolated runtime, controls and a nonempty static capture, without
executing code in the editor's origin. `document-apps.spec.mjs` checks local substitution of
recognized CDN imports, import map aliases, and network blocking for other modules.
Document Source and its Chat focus scenario are retired;
rendered selection scenarios remain in `chat-document-workspace.spec.mjs`. Source for
`rich-text` fields remains covered by `source-editing.spec.mjs`, and `rich-text.spec.mjs`
checks its absence in documents and profile transitions on mobile and desktop. Prose between independent
static objects and inherited-color tables remain editable; shared CSS/script regions preserve
their source and ordering. Moving from object selection to text before typing preserves the
object. The table journey also checks that merge/split is available only for a compatible
selection. Existing editing,
attachment, voice, export and Chat suites retain their guarantees using Quasar controls.
Internal citation modals are covered by `galaris-links.spec.mjs` and
`process-references.spec.mjs`; these current contracts replace the old test expecting a
Goal citation to open in a browser tab.

`rich-text.spec.mjs` checks that the size chosen with an image handle survives the end
of the gesture, property changes, a fresh editor and reading: block, inline, wrapped and
table-cell images, enlarged or reduced. Reopening recreates the component; feeding back
its latest value does not exercise this contract. `e2e/specs/editorial-html.spec.mjs`
covers actual storage of that size and preservation after reloading the document.
The same suites protect actual left, center and right placement of block images: commands on
mobile and desktop, property changes, reopening, reading and persistence through real APIs.
Alignment buttons and default centering alone do not prove that commands affect images.

`document-resources.spec.mjs` distinguishes image selection while editing from direct opening
in read-only mode, with or without links. `document-apps.spec.mjs` preserves form input and
commands around a grouped HTML block; read-only viewing opens a fullscreen capture without
scripts or another save, on mobile and desktop.

`front/browser-tests/chat-home.spec.mjs` checks that the home screen and Conversations panel
include the same conversations, including older and empty ones. The former seven-day default
filter and its toggle are retired; search, pagination, error recovery and rejection of late
responses after filtering remain covered.

`app/memory/tests/test_process_references.py` covers Process and Run references:
independent access and revocation, bounded membership, concurrency and frozen run
diagrams. `process-references.spec.mjs` covers thumbnails, modals, link/diagram
choices, zoom and HTML round trips without injected UI.
`e2e/specs/process-document-references.spec.mjs` exercises the real API journey.
`internal-file-picker.spec.mjs` covers file and directory checkboxes with keyboard and
mouse input, preserving selections across navigation and searches on mobile and desktop.
It also checks fullscreen text and audio previews: closing a preview, including with
Escape, preserves the picker and its selection.
The attachment journey in `e2e/specs/chat.spec.mjs` completes a real thumbnail between pointer
press and release: the file remains selected and retains its URI after sending and reloading
in all three browsers.
`document-folder-collections.spec.mjs` protects collection readers
against late responses and checks access denial followed by recovery. The E2E journey
`document-folder-sharing.spec.mjs` covers stable links, insertion and reopening in Documents
and Chat on desktop and mobile, plus revocation for the agent.
`app/document/tests/test_folder_resources.py` also checks MCP reads of nested JSON, page
boundaries at 200, 201 and 405 placements, lossless reconstruction, repeated placements and
readable descendants below a denied parent.

`dataset-documents.spec.mjs` checks citation insertion without
membership writes or copies of existing files, preserving the formatted selection.
`file-browser.spec.mjs` covers opening by URI, denied access and retry. The attachment
collection excludes historical internal manifests; backend reference tests retain their
access, concurrency and replay guarantees. Former list attachment/detachment scenarios
are replaced by this contract. The merged menus
preserve web links, text selection and uploads in `galaris-links.spec.mjs`,
`mobile-editor-toolbar.spec.mjs` and `document-upload.spec.mjs`.
`galaris-links.spec.mjs` replaces the former link search scenarios with the shared internal
picker, including the reduced toolbar in the Memory form: preserved selected text and
formatting, undo, dismissal, error recovery and rejection after content changes.
Navigation and multiple selection remain covered by `internal-file-picker.spec.mjs`.
`agents.spec.mjs` covers inserted cards, avatars, link/card switching, saving without
injected UI and opening the complete agent card through its title in reading and editing,
on mobile and desktop; in read-only mode, the avatar also opens the card.
`galaris-links.spec.mjs` checks document card and text link navigation through a single
click in read-only views and Ctrl/Cmd+click while editing. `editor-toolbar.spec.mjs` checks
that a plain editing click selects the object and exposes actions without navigation. It also checks that
Task citations open and reopen in a modal without navigation in reading and editing modes.

`chat-document-workspace.spec.mjs` checks that document links and cards replace the Chat
document without changing pages, with back/forward history, saving before navigation,
access denials and rejection of responses after closing. The next message uses the document
displayed after navigation. `document-navigation.spec.mjs` and
`document-dialog-navigation.spec.mjs` preserve the Documents and dialog contexts. All three
suites also check **Open in a dialog**, preserving the source document and its independent
history while editing. In read-only mode, a card background opens its target directly in the
current context without a contextual toolbar.
`goals.spec.mjs` checks the same guarantee for Goals, preserving their actions and another
Goal selection already open elsewhere.
`document-resources.spec.mjs` covers repeated insertion and drag and drop of existing
attachments without another upload; the former insertion-hiding constraint is removed.

`app/share/tests` verifies exclusive configurations, isolation between resources and owners, read/write access and denial of resharing by ordinary editors. PostgreSQL migration tests cover Documents, Dataset and Process, all three principal types, global and team access, tombstones, replay after revocation and rollback of interrupted copies. Common frontend sharing scenarios also include Dataset.

`front/browser-tests/owner-select.spec.mjs` protects the common selector: owners remain reachable
through search and independent pages per team and type, short sections have no pagination, and current-user
identity, keyboard dismissal and read-only access work on mobile and desktop. Document filters
retain the type/identifier pair through one field. Process scenarios cover transfers, conflicts
and preserved drafts; HTTP tests reject out-of-scope transfers and ordinary editors while
keeping the former owner as an editor. The internal process E2E journey transfers ownership
and reopens the definition in the assembled application.
Team sections contain Agents then Users, preserving separate identities even when IDs overlap,
and repeating members belonging to several teams. Human membership HTTP tests in
`core/team/tests/test_authorization.py` restrict metadata to the authorized directory or self,
exclude deleted teams and retain team order.
The common selector also checks actual user and agent images and avatar reuse across
openings. `front/app/share/ownerCache.test.mjs` exercises the Documents, Dataset and Process
services: coalesced concurrent requests, five-minute expiry, independent copies, resource
and version isolation, session invalidation and retries after failure. The Process scenario
checks refresh on reopening after expiry without losing the draft.


`app/services/tests/test_action_authorizations.py` also checks that unconsumed legacy automatic
approvals are invalidated before execution, directly or through reconciliation.
`app/agent/tests/test_agents.py` rejects legacy approval settings in API writes.

`app/process/tests/test_definition_storage.py` checks Process-owned BPMN storage without
creating Documents, legacy content/history/grant transfer, retries and invalid-batch rollback.
Process definitions remain excluded from Document creation.
The Process E2E journey also checks that the definition is absent from the Documents
library before editing and executing it.

`tests/test_module_loading.py` checks required Task imports, several loading orders and injected
jobs, including Process refresh. The LLM embedding, Services search and Memory suites protect index
identity and fallbacks. Scenarios in `app/memory/tests/test_mcp.py` use `file_search`/`file_read`
for permissions, contact context and bounded reads; retired MCP wrappers no longer stand in for
the actual path.

`back/app/memory/tests/test_inline_content.py` covers native text transfer into SQL
and its immutable backup: exact bytes and replay, history/syntheses, rollback,
missing or changed sources, UTF-8/NUL validation and deletion.

`app/memory/tests/test_document_library.py` also covers legacy `form` documents:
listing and HTML filtering, reads, permissions and content preservation without rewriting.
`e2e/specs/document-refresh.spec.mjs` verifies redirection from `/memory/documents` to
`/documents` with the selection preserved, followed by refresh and sharing.

<a id="datasets"></a>

## Typed Documents and Data contracts

`app/document/tests/test_document_apps.py` checks that Data content writes notify readers
without revoking running HTML applications. Coalescing an access change with a content write
retains its invalidation; rollback emits no event. Independent permissions, revision-bound
consent and quotas remain covered. `e2e/specs/document-apps.spec.mjs` exercises two forms,
their writes and PDF export. `front/browser-tests/file-browser.spec.mjs` also checks browser
Back with invalid JSON: Cancel receives initial focus and preserves the draft, while discard
allows reopening the last saved content on mobile and desktop.

`app/share/tests/test_upgrade.py` checks Atlas interruption and recovery across more than
one batch of historical Processes, retaining agent/user/team grants and tombstones.
Document separation and Data conversion are covered by the two Document migration suites
below; historical ACLs are also reconstructed in `app/share/tests/test_sharing.py`.
`library-roots.spec.mjs` and `library-icons.spec.mjs` use the shared document library rather
than the retired Dataset screen.

`app/document/tests/test_typed_documents.py` checks the common library filtered by type,
one JSON identity, permissions, server rejection of invalid content and restoration of
exact bytes without restoring current metadata. Migration scenarios preserve contents,
revisions, authors, sharing and descriptions; replay does not restore revoked access and
obsolete projection placements cannot widen permissions. Collisions with an unrelated
Text document are rejected without content loss.

`core/dbadmin/tests/test_actions.py` uses the Rust binary and PostgreSQL to verify atomic
staging, schema prerequisites, resume without a delta, recorded revision criticality,
and retention of failure causes with secrets removed.
`core/dbadmin/tests/test_operator_guarantees.py` verifies that the active step is canceled
if the Rust driver or lock is lost. `test_postgresql_transitions.py` uses real Atlas to
verify source preservation and that a remaining final diff prevents startup.
`core/dbadmin/tests/test_dataset_guarantees.py` exercises typed keys, restoration,
rollback and a write-free replay on PostgreSQL. The coordinator scenario also verifies
mixed dependency order, protected deployment settings, and a post-commit refresh before
dependent Python effects. `core/authorize/tests/test_dbadmin.py`
verifies that convergence restores administrator grants without modifying custom roles.
`core/dbadmin/tests/test_registry.py` checks that all permanent datasets in the current
registry are compiled. `app/services/tests/test_system_services.py` checks standard description
upgrades, preservation of customized prose, and write-free replay.
`app/agent/tests/test_dbadmin.py` and `app/document/tests/test_format_migration.py`
exercise native actions. They check resume after the original delta is gone,
rollback when a receipt cannot be written, preservation of revocations, and
preservation of documents and their revisions.
`app/llm/tests/test_dbadmin.py` checks rejection of a contradictory charge,
attribution resuming after cost transfer, and trace preservation.
`app/llm/tests/test_user_attribution.py` checks multiple batches, write-once
attribution, and system calls that remain unassigned.
`app/llm/tests/test_initial_configuration.py` checks installation without
credentials, rollback after a late failure, and recovery without overwriting
a customized profile. `app/llm/tests/test_llm_profiles.py` checks missing
historical codes and preserves existing ones.
`app/document/tests/test_native_sharing_inheritance.py` verifies inherited and
effective grants after both Rust DbAdmin reconcilers.
`app/process/tests/test_dbadmin_participants.py` verifies recovery after an invalid
page and preservation of the frozen graph, existing participant lists, and external runs.
`test_typed_document_upgrade.py` reconstructs an old PostgreSQL schema and runs the real
Atlas/DbAdmin pipeline, including interruption between expansion and finalization, resume
and replay. All Text document source fields are compared before and after, except
the explicit type change and new columns: Unicode and application HTML, revisions,
manual summary, keywords, metadata, permissions, classification, provenance, URLs
and attachments. Attached file and archive bytes remain identical.
Columns added after 0.2.0 are actually absent before expansion; archival precedes copying
and a failed journal with the published 0.3.0 checksum remains resumable.
`make tests-upgrade` populates the previous binary with a Text document, permissions and
an attachment, plus a Dataset and its revision. It checks APIs and access denials after
convergence, repeated synchronization and restoration with the previous binary.
`test_independence_upgrade.py` also combines the historical Memory separation with
type unification. Restoration retains the original archive and current metadata.
The test also verifies retention of binary files referenced by historical revisions.
`front/browser-tests/typed-documents.spec.mjs` exercises the type menu and common JSON
editor on mobile and desktop: no creation before confirmation, retained invalid drafts,
JSON saving and reopening.

`document-navigation.spec.mjs` exercises navigation for both Text and Data. Former
assertions about a separate Dataset library and its Save button are retired: visits,
branches and failures now use common navigation coverage, while Data scenarios retain
JSON autosave and draft guarantees. Closing a dialog retains its local draft for reopening.
`dataset-navigation.spec.mjs` verifies historical redirects and `dataset-dialog.spec.mjs`
covers cards opened from Chat.

`test_obsolete_process_markers_do_not_override_dataset_deletion_rights` checks former
process markers through `data://`, aliases and Memory calls: permissions, versions,
writes, attachments and logical deletion with retained history. Ownership HTTP tests
also cover authorized deletion. The run-data scenario verifies that deleting such a
Dataset changes neither run variables nor its files.

`app/dataset/tests/test_ownership.py` checks transfers against live permissions and lock
versions, preserves content and access, and denies targets outside the management scope.
The frontend Dataset scenario preserves drafts during transfers and indents revisions;
`formatJson.test.mjs` protects numeric precision and string escapes. The Dataset E2E journey
checks transfers, reopening and returning ownership to the original owner.

`app/dataset/tests/test_datasets.py` also checks that native creation makes no Memory
projection and that historical aliases follow metadata, revisions, access revocation and
deletion. Historical Dataset APIs delegate to Data documents. Decision 0252 retires the
separate-library contract; content, permission, history and link guarantees remain
applicable to the common identity. Dataset
attachment tests cover live links, independent ACLs, conflicts, duplicates, detachment
without deletion and File Sharing listing. Former JSON editing tests in DocumentEditor
now use DocumentEditor with its Data contribution. HTML tests also read current native
values under their own live permissions.

`app/dataset/tests` covers the common codec, free JSON on every write, verified aliases,
permissions, revisions and restoration. `test_schema_removal.py` checks DbAdmin contraction
and replay on a populated synthetic database without losing content, history, ACLs or
attachments. `e2e/specs/datasets.spec.mjs` exercises the assembled editor. Memory and Process
suites preserve consent, concurrent quotas, access revocation, historical profiles and
engine integration. HTML input and
collection remain covered by document application tests.
`test_upgrade.py` reconstructs missing Dataset tables, historical document references and
the Process cycle added in the same delta. The real Atlas/DbAdmin pipeline must preserve
JSON, history, access, consents and quotas, then converge on replay, including after an
interruption between expansion and transfer. The scenario reproduces `42P01` before the
expansion policy fix.
`test_management.py` checks atomic replacement of agent/user/group grants, rejection of editor
and read-only resharing, stale versions, deletion and usage filtering before pagination.
The Dataset E2E journey exercises the same sharing component as Documents, discovers a Document
application and confirms deletion.
It also checks library selection changes, preserved search, confirmation of unsaved drafts,
mobile return navigation and creation from the list.

## Audio and provider catalogues

`app/audio/tests/test_audio_mcp.py` checks the optional `minutes` schema, rejection of invalid
durations before reading, and the actual MP3 sent to STT: full source without a limit, fractional
prefix, source shorter than the limit, cleanup and original preservation. Existing long-content
coverage also checks that a short prefix does not trigger a summary of the rest.
`test_audio_service.py` decodes generated MP3s to check duration, segment boundaries and early
decoding termination. YouTube caption selection follows snippet timestamps and retains captions
spanning the cutoff.

`tests/test_transcription_service.py` and `core/util/tests/test_http_multipart.py` protect
audio uploads from bytes or disk and handle cleanup after errors or cancellation.
`tests/test_audio_resource_discovery.py` covers public voice catalogues, cache isolation
between providers, expiry and retry after an outage.

<a id="processes"></a>

## Internal business processes

The convergence scenario in `test_native_bpmn.py` covers direct and nested splits through
ordinary activities, all six response orders and a single admission of the successor.
It also retains a legacy gateway case. The `ordinary activities can branch` journey in
`native-processes.spec.mjs` builds branches and their join through ordinary handles,
without adding a parallel block.

`back/app/process/tests/test_run_execution_state.py` verifies atomic functional data and
run receipts, idempotent replay, rollbacks and rejection of late writes after a terminal
state. Existing `test_native_bpmn.py` scenarios cover disjoint
merges, lost acknowledgements and files forwarded to child runs. Storage coverage also
checks that no Dataset/Document is created and that Process sharing and revocation apply
to variables and managed file bytes.

`test_run_observation.py` protects start and finish timestamps in the native run list.
`front/app/process/runTiming.test.mjs` checks that duration for both engines excludes
initial queueing, stops on completion and remains unavailable without a start time.

`front/browser-tests/process-loading.spec.mjs` verifies that the catalogue displays without
downloading execution views or waiting for agents and n8n health. Runs load only when their
process is expanded; sublists remain isolated and failed loads can be retried on desktop
and mobile. Pagination preserves server totals and independent pages; the global refresh
reloads open sublists without changing their page, as do run events and reconnections.
Returning from the editor preserves search, sorting, pagination and expanded processes
on desktop and mobile; switching users resets these preferences. Bursts during a slow load
trigger a single follow-up, and collapsing a list removes its live subscriptions.
Search, archive filters, descriptions and live counts work without opening run views;
late responses from earlier filters are ignored.
The editor catalogue excludes external workflows. The row and edit icon open the process without expanding runs;
the arrow area on the left expands runs without navigating, with keyboard access.
The external editor preserves drafts after failed saves, respects read-only access and
ignores late responses from another process. Delayed views can close and reopen on desktop/mobile.
The measurement scenario attaches module requests, decoded bytes
and display time without a fragile timing threshold. `e2e/specs/process-catalogue.spec.mjs`
creates a process from the catalogue in the production frontend build, reopens it and expands
five executions launched through the API. It checks that the mobile catalogue excludes external
workflows and that full agent profiles are not loaded.
`storeConcurrency.test.mjs` protects independent definition display and agent options surviving
a filter change.

`back/app/process/tests/test_catalogue_performance.py` measures authorized lists against
isolated PostgreSQL with five executions and forces the JIT compilation thresholds that
reproduced several seconds of latency. It checks the transaction-local JIT setting before
the actual reads for catalogues and run, metric, activity and occurrence inspections, and
verifies settings reverting after commit and rollback. Inspection fixtures discard their
ORM identity map so they perform real reads. The former two-second wall-clock assertion
is retired: it could not distinguish SQL compilation from pauses elsewhere in the test run.
Durations remain diagnostic, and a disposable mutation that enables JIT must fail the guard. Process
permission tests preserve denials, sharing and orphan definition exclusion; the access
filter optimization removes folder and attachment branches that these lists do not need.
Personal and administrative MCP lists reuse the SQL access selection and batched
summary projection for 10, 50 and 500 results, without hydrating private state or
checking each row separately. Scenarios preserve connection revocation and exclude
runs outside the delegated scope.
The same suite bounds SQL reads to three for pages of 10, 50 and 500 summaries linked
to scoped Tasks/runs, without loading private execution state or traces. It preserves
complete business JSON, ordering, archived labels and stored data, compares late changes
against detail reads and reopens a result committed by an independent session. The
catalogue E2E journey also verifies five summaries through the general API before and
after reopening. Existing MCP and HTTP tests retain revocation denials; their live
permission checks remain in place.
The same budget covers the general list handler: selection omits its five private JSON
columns while retaining public input/output and excluding an out-of-scope launcher.
The nine filters run with and without the projection. A detail read followed by a full
consumer in the same session retrieves the preserved private state.
`test_router_scope.py` also checks HTTP denials for this list without a session or privilege.

The HTTP content scenario in `app/topic/tests/test_service.py` actually traverses
asynchronous domain privilege resolution and reopens the same topic. It complements
service tests that do not traverse this handler.
`test_catalogue.py` protects combined pagination beyond 500 definitions, literal searches
and archives, distinct native/external run permissions, human waits and bounded SQL reads.
The transfer measurement compares the old full list with one page on the same synthetic data.

`test_run_observation.py` covers frozen participation, unused roles, inherited Process
ACLs, dedicated administration revocation and the wait/pause/resume/stop cycle. The
progress scenarios in `native-processes.spec.mjs` exercise commands on the same run,
stop confirmation, read-only access and removal of closed waits. The assembled journey
resumes a human activity after pausing, then receives its reply through Chat.

`front/browser-tests/native-processes.spec.mjs` exercises the execution diagram in the
Chat, definition and tracking dialogs and the shared detail content: active work, read-only
results/data, unexecuted activities and rejection of a late response after switching
nodes. The Chat journey also closes and reopens the run on desktop and mobile; its external
process scenario preserves input/output inspection.
Chat, catalogue and tracking reuse the same native dialog, including its header.
The real-time scenario checks the dialog's status, duration and cost, run-scoped events, updates during in-flight requests,
open details through the final result, reconnect and subscription cleanup on close.
Delayed accounting never blocks opening or progress, and late metrics from another run
are discarded.
The external scenario in `chat.spec.mjs` also checks the result updated through WebSocket,
privilege-limited actions, closing and reopening the shared detail view.
Process dialogs remain usable when another domain's screen cannot download.
`topic-detail.spec.mjs` preserves reads, errors, retry and dismissal for the other resource
types. `chat.spec.mjs` checks chronological process pages, reading position when loading
older runs and scrolling to new runs on desktop and mobile.
`test_native_bpmn.py` verifies permissions and inspection independently of global
pagination, including loop-body isolation and a 500-item limit.

The history scenario in `front/browser-tests/native-processes.spec.mjs` checks saved-revision
server pagination, retry after a page fails, and preservation of the editing draft while
browsing history. Restore and delete confirmations are exercised with cancellation and
server failure, preserving the draft. `test_native_bpmn.py` checks HTTP permissions,
protection of the current state, pagination excluding that state, and preservation of
existing runs after a saved state is deleted.

The v2 profile is covered by `test_typed_values.py` and typed scenarios in
`test_native_bpmn.py`: recursive transport, omitted nullable values, defaults, strict
types, XML round trips, local output, managed Dataset protection, idempotent integration
after a lost acknowledgement, conflicts and file URIs without transfers. All six orders
of three human branches admit one successor. REST uses a synthetic HTTP server and real
connections, preserving HTTP denials. Code-port tests replace only the remote runner and
check waiting, identity, refusal without a runner and physical stop confirmation; they
qualify no real system isolation. Components cover saved declarations, invalid drafts
and omission/null/false. The assembled typed journey uses an actual assignee, output form
and PostgreSQL, including rejection of invalid defaults at save time. Shared-pool guarantees
described below concern the historical v1 profile.

`back/app/process/tests/test_native_bpmn.py` exercises compilation, expressions,
actual Documents/grants/Datasets, Task admission recovery, human/orphan permissions,
FOR/WHILE, joins, stopping on the first error, debugger and current-content calls. Services and PostgreSQL
remain real; harness responses are synthetic. Lab campaigns admit and observe actual
Runs without external mocks. `front/browser-tests/native-processes.spec.mjs` mounts
actual components with synthetic HTTP responses for graph connections/keyboard,
read-only access, retained drafts and expected-revision saves. Existing Dataset/sharing
suites protect shared consumers. These suites alone do not qualify real harness/n8n effects.
`e2e/specs/native-processes.spec.mjs` exercises the assembled application: visual edits,
saving, actual Task admission, live completion, persistent Dataset and a Run graph that
survives later definition changes. APIs and PostgreSQL remain real; only the harness is
synthetic. URL-encoded pagination parameters are also exercised over HTTP with actual
authorization on Process and Lab routes.
Run values are checked in the variable cards. Former assertions on input, output and
operation-result JSON fields are retired: activity details now check statuses, read-only
instructions and the absence of those fields. The concurrent-event scenario checks the
open activity's final status after a late response.
The journey in `test_activity_controls.py` uses the actual scheduler, leases, Agent facade,
Harness client, MCP HTTP and PostgreSQL; only the remote Harness is synthetic. It covers losing
the remote result before the human reply, reconciling without another effect, a fresh turn
consuming the reply, a second question in the next Task, process pause, an engine restart and
exactly one final notification. Tests also protect old references, concurrent withdrawal,
rollback and a delegated activity that still exchanges messages in the launch conversation.

`app/process/tests/test_decisions.py` covers both IF branches for AI/code/human, human
authorization and receipts. `app/process/tests/test_llm_decisions.py` covers direct text and
decision calls without a Task, acquired-result recovery, cancellation and failures without
an implicit branch. A text IF prepared before the Rust renderer can resume without
Pydantic AI if its first call was never submitted. The test checks the unchanged request,
the original attempt and that rereading does not launch another branch.
It also covers single-call LLM tasks: selected outputs, delegated AI
and human lanes, no Task creation, recovery, cancellation and invalid outputs.
`graphEditing.test.mjs` protects explicit creation of the four task types and preservation
of processing when changing actors. `native-processes.spec.mjs` exercises the settings panel and processing/model selection,
catalogue retry, saving and reopening read-only. The original decision tests also cover
run-data updates from ordinary Python return values and the
real Monty worker: denied host/network access and bounded loops/memory exhaustion.
The Python broker test in `test_native_bpmn.py` uses the real Service facades and PostgreSQL
and substitutes the runner transport. It covers MCP approval, a revoked REST connection,
a foreign reference and receipt redelivery without repeating the effect. The direct REST and
Python scenarios verify that a locally rejected request never reaches the provider. The lost
REST reply scenario retains the uncertain intent.
`test_python_reconciles_n8n_insert_with_read_only_evidence` verifies a single insert, rejection
of missing, foreign, contradictory, or duplicate proof, the original connection, and a single
receipt across two workers. `make qualify-process-n8n` also exercises a lost receipt against
the real API of a disposable n8n 2.48.5 instance.
`make qualify-process-harness` executes a BPMN v2 activity through the Task scheduler,
the real Claude Agent SDK, and the Galaris MCP server on an isolated Docker network.
The model is deterministic. The cases verify valid and incompatible output, then read a file
through `file_read` and submit output through `process_activity_complete`. An enabled function
proceeds without additional approval. In On demand mode, the test verifies that the receipt
appears after approval, the same agent run resumes, and the revoked context rejects a late call.
The cancellation cases verify Claude has stopped, a late approval is rejected, and data is
preserved. If the first stop acknowledgement is lost, the Process remains in `cancelling`
until the harness confirms the stop. Process launch and read permissions are also checked.
Detailed results are retained under `artifacts/process-harness-qualification/`.
Chromium components exercise the three diagram choices. The BPMN plan tracks supervisor
and `runsc` qualification on a dedicated VM.
The file journey uses the CPython bootstrap, real storage and real MCP file tools.
It loses a broker reply and interrupts Task completion to verify a single creation
and use of the resulting URI by the successor. Local scenarios also cover denial
of a private URI, revocation after approval and an expired Python lease.
`test_worker_concurrency.py` covers independent slots and restarts the real worker
after its process exits against the isolated database. `test_python_supervisor.py`
injects a Docker outage that outlasts the first cleanup attempts and lost Docker
acknowledgements. `make qualify-process-python` exercises TLS, physical stop and the
broker's capabilities on the test VM. `test_python_runner_endurance.py` qualifies 112
calculations on that VM with four concurrent requests and measures time to the stop receipt.
The Monty case checks cleanup after a lost submission response.
The REST scenarios cover the assigned agent's
connection, revocation, expiry at fifteen minutes, and rejection of a stale call ID
or changed arguments. After a REST result is lost, run inspection still shows the
reconciliation blocker and the debugger rejects resumption if the sandbox stops
before the deadline.
Two PostgreSQL sessions exercise delivery of a late REST receipt. The second worker
sends no duplicate request, a concurrent run-data change is preserved, and the tracker
clears the active blocker when stopping completes with the original receipt.
The File Sharing scenario loses the broker receipt after an approved local creation.
The Services journal supplies the evidence needed to close the context Task, and the
test checks that a single file was created. Evidence from another agent, task, or call is rejected.

`test_n8n_qualification_maps_a_result_between_two_native_runs` uses
`back/bridge/n8n/tests/fixtures/qualification-cycle.json`, imported and published on a
disposable n8n instance. From the test container, `QUALIFY_N8N_URL` points to that instance
and `QUALIFY_N8N_TOKEN_FILE` names a private file containing a key with workflow and
execution read access. Two BPMN runs surround the n8n execution and verify its variable
transformation, denial for an unrelated agent, and admission after an early read.
Local tests also cover five loop levels and pagination over 505 occurrences.
Assembled Chromium journeys execute a code task, followed by a code IF or the human
False button in Chat for historical definitions. Component tests cover both handles and
preserved processing when moving between actors.
Actors survive XML round trips; human/agent type inversions are rejected. Coverage checks
the actual assigned agent and writable run-data access, human waiting, another user's denial,
deactivation, repeated replies and cancellation. Components build from Start,
insert through handles while retaining conditions, and filter compatible actors. Human drafts
survive network errors. Synthetic light/dark/mobile captures support visual inspection without
freezing presentation. The human E2E journey inserts through a handle, saves, launches,
answers from the assignee's inbox and checks that the Run resumes to completion.
Dragging changes agent/human assignments on release, preserves task types and flows,
refuses incompatible lanes, and cancels on Escape or edit revocation. The assembled journey
checks assignment after saving, reloading and launching.
Business JSON and attachments are shared by all tasks in one Run. Tests exercise File Sharing
reads/writes, stale revisions, preservation of parallel edits, human/agent access, loops and
isolation between Runs. Legacy schema, file slot and mapping assertions are retired with
those features; compilation verifies that they cannot create hidden requirements. Invalid
JSON drafts remain covered for editable Service arguments. The assembled human journey edits
run data, adds a file and verifies their preservation through completion.
Stopping on failure replaces the old retry/recovery checks: one attempt, no successors,
cancellation of active branches, preserved executor/child error codes and retained data.
Unexpected executor exceptions are covered too.

<a id="code"></a>

## Git repositories in conversations

`front/browser-tests/file-browser-code.spec.mjs` also covers `console://` repository
context menus in Files: checkouts and worktrees, pointer and keyboard actions, mobile,
retained unsaved buffers, denials and late responses. The open directory's menu is
available from the file area. `back/app/code/tests/test_workspaces.py` verifies
registration outside a conversation, deduplication and repository-specific access rights.

`back/app/console/tests/test_repository_listing.py` covers bounded SFTP discovery,
home-relative paths, worktrees, symbolic links and partial results.
`back/app/code/tests/test_workspaces.py` also covers owner-only discovery, HTTP denials
outside the discussion and explicit linking without starting the IDE.
`front/browser-tests/chat-code-workspace.spec.mjs` exercises opening from the list without
an agent message, keyboard and mobile use, retry, partial results and late responses.

`back/app/code/tests/test_workspaces.py` uses real PostgreSQL for exact grants,
deduplication, ticket expiry, revocation and changed-target refusal.
Console deployment covers management permissions, tunnel verification before publishing
encrypted parameters, rights changing during installation and URI preservation for unchanged
checkouts. A live session prevents changing its runtime. `front/browser-tests/console-recovery.spec.mjs`
covers direct deployment without a prior SSH test in the dialog, explained global configuration
blocks, retry, late responses and saving without returning or clearing the credential.
The journey through `ConnectionList` and its real form checks that Test and Deploy preserve
saved activation across unsaved changes, cancellation and reopening, for both active and
intentionally inactive Consoles.
Pane coverage also checks Galaris theme changes without an IDE synchronization API,
delayed responses and explicit navigation without replacing buffers. Native qualification
exercises file diffs and staged/unstaged views. Automatic maintenance selects only active,
configured external Consoles, verifies a current service even with live sessions, refuses
replacement with live sessions and preserves access parameters. Recognized remote failures report
their stage and reason; unknown reasons and private remote output are never echoed. Failures expose no secrets
and do not prevent checking other targets. `make tests-update` protects execution after
backend readiness and propagation of maintenance failures to `make update`.
Injected failures also require a private stage, command, exit-status and complete backend
startup log journal for source and release deployments: a first error followed by more
than 350 lines, multiple errors, stderr, redaction, nonfatal issues and collection,
filter or write failures. Diagnostic failures preserve the original exit status and
never fall back to raw output.
`core/tests/test_update_diagnostics.py` checks preservation of causes and useful
output without secrets, permissions, bounded retention and explicit fallback on storage failure.
The maintenance CLI must print the diagnostic path and continue checking other targets.
`code-executor/tests/test_deployment.py` checks orchestration with a simulated Docker boundary,
including Docker's requirement for a PID column in `docker top` and refusal to replace an
editor with active session processes. The controller requests `pid,comm` and compares process
names without their PIDs. The native suites below separately exercise actual code-server
and its mounts.
`make tests-code` also checks this `docker top` contract with real Docker on a disposable
paused container, rather than qualifying only the behavior of a test double.
`front/browser-tests/chat-code-workspace.spec.mjs` exercises the shared pane components,
retained unsaved iframe contents and sequence/room isolation with explicit IDE fixtures.
Existing Document scenarios protect their own journeys. `make tests-code` uses real
Bubblewrap mounts, Git and a synthetic SSH forge for worktrees, consultation, shared
identity, pull/push and a conflicting rebase. `make tests-code-browser` exercises actual
code-server for external changes and native save conflicts, then the real Console transport
to a prepared SSH target. Profile archives are restored with their drafts; failed backups,
concurrent maintenance and unsafe archives preserve protected data.
It also exercises ticket launch, scoped cookies, workers,
WebSockets and saving on the single origin behind real Nginx and Vite proxies,
through the Galaris gateway with real PostgreSQL in Chromium,
Firefox and WebKit, including expiry followed by cookie and WebSocket recovery without
replacing the buffer. Actual IDE termination checks saving in a recovery frame while
the original draft remains accessible. Pane coverage also checks backdrop cancellation
and confirmation before replacing the recovery frame again.
Revoked grants and changed targets stay denied. Firefox Markdown
preview is an accepted limitation tracked by a separate expected-failure scenario;
source editing scenarios remain fully blocking. Aggregate startup, update latency, memory and CPU measurements
are attached to the synthetic runtime results.
Execution artifacts record results; a catalogue entry does not
substitute for a successful qualification.

Start with business behavior and module responsibility. The suites below are entry points,
not exhaustive certification or proof that a live external account works. The
[September 10 review](../../../project/audits/2026-09-10-functional-tests.md) records replacements
and actual execution results. Keeping an effective test is a valid decision; there is no
quota of new tests per module.

For each change, state the affected guarantee and the guarantees to preserve, inspect their
contracts and tests, then select the least expensive layer that proves the observable effect.

## Media and acquired evidence

`chat.spec.mjs` distinguishes mobile devices from narrow desktop windows: Return inserts
a newline on phones/tablets, Enter sends on computers, and Shift+Enter retains its newline.
Android, iPhone and tablet touch profiles check uninterrupted input focus throughout
preparation, rejected preparation and sending, clearing after acceptance, and retaining a
new draft typed during sending. Chromium emulation does not qualify the software keyboard
on a physical Android or iOS device.

`chat-internal-attachments.spec.mjs` covers selecting internal files separately from
text, sending without text, retaining the draft after rejection and thumbnail cards
on mobile and desktop. The “internal image attachments” scenario in
`e2e/specs/chat.spec.mjs` checks real publication of a `file://` URI, alone or mixed with
a local image in the same message, and their cards after reload.
`test_native_resources.py` covers publication permissions;
`test_native_facade.py` preserves separate text and references in the journal and runtime.
`app/chat/tests/test_attachment_http.py` exercises the actual multipart endpoint: one or three TXT
files in one submission, an empty internal list or files mixed with an internal URI, persistence
and reload. Every file remains referenced in the agent prompt and readable through the file facade.
Malformed, non-string, excessive or inaccessible references are rejected before upload
storage and publication. This HTTP coverage includes form decoding, which the previous
direct Python calls did not exercise.

`tests/test_transcription_service.py` verifies that an empty ElevenLabs commit keeps the session
usable for the next turn. `app/voice/tests/test_engine.py` prevents that result from retrying
transcription or creating a round, message, or spoken reply. `front/app/chat/liveState.test.mjs`
covers removing its indicator without an empty message. These synthetic tests do not measure
real-call latency or STT hallucinations.
`tests/test_embedded_claude_voice.py` checks that the Task harness assignment leaves voice routing
to the realtime provider or to Pydantic AI for transcribed turns. The former Claude voice
pipeline cases are retired. `app/voice/tests/test_engine.py` and
`app/voice/tests/test_realtime_engine.py` still cover interruption and streaming transcription.
The immediate-cancellation-on-detection scenario is replaced by the guarantee
of pause → resume without text, or cancellation after a nonempty final transcript,
in batch and streaming STT. Tests cover successive detections, stale results and
hangup while paused. `test_audio_pacing.py` also verifies exact PCM and partial-frame
retention during pause on the real Chat, Matrix and Nextcloud tracks, followed by
resumption or discard.

These suites also cover partial transcription before commit, accumulated text across
long segments and correct utterance identity when speech overlaps a slow commit.
`liveState.test.mjs` verifies replacement of partial snapshots and the handoff to the
durable message without revival by late fragments. `chat-transcription.spec.mjs`
exercises the listening bubble, incremental literal text and final message on mobile
and desktop. These scenarios use synthetic provider events, not a live ElevenLabs account.

`app/voice/tests/test_turn_detection.py` runs the real Silero model on entirely synthetic
Flite speech at normal/attenuated volume, and on silence, hum, white noise and clicks.
Transport packet sizes vary without changing the signal. Segmentation tests inject a
classifier to preserve pre-roll and pause guarantees without calling constant amplitude
speech. `test_engine.py` covers listening during slow batch/streaming STT, retained late
text, no obsolete reply after cleanup, cancellation on hangup, bounded queue overflow and
earlier first TTS segments without text loss. The ElevenLabs test also covers 40 seconds
of speech or silence before the final commit and the following turn.

`app/voice/tests/test_audio_pacing.py` exercises the actual Chat, Matrix and Nextcloud
tracks with a shared synthetic clock: cadence without accumulated encoding or wake-up
delays, resumption without a burst after a stall, preserved PCM and timestamps,
interruption during pacing, and cancellation without frame loss. Drain-only tests did
not detect this drift. These measurements isolate the transport; they do not measure
voice-provider or real-network latency.

`app/voice/tests/test_realtime_engine.py` reproduces a suspended tool during barge-in:
interruption and subsequent audio proceed without waiting for its result. The same engine
checks provider cancellation, late events, ordered tools, preserved round authority,
bounded queuing, closure after failure, cancellation on hangup, and a single continuation
after results and authorizations. Providers and tools in these scenarios are entirely synthetic.

Durable audio revocation and deferred deletion are covered by
`app/voice/tests/test_monitoring_service.py`, `test_runtime_control.py` and `test_session.py`:
real PostgreSQL transactions, remote ownership, late teardown errors, resumed cleanup,
HTTP permissions and rejected late writes. `front/browser-tests/voice.spec.mjs` also
exercises hangup confirmation, retained content during cleanup, retries and late replies
after navigation. Audio transports and component APIs are synthetic; these scenarios
do not certify a real two-process audio call with an actual restart.

`front/app/chat/voiceCallPlayback.test.mjs` covers Android Web Audio output opening after
microphone acquisition, Chromium's required silent native WebRTC consumer, gesture unlocking,
late resumes, teardown and communication microphone processing. Pending or cancelled permission
must not open output prematurely. Previous local volume and media-mode preferences are ignored;
their persistence tests were removed with that retired contract. The Android scenario in
`front/browser-tests/voice.spec.mjs` sends a synthetic tone between two real WebRTC peers
in Chromium, measures samples sent to the output, and checks capture before output, absence
of an internal volume slider and release on keyboard hangup. An Android user agent selects the application path; this Linux test
does not certify physical Android volume buttons, Bluetooth profiles or PWA audio focus
on a phone.

`back/app/image/tests/test_image_mcp.py` covers image references as a URI, a list, or a
JSON-encoded list, temporary cleanup, and filenames matching the native format without
conversion or overwriting a neighboring file. The workflow in
`back/app/memory/tests/test_document_resources.py` generates a synthetic PNG, copies it as an
attachment, embeds it in a document, and checks reader permissions.
`back/app/llm/tests/test_native_image_generation.py` also covers an OpenRouter endpoint whose
available resolutions are narrower than the model's: after an explicit routing rejection,
one attempt uses the provider's default resolution with the same references and requested
aspect ratio. Both calls retain diagnostics; a second rejection or cancellation ends recovery.
Access denials, content rejections and ambiguous errors do not trigger another generation.
`back/app/chat/tests/test_native_facade.py` verifies MCP file delivery to a human, with and
without a Task, using independent PostgreSQL transactions: room synchronization does not block
its own receipt, and both bytes and the message remain readable. It uses `committed_database`;
savepoints sharing one connection would conceal this lock failure.

Document analysis belongs to `app.llm` and creates no business-process definition or run.
`back/tests/test_document_analysis.py` protects this separation, recovery of 500-page
batches without duplicate billing, cancellation, access control, scheduler progression,
and idempotent transfer of legacy technical runs.
The temporary preparation cache reuses conversions, rechecks access and disappears with
its workspace.
Parameterized HTML scenarios in `front/browser-tests/attachment-previews.spec.mjs` protect
the shared viewer for document attachments, messages and resource links: isolated interaction
under restrictive CSP, original-byte downloads, new tabs and small-screen reopening without
preview uploads. The former temporary HTML-copy/ticket contract is retired; Chat storage tests
also protect the round trip of an ordinary HTML attachment.
The same scenario connects acquired passages to a round without preparing bytes or starting
new inference, and checks agent/Task/URI isolation, obsolete versions and late receipts.
`back/app/dream/tests/test_conversation_memory.py` protects audio-only capture, attribution
and language, retries, revalidation before application and after capture (reads, recall and
graph visibility), and preservation of an independent source.
`test_acquisition_automation.py` blocks reacquisition of a forgotten fact from a late revision
of the same round while allowing corrected content.
`test_search_performance.py` also checks the per-page query budget for new conversation
provenance on 6,000 synthetic memories, without persistently caching authorization or
expanding the agent's private scope.
Queries with CTEs are included. The planner policy preserves connection defaults for
subsequent transactions after both commit and rollback. `test_memory_extraction.py`
checks that provenance added by LINK does not make a manual memory or an existing
document depend on that conversation evidence.

## Agent administration

`app/task/tests/test_galaris_isolation.py` verifies refused delegation to and from the identified
assistant, including renaming, administrative callers, inherited origins and already queued
Tasks before inference. Human requests and same-agent steps remain admitted.
`app/messenger/tests/test_contact_access.py` covers both transport directions, rooms, files and
invitations under none/team/all scopes. `app/agent/tests/test_default_agent.py` verifies maximum
installation permissions and preservation of later human restrictions during synchronization.

Agent is documented in [agent-admin.md](agent-admin.md).
`back/app/agent/tests/test_team_directory.py` protects the shared read-only directory:
empty and homonymous teams, current counts, overlapping human/agent IDs, literal searches
and filters, inactive accounts and soft deletions, fresh reads after removal, and pagination
without omissions after actual Harness history compaction. Real MCP server calls for the
internal and Hermes runtimes verify access without administrative delegation, conversation
exposure, argument validation and function revocation/reactivation on the same server.
`back/app/agent/tests/test_tools.py` traverses synthetic directories of 16 and 63 agents,
including small pages and an empty directory, after actual Harness history compaction.
It verifies every identity and URI, continuation to the end without omissions or duplicates,
and rejection of invalid parameters before data access. This replaces the sequential LLM
resolution check: the compact directory no longer resolves each profile's model;
that detailed read remains in `agent_get`.
`back/app/agent/tests/test_avatars.py` checks JPEG storage within 500 × 500 pixels,
proportions, no enlargement, EXIF orientation and transparency.
Its HTTP journey replaces a synthetic PNG over 8 MiB with a compact JPEG,
then verifies that an invalid replacement preserves the avatar and its revision.
`back/app/agent/tests/test_avatar_generation.py` checks human generation through the default
LLM profile, management permissions, unavailable models, and preservation of avatars after
errors or concurrent changes. The button journey in `e2e/specs/agent-admin.spec.mjs` checks
display and reopening with a synthetic provider; `front/browser-tests/agents.spec.mjs`
checks retry and late responses.
`back/app/agent/tests/test_agent_admin.py` protects CRUD without an HTTP human context,
manager scope, system services, human-only delegation, the exact 34 functions and live
revocation on a mounted MCP server. Direct calls without Processes cover valid images, uncertain provider
outcomes, revocation, changed profiles, late avatars, deletion and authorization replay without resubmission.
`back/app/process/tests/test_dbadmin.py` verifies targeted purging of obsolete avatar workflows,
including jobs and events, while preserving business processes and settling waiting Tasks.
`e2e/specs/agent-admin.spec.mjs` checks creation and two successive portraits displayed after
Vue navigation without a full reload, a renamed title and refusal after revocation,
using a synthetic provider.
`front/browser-tests/agents.spec.mjs` delays an older catalogue response, then verifies
that it cannot remove the current catalogue's portrait and that its temporary URL is released.

`front/browser-tests/agents.spec.mjs` also exercises the agent form during a harness
switch. An active task prevents any write, including when other tasks are paused.
Closing the dialog preserves paused tasks. When paused tasks are the only blockers,
confirmation terminates them before saving. The journey also covers switching with
no blocking tasks and preventing a save when the blocker check fails.

The synthetic `back/app/lab/planner_boundaries_corpus.json` contains 24 granularity cases:
ordered collections, partial recovery, unknown sizes, small batches, complex coherent tasks,
forced PLAN, explicitly requested written plans and clarification. Import it with
`scripts/import_lab_reference.py --corpus planner-boundaries --install`.
`test_reference_corpus.py` checks authenticated import, persistence and contracts.
References are semantic examples; `acceptance_by_case` distinguishes empty plans,
fragmented coherent tasks and missed collections. Quality requires real inference and
reviewing actual plans, beyond these model-free tests.
`back/app/lab/tests/test_evaluation.py` rejects an output without a brief or executable
steps, or mixing a plan with clarification, as a critical failure. Generation and review
success fixtures therefore contain executable plans.
`back/tests/test_protocol_inference.py` reproduces a provider `response.failed` containing
an empty tool call: the inference and its trace remain failed for both streaming and JSON
responses, instead of accepting the tool call as a plan.

## Task organization and planning

`back/app/agent/tests/test_conversation_dispatch.py` protects conversation-only preanalysis
gated by Decision configuration: exact references, answers versus progress, independent new
launches, incomplete context, failure and cancellation. `back/tests/test_decision_workflows.py`
uses real profile resolution and durable conversation inference, replacing only provider HTTP.
The controller scenario in `back/app/harness/tests/test_conversation_prompt.py` checks prompt
injection, attachments and executor responsibility without analysis. These tests measure
neither semantic quality nor latency with a real model.

`back/app/task/tests/test_execution_scope.py` checks out-of-scope writes rejected before any
effect, a cause distinct from invalid arguments, MCP delivery to the model with and without
a checkpoint, and success after a sourced amendment. The external-evidence test in
`back/app/harness/tests/test_execution_evidence.py` prevents forging this diagnostic as native
evidence. These journeys use synthetic models; they do not qualify a real provider's
compliance with the instruction not to retry.

`back/app/agent/tests/test_planner_collections.py` covers repeated work: small mechanical batches
of up to five known items in one leaf without discovery or replanning, decomposition of
substantial work or oversized/unknown batches, one Task per collection item,
bounded waves, Dataset inventory validation with access rights, rejection of incomplete or
ambiguous lists, progress and recovery after reload without replaying successful items.
The PostgreSQL journey preserves the frozen inventory even if its Dataset changes later.
It covers native `data://` creation and verified old Document aliases, without requiring
delivery of an internal inventory. `app/dataset/tests/test_datasets.py` verifies rejection
of creation without JSON before effect, followed by a corrected call without extra resources
or a substitute HTML Document.

These scenarios also cover requested durable closing actions after error or blockage:
report execution without resuming dependencies, retained overall failure, reloads,
idempotent wake-ups and an updated report after manual retry. `test_planner_service.py`
covers a closing action that itself fails. `test_document_retrieval.py` verifies document
name discovery without semantic recall or body passages, including pagination and ACL denials.

`back/app/agent/tests/test_task_organization.py` protects organization selection in the
existing inference, waiting without execution, expiry and late answers.
Its PostgreSQL scenario covers two organization clarification rounds followed by resumption,
rejecting older replies; another case protects answers received during delivery.
`back/app/task/tests/test_scheduler.py` checks that these failures finish without automatic
retry from routing onward, retaining diagnostics and releasing the lease.
`back/app/task/tests/test_work_tracking.py` checks PostgreSQL milestone recovery,
concurrent writes, revisions, ownership, pauses, idempotency and checkpoint preservation,
including an execution checkpoint between reading and updating progress.
These tests also check persistence and justified reopening of optional omissions, rejection
of skipped required milestones, and progress over applicable milestones only.
`back/app/agent/tests/test_executor_lifecycle.py` checks that an explicitly blocked required
milestone prevents success and automatic retry while preserving the report and costs;
a rejected or omitted optional note does not fail the main reply.
`back/app/file_share/tests/test_resource_service.py` checks complete snapshot exports containing
historical markers, both creation and replacement; abbreviated content supplied by the model
is still rejected on writes.
Import the synthetic `task_organization_corpus.json` with
`scripts/import_lab_reference.py --corpus task-organization --install`. Its eight cases
complement fifteen routing boundaries; real-model comparison measures decisions and
latency without certifying complete mission execution.

<a id="workflows"></a>

## Cross-domain workflows

`front/browser-tests/memory-3d.spec.mjs` exercises 10,000 synthetic nodes and 20,000
relationships in 3D. It checks spatial group coverage, opening a group
into a canonical item, filters, keyboard interaction, 3D retry after WebGL context loss, agent changes,
and delayed thumbnails capped at native pixel dimensions. Eight-leaf cases hold the first
page until an empty scene has initialized, protecting fit on data arrival and keeping
opened groups open. The first pixel of movement and the orbit preserve an off-center
node's screen position; returning restores the initial camera pose. A left-button round-trip drag remains an orbit around the pressed
object without opening it; only a stationary click opens. A left drag starting on the
background translates the graph with the pointer without changing orientation, from
the fitted overview or a rotated view, including after zoom on desktop/mobile with left and right buttons.
Screen movement follows the mouse without accelerating near nodes;
returning restores framing and release stops movement.
Navigation passes a node and
continues through empty space with buttons, wheel and pinch. Wheel zoom keeps an off-center
thumbnail's center under the pointer when approaching and retreating without rotating,
also follows the pointer over empty background and restores a stable overview at maximum retreat.
Native preview size is
checked before passing its plane; remaining visible after passing is no longer a zoom
constraint. The frame counter verifies rendering stops at rest. The real HTTP
journey `e2e/specs/memory-graph.spec.mjs` preserves positions and filters after reopening
in 3D. `app/memory/tests/test_graph_state.py` protects independent cameras and rejects
invalid coordinates.
`front/app/memory/graph3dCamera.test.mjs` uses a Three.js projection to check that wide,
tall and deep graphs remain fully visible, centered and fill desktop/mobile viewports,
including at large coordinates; empty and single-node graphs keep a finite camera pose.
Desktop/mobile cases protect the first page appearing while the next one is pending,
preserved navigation, retry after an error, known directories on opening, loading their
files when approaching and reopening them. A link with an endpoint
behind the camera stays absent until fit. `graph3dChildren.test.mjs` checks bounded
concurrency, cursors, complete pagination of nearby directories, stopping subsequent pages
outside the view and discarded stale responses. `graphRefresh.test.mjs` protects merging
differences, unchanged records, concurrent responses and confirmed deletions. Desktop/mobile
journeys check periodic refreshes and reconnections without clearing the scene, preserved
cameras, title changes without new placement, temporary failures and removal on access denial.
A directory of 501 files exercises two pages, retry, reopening and background file additions
and deletions. The catalogue's `graph_hierarchy` test uses the actual resource services, child pagination, filters and
sources that disappear or lose access.
Catalogue tests also verify root titles persisted from the Service label, the scheme fallback,
repair of old titles and preservation of custom names.

`front/browser-tests/async-views.spec.mjs` covers deferred loading of a real editor,
typing elsewhere while waiting, closing before the response, reopening and retrying
the loader without losing the draft, on mobile and desktop. A failed module download
remains explicit without forcing a full-page reload. `provider-resources.spec.mjs`
preserves the chosen model when its form arrives after the tab transition.
`memory.spec.mjs` requires one search and one filter read when initializing the
selected agent on the Memory page.

`back/tests/test_api_read_cost.py` opens and reopens Documents through HTTP with 1 then
1,000 revisions: fresh current content without materializing history, readable older versions
and bounded pagination. It also measures identity, Agents, the library, owners and Goal
cycles, then checks denials after manager reassignment and role removal.
`app/messenger/tests/test_contact_access.py` checks `services.management_scope` at direct-send,
room and incoming boundaries, immediate revocation, connection isolation and independent
human rights. `test_mcp_routing.py` also covers internal requests, denial before Task creation
and both agents' scopes.
`app/agent/tests/test_management_scope.py` covers scope invalidation on writes, role changes,
transaction boundaries and after the response; `core/user/tests/test_refresh_session.py`
covers combined account/session validation, legacy tokens, expiry, revocation and UserToken.
`make tests-release-check` executes publication scripts with real Git and synthetic scanner/API
boundaries. `make tests-dependencies-audit` covers nested project discovery, development
dependencies and Dockerfile pins, unfixed findings, thresholds, newly uncovered files
and scanner/registry errors while retaining other results. Run the real report with
`make dependencies-audit`, independently of publication checks.
The command test uses real Git and the reporter, a synthetic scanner and synthetic
registry metadata: uncommitted changes are included, ignored data and symlinks are
excluded, package scripts never run, and timestamped caching covers expiry, forced
refresh and concurrent writes.
Publication scripts reject missing, failed, cancelled, stale or fork Security evidence; the latest result is
selected, the exact commit is archived and source findings stop image builds.
`tests/test_release_publication.py` checks that publication depends on this gate and uses
the qualified commit. Functional failures do not prevent publication; image scans also reject
HIGH/CRITICAL vulnerabilities without an available fix.
SSH VEX scenarios separately reject missing proof, wrong image/version/CVE, expiry
and lost raw findings. Actual Trivy scans and header-payload verification complement
the synthetic boundaries. `make tests-executor` now exercises the shipped SSH image,
including its real interpreter and Unix permissions, rather than another Python distribution.
`core/user/tests/test_security_unit.py` retains an entirely synthetic token issued by the old
python-jose library to verify compatibility after moving to PyJWT. It also reproduces an HMAC
signature forged with a DER public key and requires rejection even when HS256 is allowed.
Application verifiers retain their fixed algorithm lists and private secret; no Trivy exclusion
is added for this vulnerability.
`core/user/tests/test_token_management.py` exercises real HTTP routes: personal and MCP
token management restricted to web JWTs, rejection of UserToken even for administrators,
no mutation on denial, owner isolation, and blocked UserToken-to-JWT conversion through
`keep-alive` or role switching. The web journey retains creation, listing, updates,
revocation and renewal; ordinary API calls remain available.
The same suite rejects API tokens for accounts, passwords, avatars, MFA, dismissed
help, default roles and LLM/voice preferences, including administrative routes.
Web password changes remain available and revoke the old session.
`core/user/tests/test_user.py`, `test_help_dismissals.py`, `test_mfa.py` and
`app/llm/tests/test_personal_speech.py` preserve the web journeys for these settings.
Cycles remain readable when the tracking Document is missing, while detail still reports the error;
`app/goal/tests/test_goal_runner.py` also checks owner and referrer restrictions.
These synthetic SQL budgets are not production latency measurements.

`app/dataset/tests/test_list_performance.py` verifies permissions, UTF-8 sizes and checksums
of lists without loading JSON contents, plus revocation when reopening the list.
`app/memory/tests/test_search_history_budget.py` protects shared-document search: preserved
read/write permissions, bounded query counts and no materialized revision history.
`app/services/tests/test_catalog_sql_budget.py` checks batched MCP catalogue reads, inherited
function modes and immediate application of a disabled connection.
`app/task/tests/test_tree_performance.py` exercises pause and resume of a tree against a real
database, preserving other waiting reasons and leaving completed tasks unchanged.
Lab comparisons retain ambiguity checks with a page-size-independent query budget in
`app/lab/tests/test_comparison.py`. Vector searches remain exact; duplicate counts and pages
share their computation within one SQL snapshot.
`app/memory/tests/test_vector_read_cost.py` compares results with a known synthetic vector
corpus and verifies owner isolation. `app/task/tests/test_list_plan.py` compares buffers
for the same page over 20,000 tasks, with and without the temporal indexes, exclusively
inside the ephemeral database.

`app/browser/tests/test_network_permissions.py` covers durable permissions per agent/origin,
text and button responses, denials, renewed questions after deletion or expiry, concurrent SQL
sessions, connection priority, mixed DNS, filters and managers' HTTP rights.
It also verifies public mode without questions, global inheritance and agent overrides,
returning to per-site requests, explicit denials and preserved local-network blocking.
The public default for new installations and preserved policy on existing instances, including
those without a saved parameter, are verified through two consecutive synchronizations.
`app/browser/tests/test_mcp.py` verifies that content and screenshots distinguish a local
configuration block with no request created from an actual pending or denied permission,
with explicit recovery guidance.
`browser-executor/network-proxy.test.mjs` uses Chromium and synthetic servers to verify POST,
redirects, owner isolation, HTTPS certificate validation, WebSockets and revocation.
`front/browser-tests/permissions.spec.mjs` exercises the per-agent dashboard, search beyond the first
page, Service filtering combined with state filters, the Service → functions hierarchy, deactivation and
reactivation without losing the selected Service, inherited and denied MCP rules and selected toggle
positions, one-time answers without permanent grants, contact decisions and retry on mobile and desktop.
Former withdrawal confirmations are replaced by the On request toggle; action-review tests retain
dialog backdrop dismissal. Former tab scenarios are replaced by
preserved actions and late-response isolation between agents. `services.management_scope` is visible
read-only or editable according to privileges, including retry and reset to default.
`app/connection/tests/test_connections.py` covers human global delegation, valid choices, local
persistence and protection of unrelated settings.
The same backend suite checks all-sites consent, revocation, filter priority, local-network
isolation, and French, Chinese, and the instance's default language.
Historical single-site agreements are not broadened; earlier questions are replaced before
collecting consent for all sites.
`app/services/tests/test_action_authorizations.py` checks permanent consent per function and
connection, resuming the original action without replay, and subsequent execution without a question.
For every registered external Harness provider (Hermes, DeepSeek Harness, Codex,
Claude Agent and configured OpenAI Messages) it also checks action-type consent, separate runtime and capability
scopes, reuse in another context, revocation, and changes of configuration, assignment, manager and
policy version. Browser scenarios `action-authorizations.spec.mjs` and `permissions.spec.mjs`
cover the choice and revocation.
These scenarios also cover **Always deny**: permanent function or action-type denial, no new
question in another task, withdrawal and blocking of approved actions that have not started.
Chat projects the decision even when the question predates this option. Network denials,
including all-sites denial, appear alongside approvals and can be withdrawn. All-sites denial
takes priority over public-access mode.
`mail-inbound.spec.mjs` and `bridge/mail/tests/test_inbound.py` also verify permanent denial
of email processing: no body read, Task or new approval request for the next email.
They cover following the exact Task from Reception on mobile and desktop with Task read access,
recovering a receipt admitted without a Task, failed prefetch and selecting the source account
when multiple mailboxes are connected.
The assembled `tool-authorizations.spec.mjs` journey verifies actual blocking and withdrawal
on mobile and desktop. Review dismissal uses its accessible button; component scenarios
retain Escape and backdrop-dismissal coverage.
The internal Harness is explicitly excluded from these runtime consents.
It also covers concurrent claims, non-repeatable denial, expiry, quotas, context or configuration
revocation, explicit approvals, and file preconditions. Permanent consent rejects changed MCP configuration,
including changes between call preparation and creation of its question.
Expiry scenarios compare a late answer, another invocation and reconciliation:
each releases a real waiting task without dispatching the action. Cancellation and timeout
after native tool dispatch preserve an unknown outcome and prevent replay.
`app/voice/tests/test_conversation_service.py` verifies that approval or denial received
before a turn suspends remains queued and wakes that turn once it enters its waiting state.
`app/services/tests/test_action_authorizations.py` also checks that `voice_call_stop` arms
hangup without approval by default, while preserving an explicit Ask or Blocked rule;
after one-action approval, the same operation cannot be replayed.
`front/browser-tests/execution.spec.mjs` checks on mobile and desktop that this wait
produces no false failure in Chat or the shared result, before the activity refresh
and after reopening. Resumption clears the wait and real errors remain visible;
`runtimeState.test.mjs` covers the transition between attempts.
`bridge/hermes/tests/test_executor_history.py` simulates a remote run disappearing at
resumption: the wait ends in error without replay, preserving recorded effects and costs.
A copy resumes after one-action or permanent consent only if the observed source
is unchanged; changing the function mode does not discard its precondition.
Real HTTP routes reject a system runtime token without its context, accept a valid
context, reject a revoked context, and preserve independent MCP clients.
`app/connection/tests/test_function_modes_migration.py` exercises Rust DbAdmin with
PostgreSQL and Atlas from either a legacy or an already-expanded schema. It verifies
Mail audit rollback, receipt recovery, and preservation of denials and later choices.
`bridge/mail/tests/test_dbadmin.py` verifies recovery of a historical Mail journal after
a later encrypted-receipt page fails. It preserves completed deliveries and newer
authorizations, and refuses links from another connection.
`front/browser-tests/system-services.spec.mjs` checks the three choices at each level:
a connection override deselects the global group without blocking it, and a global
choice returns this connection to inheritance, including after reopening on desktop and mobile.
It also checks immediate choices during a delayed response, ordered persistence,
independent rows, rejections and lost responses after commit, connection changes,
and reopening while saving.
`app/connection/tests/test_connections.py` verifies that this combined save is atomic,
preserves other connections and capability kinds, rejects a limited manager, and rolls
back both effects after a commit failure. Global API calls without the reset option
continue to preserve local overrides.
Saving triggers no catalog rediscovery. Effective search stays filtered and indexes
newly visible functions on the next request (`app/services/tests/test_tool_search_service.py`).
The assembled journey in `e2e/specs/tool-authorizations.spec.mjs` delays a real API
response, makes successive UI choices, reads back the policies and exercises their MCP effects.
`app/harnesses/tests/test_runtime_control.py` checks suspended calls, lost claim replies and
restart without re-execution. Mail and Process workflows check permits before effects and
reconciliation after an unknown outcome.
`bridge/mail/tests/test_inbound.py` drives an MCP read through message-owned consent,
Task suspension and a new attempt: HTTP tracking without 404, no read before consent,
denial and registered-waiter checks. DeepSeek qualification also runs Landlock against
two writable mounts: workspace writes succeed and writes outside it fail.
The same qualification reads a file outside the workspace through the actual native `read`
tool without mutation consent, and refuses that read after revoking its run context.
Mail MCP scenarios reject `has_attachments=false` before IMAP and an empty flag mutation
before requesting consent; `true`/`null` filters and explicitly clearing a flag retain
their normal paths.
`bridge/mail/tests/test_browser.py` also verifies administrative discovery of excluded folders
without message reads, with denial outside the management scope or without connection editing rights.
`front/browser-tests/connections-loading.spec.mjs` covers folder checkboxes, saving, returning to
all folders, errors, empty selection and late responses after switching mailboxes on mobile and desktop.
`bridge/mail/tests/test_common_authorizations.py` also checks archiving the accepted MIME
in Sent, repair after an IMAP outage or lost APPEND response, and no second SMTP submission.
`test_imap_client.py` covers Message-ID readback and deduplication of an existing provider copy.
The common authorization scenarios cover Chat/journal decisions, concurrent calls, denial of
other users and opposite decisions, idempotent DbAdmin linking of older rows, and continuation
with the exact MIME without SMTP at decision time. `e2e/specs/mail-approval.spec.mjs` exercises
common approvals and denials from both interfaces as well as historical Mail approvals,
including journal details and actions on mobile and desktop.
Only external transports and the runtime continuation are synthetic.
`app/process/tests/test_common_authorizations.py` exercises real MCP transport and transactions:
pause, revocation, workflow changes, continuation after Task completion, lost replies,
and precedence of a terminal callback over revoked observation.
`bridge/deepseek_harness/tests/test_runtime_authorizations.py` exercises runtime HTTP routes
for agreement, denial, revocation and cancellation, without restarting the SDK.
`make tests-harness-runtimes` exercises the embedded Codex, Claude, Hermes and DeepSeek SDKs
with synthetic model and external transports: no effect before agreement, denial, resumption
of the exact call, and MCP continuation. This qualification does not prove a deployment.
The Claude image probe also checks that the scheduler resumes a Task after a `SIGKILL`
between document creation and receipt delivery, recovering the original URI with a single
creation. See [Claude Agent](../components/claude-agent.md).
For Codex, Claude Agent and DeepSeek Harness, the synthetic model waits for five concurrent
calls and checks each execution identity. The gateway scenario in
`app/services/tests/test_action_authorizations.py` covers Task, run and attempt attribution,
missing or conflicting contexts, and revocation of a single run. The lineage test in
`app/llm/tests/test_call_lineage.py` preserves the admitted attempt when a Task is retried.
Scheduler and Agent façade tests cover both configured and blank limits.
For Codex and Claude, cancellation is exercised while authorization is pending:
the subprocess must have exited before `stopped`, late approval has no effect and
the same context does not restart. `test_runtime_control.py` also verifies that repeated
stops preserve cleanup, including after an SDK-internal cancellation or a peer wait.
The scenarios also check tool names, arguments, results, identities and failures for
Codex, Claude and DeepSeek; Hermes retains its native history. Task projection and
reconnection tests preserve bounded, redacted previews without changing effect receipts.
`execution.spec.mjs` exercises reading and keyboard reopening at 390 and 1280 pixels;
the Task scenario in `e2e/specs/chat.spec.mjs` crosses WebSocket, reload and completion.
The synthetic transport delays the DeepSeek authorization response: the test waits for
the suspended state before answering and cancels any active workers if it fails.
`test_runtime_adapter.py` sets an HTTP idle deadline shorter than human waiting:
immediate headers, MCP and native keepalives, late agreement and denial, a single call
and no effect before agreement. SDK qualification also exercises the real MCP client
against the SSE response, with one effect after continuation and none after denial.
Services diagnostics use successive synthetic HTTP/SSE servers and check catalogue bounds
without executing its functions. Each server starts with a reset SSE shutdown flag, which
the library retains at the test process level.
The Rust Chat and Deep paths block Pydantic AI imports during approval and recovery.
Qualification checks the receipt, delivery, and absence of duplicate effects.
Reopening a historical transcript retains opaque fields from the exact attempt
without sending another provider call.
`e2e/specs/document-authorization.spec.mjs` crosses the real Chat controller, internal harness,
MCP, persisted approvals, Task scheduler and Documents: creation on request, continuation
after approval and an update to the same document by a background Task with another approval.
It also checks creation and update denials, reopening while waiting, lease release,
no effect before approval and preservation of the initial content. Only model responses
are deterministic; decisions use the Chat buttons and effects are read back from the
database in an isolated stack.
`e2e/specs/tool-authorizations.spec.mjs` checks agreement and denial, reopening, keyboard use,
explicit approvals and blocked functions in the assembled application at 390 and 1440 pixels.
`front/browser-tests/action-authorizations.spec.mjs` covers the permanent choice with its explicit
scope, all three languages, keyboard use, mobile layouts, and retry after an HTTP rejection.

`app/task/tests/test_agent_run_trace.py` protects generated argument activity without a
visible result, run isolation and preserved receipts. `activity.test.mjs` and the silence
scenario in `front/browser-tests/execution.spec.mjs` verify the warning after inactivity,
its removal when motion resumes, and its absence during declared waits or unavailable reads.
The warning does not interrupt execution.

Recovery scenarios in the same file verify the manual command, errors and refusals,
duplicate-click prevention and late-response isolation after Task, run or attempt changes
and reopening. `app/task/tests/test_call_recovery.py` covers the durable command, versions,
HTTP permissions and delivery only by the current lease owner.
`app/harness/tests/test_call_recovery.py` verifies call closure before recovery, preservation
of completed effects and the original budget, and refusal to interrupt an active tool.
The silence journey in `e2e/specs/chat.spec.mjs` exercises the assembled conversation,
real PostgreSQL, scheduler and internal harness with a synthetic provider: current attempt preserved,
the same Task, call closure followed by guided recovery and a durable result.

`app/conversation/tests/test_service.py` also protects human Pause, Stop, Resume, Restart
and Reply now commands: exact attempts, preserved inputs, suppressed unfinished answers,
immutable stopped rounds and refusal to resume uncertain effects. Harness tests verify
that Reply now bypasses dispatch and exposes no tools. The real components in
`front/browser-tests/conversation-control.spec.mjs` cover keyboard use, duplicate clicks,
retryable errors, permissions and late replies.
`front/app/chat/liveState.test.mjs` and `front/browser-tests/chat-recovery.spec.mjs`
protect removal of stopped responses, including late fragments and reopening, while
preserving human requests, pauses and responses whose stop was refused. The previous
expectation of a reopenable stopped response block is retired. The two control journeys in
`e2e/specs/chat.spec.mjs` exercise real Chat, PostgreSQL, scheduler and harness with a
synthetic model provider, including reopening, removal after stopping, a new request and
automatic continuation after posting a supplement. The pause-and-post regression preserves
both inputs, including a post received while pausing. Reply now remains covered at the
API/harness boundary; its Chat button has been removed.

Provider admission is covered by `app/llm/tests/test_provider_scheduler.py` and
`tests/test_inference_lifecycle.py`: priority, protected places, shared model/native-call
capacity, live changes, queued stop/pause/deadline, voice transcription under load and
released capacity after cancelling native transcription or image generation. The transport
test in `tests/test_protocol_inference.py` measures journal commits, preserves large Unicode
fragments and retains early reasoning cancellation. `front/browser-tests/provider-autosave.spec.mjs`
covers saving 0, reopening, validation and preservation of other settings.

`tests/test_provider_admission_context.py` exercises PostgreSQL, the real queue and a
synthetic HTTP provider: Tasks from the same round retain independent rotation,
runs without a Task or round retain their owner, and direct dialogues keep their
protected capacity and text/voice identities. Each journey covers both durable
inference and direct text calls.
Process, server-owned source, agent, restored requester and authenticated user
ownership use the same scenario. Traces preserve the requester for non-subscription
calls; a server-owned source derived from a round remains background work.

`back/tests/test_embedded_claude_lineage.py` uses the OpenAI-compatible agent API in
JSON and SSE modes with both embedded harnesses. The scenario checks the result,
the requester-scoped session, a single stream ending, and the match between provider
receipts and the Task’s dispatch and execution attempts.

The journal and streaming checks include
`back/app/agent/tests/test_reasoning_guard.py` (irregular fragments, replayed snapshots,
no false positive on a fragmented word) and `back/app/incident/tests/test_capture.py`
(distinct attempts, historical keys, diagnostics after rollback, enrichment without duplicates
or disclosure in MCP results). The same file's conversational recovery scenario requires
durably persisted `SUCCEEDED` before marking the round's LLM/tool incidents as recovered.
Other runs remain untouched; approval waits, interruption, supersession, lease loss,
cancellation, failure and uncertain delivery do not produce this mark.
The gated-provider protocol test checks that SSE text and supervision arrive before
generation ends. A dedicated regression checks that the last fragment is flushed without
another provider event, including during the throttle interval.
`app/llm/tests/test_stream_performance.py` measures emitted bytes and SQL statements
over large synthetic contexts, bounds trace memory, and checks slow supervision,
terminal immutability and separate wakeups. `front/browser-tests/stream-progress.spec.mjs`
covers Unicode deltas, catch-up and late events; `storeCatchUp.test.mjs` preserves every
fragment in a burst with one projection and discards buffered rendering on disconnect.
Consecutive delta batching is compared with sequential processing for Unicode, empty
fragments, reasoning, tools, costs, errors, duplicates, gaps, snapshots, resets, attempts
and stream completion. Incoming events and already published projections remain immutable.
`front/app/task/aiResult.test.mjs` preserves block order when merging long traces,
including missing messages, changed tool stream identifiers, and mixed legacy and identified
messages. The Chat journey requires a fragment to be visible before completion.
`storeCatchUp.test.mjs` also checks sharing only unfinished control reads, retrying
failures, and isolation across navigation, reconnection, session changes and call
transitions. The browser preserves fresh messages and drafts during slow reads without
duplicating command requests.
Retention tests prevent a late observation from restoring an
expired trace. `test_editorial_html.py` preserves content and revision after rejected mutations;
`app/image/tests/test_image_mcp.py` keeps private URLs blocked and guides the caller to the
canonical URI without contacting the image provider.

Contextual help on business screens remains visible until explicitly dismissed,
permanently stored per account and help key. Familiar screens and the Preferences
menu have no help. The Lab explains its philosophy on its landing page only;
`lab-access.spec.mjs` covers this distinction and the incident journal without help.
`core/user/tests/test_help_dismissals.py` proves persistence, account isolation and
idempotence through the real API. `context-help.spec.mjs` covers closing, acknowledgement,
reopening, existing preferences, errors and retries, late responses and account changes
with real Vue/Quasar components. Domain catalogs own the text; translation changes
never reset an acknowledgement.

`front/browser-tests/client-config.spec.mjs` covers Codex/Claude Code configuration from
user tokens: available profile selection, copying without secrets, incomplete profiles,
permissions, empty/error states, reopening and late responses with real Quasar components
on desktop and mobile.

`back/tests/test_profile_gateway.py` keeps Task, model or run references in external-client
tool results as content on OpenAI and Anthropic profile APIs: completed streams, preserved
models and no correlation inferred from text. `test_anthropic_api.py` and
`test_call_router_lineage.py` preserve managed-runtime correlation.

The API token name is frozen in LLM traces. `test_profile_gateway.py` covers Messages,
Chat Completions, Responses, embeddings and decisions, including rename/deletion, unnamed
tokens and alternating web sessions. `test_inference_lifecycle.py` verifies worker propagation
without inheriting another call's token. `front/browser-tests/llm-calls.spec.mjs` covers
display and historical or agent-linked calls.

`tests/test_llm_call_trace.py` also covers Responses providers that finish function arguments
only in a `done` event: a missing suffix is added once, separate calls remain separate and
a contradictory prefix is rejected before effects. The scenario traverses the real proxy
and Pydantic AI SDK.

Task activity during tool-argument generation is covered by
`app/harness/tests/test_message_fragments.py` and `test_executor_streaming.py`:
durable progress without a fabricated tool result, timeout for silent streams and empty
deltas. The progress scenario distinguishes text, fragmented reasoning and actual tools:
reasoning fragments do not force one save each, while block completion stays immediate.
`app/agent/tests/test_message_contracts.py` retains one `tools_used` occurrence per invocation,
including fragmented messages and repeated calls to the same tool.
`app/task/tests/test_run_events.py` checks the same confidential-argument and result
redaction in live previews and serialized Task snapshots, including `task.update`.
Complete snapshots preserve large business payloads without mutating their source.
The Chat tool-inspection scenario checks details live, after reload and after completion,
without exposing its synthetic secret.
`app/dataset/tests/test_datasets.py` verifies editing from a partial JSON read, LF/CRLF/CR
line endings, preservation of adjacent content, revision conflicts and access rights.
`test_inference_lifecycle.py` uses PostgreSQL to ensure polling, lease renewal and
journal writes do not transfer full requests; recovery scenarios and
`test_protocol_inference.py` preserve event order, errors and accounting.
The same scenario requires zero queries during a silent interval, then notification-driven
delivery; it covers multiple readers and a commit between reading and waiting.
`core/tests/test_commit_notifications.py` checks commits, savepoints and rollbacks.
`tests/test_scheduler_wakeups.py` checks wakeups after durable mutations, retry deadlines
and idle queues without scans even while periodic maintenance keeps running.
`app/task/tests/test_scheduler.py` protects discussion priority over calendar and Goal work,
including age, fairness, delivery context, fast resumptions and reserved interactive capacity.
`test_task_service.py` checks trigger provenance through new calendar subtasks and delegations
without losing their own data.
It also checks round admission while a Chat update locks its Room, without
periodic recovery. The serialization scenario in
`app/conversation/tests/test_service.py` uses simultaneous claims on separate
connections and preserves the successor's inputs.

These scenarios also cover graceful shutdown during dispatch, history, attachments and Task
preparation, and repeated lease expirations without exhausting the actual failure budget.
Confirmed checkpoints are retained; stale tokens, uncertain or unreadable journals and delivery
without a receipt cannot trigger replay. Persisted Messenger receipts are linked without
resending. Harness cancellation, checkpoint and interruption suites verify history recovery
and the absence of duplicate effects.
`test_runtime_cancellation.py` also uses a real FastMCP server/client: cancellation before
or after an effect keeps the call pending; idempotent recovery precedes another model
decision, preserves arguments and identity, and skips completed results from the batch.
A non-idempotent mutation without a receipt remains blocked.

Document structure (#168) is covered by `back/app/memory/tests/test_document_structure.py`:
one memory companion per attachment, mandatory image-description persistence, deterministic
projection without models, recursive folder visibility derived from readable documents, and
separate personal classifications. Scenarios use PostgreSQL, including concurrent connections
and stale Dream replay. `memory.spec.mjs` checks open-view invalidation and rejection of a
response started before access revocation.
The same scenarios cover attachments whose document has no graph reference:
canonical source access and revocation, Dream text/PDF/image/video acquisition,
preserved revisions and recovery without recreating that reference.

The [12 September campaign](../../../project/audits/2026-09-12-functional-regressions.md)
strengthens Process admission and recovery, media billing and delivery, evaluation
publication, sessions, resource limits and DbAdmin synchronization. Reproduced defects
are linked to behavioral scenarios and executable mutations in `project/regressions.json`.

Deferred loading is also covered by `select-lifecycle.spec.mjs` (close/reopen, late responses,
saved selections and permission revocation) and `e2e/specs/deferred-tabs.spec.mjs`
(Connections/Authorizations tabs against the real API and DB, selecting agents and preserving
filters when returning to a tab, on mobile and desktop).
The latter also reproduces a late Documents library response while the next page loads:
automatic selection must not cancel navigation.
E2E repetitions share an isolated database: created references use unique labels, and scenarios
use search and pagination to retrieve their data. The local `internal` driver, when its
definition is available, does not trigger supervisor status reads. Other drivers remain
inspected, including the network driver shared by Codex, Claude and DeepSeek runtimes.
Unavailable driver metadata does not hide supervision or recovery after an error.
Selectors without a search input use native paging and arrow navigation, then Enter
once the exact option is active, including virtualized options. Each popup closes before
the next opens; titles remain selectable beyond the first 500 entries.
Mobile page actions dismiss an optional navigation drawer even when it appears late.
Dismissal handlers are scoped to those actions and removed before subsequent dialogs.
The real REST Service journey checks built-in/custom grouping through the Connections
metadata endpoint, alongside credential redaction. Its backend authorization scenario
preserves that classification for readers with or without Service administration privileges.
The role-isolation journey follows legacy Dataset links to the Data document library with
the Document privileges assigned by DbAdmin during migration. Its synthetic agent has a
valid avatar so optional missing-image reads cannot mask unexpected authorization failures.
`app/agent/tests/test_selection.py` checks avatar reads for scoped authenticated readers,
outside-scope rejection, team catalogue access and denied uploads/deletions.
`app/process/tests/test_dbadmin.py` covers retirement of the obsolete avatar and
catalogue-refresh workflows. Business processes stay intact and linked tasks resume.
When no task needs to resume, Rust settles authorizations in the deletion transaction,
preserves existing receipts, and checks current state after a concurrent update.
The session-race journeys exercise page-owned Document invalidation subscriptions and create Memory and
Document resources through their owning APIs before delaying authentication on the first direct load.
`front/core/user/authStore.test.mjs` also protects an explicit login from delayed storage
events belonging to the previous account. `front/app/console/storeConcurrency.test.mjs`
checks that guest navigation never starts Console availability reads, preventing a loop
of unauthorized requests and session refreshes.
Document scenarios in `front/browser-tests/galaris-links.spec.mjs` also run in WebKit:
a modified click must open the correct reference even when native caret movement
rebuilds the link. `document-browser-history.spec.mjs` then exercises visits through
the library, dialogs and Chat.
`front/browser-tests/document-topics.spec.mjs` interleaves an editor update with
an ownership transfer: the list must reconcile after the operation.
`app/document/tests/test_document_read_performance.py` uses two real sessions to check
that a concurrent save cannot separate native text from the revision already loaded,
including reads requesting an explicit current revision.
Before a deliberate reload, they wait for
the relevant HTTP responses. `e2e/page-errors.mjs` retains JavaScript and network errors;
it excludes a native WebKit XHR error only when cancellation of that same request is observed.
Its wait tracks completion or failure events for requests in flight, then the requests
triggered by their responses until that sequence finishes. It excludes Socket.IO long polling
and also covers navigation immediately after sign-in.
On full navigation, requests from the departing document no longer participate in
this wait: a request started during replacement can disappear without a completion
event. Errors remain observed and requests from the new document are tracked.
Credit journeys await each visible result; they do not await quota reads cancelled on
provider changes, while retaining error observation for those requests.
Push tests cover eligibility, deduplication
and the durable effects of provider responses (success, removed subscription, refusal and
unavailability), using a real DB.

| Workflow | Guarantee | Main evidence |
|---|---|---|
| Message → task | Source request and attachments survive an incomplete summary; context supplements them without downstream history. Redelivery retrieves admitted work without duplicating or rewriting it | `back/app/messenger/tests/test_journal.py`, `back/app/conversation/tests/test_task_admission.py`, `test_task_objective.py`, `test_service.py` |
| Dossier approval | The prompt preserves the chat language; the authorized participant can answer numerically without an LLM round, or use an interpreted choice; DbAdmin repairs legacy recipients without approving | `back/app/dream/tests/test_topic_classification.py`, `back/app/messenger/tests/test_service_incoming.py`, `front/app/chat/services/chatService.test.mjs` |
| Task → conversation | A durable completion delivers once and survives reload | `back/app/conversation/tests/test_service.py`, `e2e/specs/chat.spec.mjs` |
| Activity and recovery | The round's terminal result takes precedence over attempt errors; unavailable choices do not revoke selection and a new search permits recovery | `back/app/conversation/tests/test_monitoring_service.py`, `front/browser-tests/execution.spec.mjs`, `front/browser-tests/topics.spec.mjs` |
| Choices loaded on demand | Empty agent/topic selectors load nothing before opening; cancellation, agent changes and closing do not create false errors; actual failures remain visible and a new search allows retry | `front/browser-tests/filter-loading.spec.mjs`, `front/browser-tests/goals.spec.mjs`, `front/browser-tests/topics.spec.mjs`, `front/core/api.test.mjs` |
| Process → waiting task | An authenticated callback releases the wait; duplicates and late events preserve the outcome | `back/app/process/tests/test_recovery.py`, `test_worker_concurrency.py` |
| Process → human → messaging | Private internal or external request, plain JSON reply converted to typed values, file-only message with source URI, retried delivery failure, rejection of another sender or a late reply; unrelated messages never complete the activity. An AI activity waits without an auxiliary Task, resumes even after an early answer, and preserves user holds; historical waits are retired, duplicates stay idempotent, and the Dataset and final message are preserved | `back/app/process/tests/test_human_messaging.py`, `back/app/process/tests/test_activity_controls.py`, `back/app/harness/tests/test_conversation_prompt.py`, `e2e/specs/native-processes.spec.mjs` |
| Document → file → agent | Content, revision, canonical URIs and ACLs agree across readers and writers | `back/app/memory/tests/test_editorial_html.py`, `back/app/file_share/tests/test_resource_service.py`, `e2e/specs/editorial-html.spec.mjs` |
| Datasets and document compatibility | Shared library, Text/Data creation and type filtering, native `data://` identity, exact JSON source and errors without extra resources/revisions; independent rights/history, copy/restore and conflicts; legacy aliases and invalid drafts preserved. Data journeys use the common Document editor | `back/app/memory/tests/test_dataset_documents.py`, `test_document_library.py`, `back/app/dataset/tests/test_datasets.py`, `front/browser-tests/dataset-documents.spec.mjs`, `e2e/specs/dataset-documents.spec.mjs`, `e2e/specs/datasets.spec.mjs` |
| Interactive document HTML | Ordinary HTML forms using shared Datasets, viewer ACLs and personal revision-bound consent; revocation, unapproved cross-Dataset copies, JSON validation and quotas across workers; editable prose and usual toolbar, without a document Source view; static print/PDF with resource filtering; isolation, WebRTC, bridge saturation and late responses | `back/app/document/tests/test_document_apps.py`, `front/browser-tests/document-apps.spec.mjs`, `e2e/specs/document-apps.spec.mjs` |
| Restart / concurrency | Stale workers cannot replace current owners; ambiguous effects are not blindly replayed | `back/app/task/tests/test_active_lease.py`, `back/app/harness/tests/test_checkpoint.py`, `back/tests/test_durable_concurrency.py` |
| Lost tool acknowledgement | An SSH command remains unique after a lost response and PostgreSQL reload; MCP timeouts after effects block replay; retry preserves the journal | `make tests-recovery`, `back/app/harness/tests/test_ssh_checkpoint_recovery.py`, `back/app/harness/tests/test_execution_evidence.py`, `back/app/console/tests/test_durable_operations.py` |

<a id="domains"></a>

## Application modules

`app/harness/tests/test_conversation_interrupt.py` interrupts a real Pydantic AI agent
during blocked generation and checks that an already started tool finishes exactly once.
`test_conversation_prompt.py` covers wiring through the actual controller and retention
of the draft in its trace. Conversation integrations preserve bursts of messages, reject
a foreign lease and distinguish resumption before effects from consumption after effects.
`app/services/tests/test_mcp.py` distinguishes authorized functions missing from a run from
mounted functions in EN/FR, without exposing denied functions. The aggregate server test
in `test_mcp_loader.py` verifies that discovery observes the actual run server.

`app/services/tests/test_tool_arguments.py` preserves required-argument, type and nested-object
validation after removing unknown keys from a closed schema. The loader's MCP tests cover
this correction for the internal and Hermes runtimes without changing structured output or
exposing ignored values. Authorization and Services journeys preserve approval before
effects, revocation and credential rotation for corrected calls, including external tools.
`app/harness/tests/test_execution_evidence.py` verifies that the warning reaches a real
Pydantic AI agent and its checkpoint without executing the effect again.

`app/harness/tests/test_runtime_cancellation.py` resumes a real Pydantic AI agent after
approval or denial while preserving arguments and updated instructions. Compaction preserves
calls awaiting retry and mutations reject omission markers (`test_agent_history_compaction.py`,
`app/file_share/tests/test_resource_service.py`, `test_mcp_paths.py`). Delegation checks
document grants before creation (`app/memory/tests/test_document_sharing.py`);
`app/task/tests/test_collab.py` preserves the identity of equally labelled children, waits
for their results before success and consumes results once during concurrent wakeups.
API authorization decisions also resolve Chat choices already being processed
(`test_action_authorizations.py`), and replies preserve their language (`test_native_facade.py`).
Document journeys exercise native photos in the sandbox, retry after denial and cancellation
of loads from an older revision (`document-apps.spec.mjs`).

`app/conversation/tests/test_service.py` covers repeated conversational stops of active,
successful, and failed Tasks: terminal results, causes, and revisions are preserved, and
agent scope remains mandatory. `app/services/tests/test_mcp_loader.py` distinguishes remote
HTTP 403 responses from local denials in French/English diagnostics, without changing the
effect error category or exposing provider URLs or response bodies.

`app/harness/tests/test_execution_evidence.py` lets a real Pydantic AI agent continue or stop
after MCP errors, without forced termination or repeating effects on resume. The same
journey covers exceptions, explicit failures in JSON text or structured data, argument-warning
envelopes, and text diagnostics accompanying sparse error JSON. External outcome claims
never prove rejection before an effect. `test_agent_history_compaction.py` also bounds
large collections and new results exceeding the context, preserves pagination controls,
and leaves original results and failed-call arguments intact; previews carry a marker
rejected before writing. Forged instructions from an MCP copying the Galaris error schema
cannot replace its verification instructions.
`test_runtime_guards.py` preserves their error visibility. SFTP writes into missing directories
and confinement within the home are covered by `app/file_share/tests/test_path_normalization.py`.
Observed errors return to the agent; interruptions without a response still require reconciliation.

`app/agent/tests/test_dispatcher_contacts.py` and its entirely synthetic corpus protect the
additive `contact_infos` list: emails, international phones and Unicode separators,
French/English addresses, postal blocks and messaging identities. Negative cases cover
dates, prices, order references, malformed emails, generic links and routing directives.
One message combines two emails, three phones and five addresses. Tests also exercise human
routes without LLM calls, AI `END` results, forced and inferred Task routes, visible HTML
text, coordinates beyond 500 characters and historical result readback. They impose no
unstable CI timing threshold and do not prove universal postal coverage. Formats cover fifteen
phone countries, extensions, Matrix relay links, explicit handles, short links and vCards.
A deterministic generator checks five hundred messages against expected extraction, normalized
keys, Unicode offsets, non-overlap and determinism.

`app/contact/tests/test_discovery.py` follows the real Dispatcher, port, queue and database:
owners named in history, creation then enrichment, ten coordinates on one contact, known manual
coordinates without LLM calls, ambiguity, invented owners, AI sources, coalesced rounds,
interruption, expired leases, between-call checkpoints and human edits. Forgetting cancels old
observations. `tests/test_contact_inference.py` crosses actual profiles, SDK and durable text/native
decision lifecycles with only provider HTTP replaced. `app/dream/tests/test_contact_reconciliation.py`
covers canonical fusion and reference rewiring, homonyms, unresolved identity, thresholds, agent
isolation, replay and stale decisions. The router also protects journal reads by privilege and
agent management scope. Dream-panel browser tests use its functional `DREAM_EDIT` and
`DREAM_CONFIG_ACCESS` privileges and retain saving, failure recovery and read-only behavior.

The September 16 dispatcher contract is covered by `test_dispatcher_planning.py` and
`back/tests/test_dispatcher_inference.py`: a human round produces `EXEC standard` without an LLM
call, AI peers retain their limits, and frozen v1 inferences remain reloadable.
`test_conversation_prompt.py` and `test_executor_streaming.py` verify that successful responses
without tools or with repeated wording trigger no judgment or retry, while the executor can
still admit work. Old tests of action/artifact rejection and wording comparison are retired
with those constraints. `test_action_guard.py` retains execution-error recovery and idempotent
delivery guarantees; `test_scheduler.py` checks that a legacy guard verdict no longer bypasses
the checkpoint requirement after an effect.

`test_conversation_protocol.py` blocks a launch derived from invented dialogue before
effects, preserves the actual human reply, and allows explicit quotations. Filter tests
in `test_conversation_context.py` cover stream chunking and code blocks;
`test_conversation_prompt.py` checks that delivered and saved text stays in the current
turn. `test_runtime_instructions.py` inspects Chat and Responses payloads.
`app/conversation/tests/test_process_admission.py` checks persisted Process permissions:
replies without launches, exact inputs, multiplicity, recovery, concurrency and late decisions.
`test_process_start_events.py` checks separate input preparation per Start
Event, resuming a preparation in a later turn, and rejecting another start
with the same values. Chromium run-panel tests edit the selected start’s
inputs and start the same run.
The `test_activity_controls.py` scenarios retain the complete question, human reply,
resumption and next-activity journey.
The following change adds each provider's capability matrix and distinct application of
EXEC standard, EXEC high and PLAN. `test_dispatcher_inference.py` proves persistence
of a single-choice Task decision without an LLM call; `test_registry.py` protects historical
decision recovery. The Lab checks the same pairs through `test_contracts_and_passes.py`.

The synthetic `back/app/lab/dispatcher_boundaries_corpus.json` corpus, imported with
`scripts/import_lab_reference.py --corpus dispatcher-boundaries --install`, contrasts separately
recoverable batches with single documents, coupled chapters, coherent websites, and small
mechanical batches. It replaces the old wording assertion that always preferred EXEC high when
uncertain. Version v2 contains 15 cases, including collection-level objectives without an item
list or count: notebook migration, library restoration, and a corrected archive scope. PLAN is
expected when these requests imply distinct deliverables to discover. Counterexamples retain
EXEC for one synthesis from discovered pages or a small mechanical rename after listing files.
Import creates a new v2 dataset without overwriting v1 campaigns; this corpus changes no
dispatcher prompt. `test_reference_corpus.py` verifies authorized import, persistence, and contracts;
these tests do not measure model routing. Compare before/after prompts in the Lab with the same
model and repeated runs, inspecting missed PLAN choices and unnecessary PLAN choices separately,
especially for single documents.

The durable dispatcher matrix covers FR/EN and Chat/Responses with the real SDK, an isolated
database and only provider transport simulated. An output without a route followed by a valid
correction retains both outputs in the journal, but only the correction determines language
and effort. AI peers retain their no-retry policy: an invalid output produces `END` in the
context language. A valid output missing optional fields retains the historical `standard`
and `en` defaults. Readback returns the same validated result without another call, with costs
and lineage for every physical attempt. This does not qualify real accounts or multiple
competing objects within one provider response.

`back/app/agent/tests/test_prompt_tree.py` verifies that the document revision policy reaches
Task, text and voice executors, including with a custom personality and without a loaded skill.
The same guarantee covers direct URI use and actual authorization states.
It also covers guidance to use relevant memories and personal or library skills without
loading the full guide into the foundation. The `core/params` tests cover canonical sources
and preservation of customizations when a packaged default changes.
The judgement scenario in `app/goal/tests/test_goal_runner.py` checks that the configured prompt
reaches inference and that resetting it restores the default. The scenario in
`app/lab/tests/test_evaluation.py` checks that each new tracking dataset copies that value
without changing previous datasets. Parameter authorization checks and the shared prompt-editing
journey also cover this setting in **Preferences → Instructions**.
`app/conversation/tests/test_task_objective.py` verifies delivery to objective preparation
without imposing an unrequested browser method. The authorization-wait scenario in
`app/task/tests/test_agent_run_trace.py` also verifies, in the database, that resumed success
or failure clears old request UUIDs from current data while preserving the historical attempt.
This proves instruction delivery; it does not measure a model's editorial quality after
successive updates to the same document.

`test_plan_derives_intermediate_and_final_delivery_policies` also verifies that the generation
schema requires executable-step fields while historical plans remain readable. Lab checks
every leaf's tools, including inside groups: with a supplied catalog, a leaf without tools or
with an unavailable function cannot qualify. These checks prove neither model choices nor
business effects; real-model comparisons retain outputs and criteria separately from
deterministic tests.

`back/app/lab/tests/test_executor_outcomes.py` protects useful effects: the effective inventory,
valid native arguments, matching tool receipts, refused writes, causal order, revisions and
retained contributions, exact JSON values and no unnecessary creation. A real DB/SDK scenario
requires a failing verdict despite a judge score of 100% when the requested effect is missing.
`test_reference_corpus.py` imports and reads the 24 synthetic FR/EN cases and six decision
controls through authenticated HTTP contracts. These distinguish an unmade human choice,
an already recorded decision and a prerequisite fact to read before asking;
`test_synthetic_datasets.py` preserves generation. The
eight transfer scenarios add new wording and an unavailable prerequisite; two resumption cases
preserve a human reply received after older tracking. Import preserves
`goal_referrer_type`; explicit Goal Task cases receive the cycle contract, without injecting
it into other Tasks, conversation or voice. `app/goal/tests/test_goal_runner.py` also protects
delivery to real Tasks with a human or agent referrer; `test_referrer_wait.py` exercises waiting,
reminding and resuming.
`test_complete_referrer_journey.py` traverses Goal creation, scheduling, dispatch, the
internal harness, native MCP tools, the Chat journal, the human reply and final judgement
on isolated PostgreSQL. Only the model provider HTTP response is scripted; durable
inferences and accounted calls remain real. FR/EN cases cover an immediate reply, a reply
after reminder and pause, and permission revoked after tool advertisement. A fourth
journey covers a confirmation requiring approval: outsider rejected, manager consent,
reconciliation worker, checkpoint resumption and exactly one send. A fifth reads the
Goal revision through `file_read`, resumes after consent to update tracking, and checks
the persisted update before judgement. The failed-cycle journey exhausts its reminders
while the Goal stays active and verifies that a new cycle receives the answer while
preserving the original failure. It also checks the acknowledgement and final outcome
in the Chat journal. Agent creation uses its normal service and
mandatory connections. Assertions
inspect persisted effects: rejected outsider, duplicate reply admitted once, no completion
while waiting, at most one reminder, no documents beyond description/tracking, and no new
cycle after completion. This test does not measure spontaneous model choices or exercise
the browser. The
[comparison protocol](lab-reference-corpus.md) separates these guarantees from model behavior
and semantic quality.

Unless qualified, `test_*.py` files are in `back/app/<module>/tests/` and browser specifications
are in `front/browser-tests/`.

| Module | Behavior and risks | Suites to retain or strengthen |
|---|---|---|
| Provider usage and credits | Read windows, budgets and balances with provider privileges, without exposing credentials; display additional ChatGPT credits alongside subscription windows without a balance gauge; preserve units, account/key scope, zero and overages; show no gauge without a ceiling; display no Fireworks balance or usage panel; refresh and ignore obsolete responses; mask stored keys, retain omitted keys and explicitly remove each key after confirmation; deactivate a provider when its required key is removed; preserve input after errors; encrypt, replace and remove the OpenRouter management key without changing inference credentials | `back/bridge/openai/tests/test_quota.py`, `back/app/llm/tests/test_provider_quotas.py`, `front/browser-tests/provider-quota.spec.mjs`, `front/browser-tests/provider-autosave.spec.mjs`, `e2e/specs/provider-usage.spec.mjs` |
| `agent` | Authorized agent selection, policy and a coherent terminal result | `test_management_scope.py`, `test_facade.py`, `test_executor_lifecycle.py`, `agents.spec.mjs` |
| History attribution | Distinguish the current agent, another AI and a human with the same name in internal, Hermes and OpenAI projections; retain undated authors, quotations and files without promoting a participant-supplied role | `app/agent/tests/test_history_attribution.py`, `app/agent/tests/test_conversation_context.py`, `app/harness/tests/test_runtime_instructions.py`, `bridge/hermes/tests/test_executor_history.py`, `app/harnesses/tests/test_contracts.py` |
| `harness` | Services and streaming, safe recovery, resource cleanup | `test_checkpoint.py`, `test_runtime_cancellation.py`, `test_executor_streaming.py` |
| Skill loading | Load only authorized skills according to their configuration, independently of agent identity; discover and load supporting templates in text and turn-based voice conversations, preserve revocations and fallback for invalid configuration | `app/harness/tests/test_skills.py`, `app/harness/tests/test_conversation_prompt.py`, `app/harness/tests/test_executor_streaming.py` |
| Harness boundary | Reject invalid results and events before publication, close streams, honor declared capabilities | `make tests-harness-contracts`, `app/agent/tests/test_driver_boundary.py` |
| Harness policies | Shared configuration, SQL conflicts, call-time tool restrictions, opaque checkpoints and safe retry | `test_execution_configuration.py`, `test_checkpoint_contract.py`, `harness-policy.spec.mjs` |
| Driver-owned retry | Preserve internal effect journals; explicit managed-network retry starts a new inference with the same Task parameters and archived receipts in simple Tasks and plans; stop or observe the previous actor before issuing fresh authority; automatic recovery observes the same actor without resubmission | `back/app/task/tests/test_task_service.py`, `back/app/harnesses/tests/test_checkpoint_recovery.py`, `back/app/agent/tests/test_checkpoint_contract.py`, `back/app/services/tests/test_action_authorizations.py` |
| Real Harness SDKs | Execute all four pinned images against a local model; verify DeepSeek MCP loading. For Codex and Claude, exercise real SDK authorization/denial, cancellation while waiting, subprocess exit before `stopped`, no effect from late approval and no reopening on duplicate context submission. These interactions replace the old AST test requiring Claude's `query` function call; real SDKs still qualify streaming input and the permission callback. | `make tests-harness-runtimes`, `artifacts/harness-runtimes/summary.txt` |
| `harnesses` | Runtime selection and configuration without losing active work | `test_service.py`, `test_runtime_actions.py`, `test_router.py`, `configuration.spec.mjs` |
| `task` | Creation, pause, resume, completion and deletion; budgets and lease ownership | `test_task_service.py`, `test_workflow.py`, `test_active_lease.py`, `test_budget.py`, `task-panel.spec.mjs` |
| Renewed request after failure | Preserve deliberate conversation and manual retry; independent creation preserves the failed Task's state, error and result and remains idempotent. The semantic choice between retry and creation is guided by model instructions | `back/app/services/tests/test_mcp_loader.py`, `back/app/conversation/tests/test_service.py`, `back/app/task/tests/test_task_service.py` |
| Task Working Set | Preserve root/child resources, checkpoints and the first capsule across concurrent commits; idempotent registration and rollback with the caller | `back/app/task/tests/test_working_set.py` (independent PostgreSQL sessions) |
| Task delivery evidence | Reject false success with a different file, destination, Task or stale file; preserve native receipts, Conversation delivery, exact in-place URIs and recovery without duplicate sends | `back/app/agent/tests/test_planner_service.py`, `back/app/agent/tests/test_executor_lifecycle.py`, `back/app/services/tests/test_resource_effects.py` |
| Conversation amendment | Tolerate only technical revisions with a known definition; reject incompatible checkpoints or executions without a verifiable recovery point before interruption, including concurrent starts; preserve the target and allow explicit idempotent independent creation in the same document | `back/app/task/tests/test_amendment_service.py`, `back/app/conversation/tests/test_service.py`, `test_task_admission.py`, `back/app/agent/tests/test_checkpoint_contract.py`, `back/app/agent/tests/test_realtime.py` |
| Explicit replacement | Persist one text/voice successor, wait for cleanup or valid stop evidence, recover across workers and preserve other holds and independent Tasks; block on predecessor restart, coordination or scope changes | `back/app/task/tests/test_replacement.py`, `back/app/conversation/tests/test_service.py`, `back/app/agent/tests/test_driver_boundary.py` |
| Late owners and events | Reject expired lease renewal; an event from another round cannot replace the displayed round and requests server reconciliation | `back/app/task/tests/test_replacement.py`, `back/app/conversation/tests/test_service.py`, `front/app/chat/runtimeState.test.mjs` |
| Chat recovery | Preserve the current conversation against late HTTP successes/denials; retain a useful response when a newer request fails; rearm stream gaps during HTTP and across selection changes; current revocation still purges content | `front/browser-tests/chat-recovery.spec.mjs` (real page/store, replaced HTTP boundary) |
| Client caches, avatars, and catalogues | Share reads across fifty bubbles and consumer screens; bound the avatar cache; separate authorized scopes; invalidate on mutation or session change; preserve other readers after cancellation; reuse selector lists and update labels as soon as edits are saved | `front/browser-tests/chat-avatars.spec.mjs`, `front/browser-tests/avatar-cache.spec.mjs`, `front/browser-tests/select-lifecycle.spec.mjs`, `front/core/util/sessionReadCache.test.mjs` |
| User photos | Show directory portraits on desktop and mobile; replacing or deleting the signed-in user's photo updates open views even when their lists are older; a failed write preserves the photo; an anonymous signal refreshes authorized projections without losing filters or changing messages; the profile signal reaches only the account's sessions | `front/browser-tests/avatar-cache.spec.mjs`, `front/browser-tests/user-administration.spec.mjs`, `front/app/chat/storeCatchUp.test.mjs`, `back/core/tests/test_websocket_subscriptions.py`, `back/app/chat/tests/test_native_facade.py` |
| Chat reads and attachments | Coalesce acknowledgements, advance to the latest visible message without parallel requests, allow retry and isolate selections/sessions; defer offscreen attachments, share two transfer slots, retain loaded previews, cancel obsolete contexts and preserve opening, download and retry | `front/app/chat/storeCatchUp.test.mjs`, `front/browser-tests/attachment-previews.spec.mjs` |
| Chat send recovery | Retain text and attachments after a disconnect, retry unchanged content with the same identity and attachment URIs, accept a canonical receipt despite a lost HTTP response; release the composer after the POST without waiting for refresh and preserve a newer draft or another conversation when a receipt arrives late | `front/browser-tests/chat-recovery.spec.mjs`, `front/browser-tests/chat.spec.mjs`, `back/app/messenger/tests/test_journal.py` |
| First pending message | Immediately display the first message and its links; keep its temporary identifier local, then load Documents, Tasks, Process and previews with the persistent identifier after the receipt, without duplicates | `front/browser-tests/chat-recovery.spec.mjs`, `e2e/specs/chat.spec.mjs` |
| Chat timeline cost | Activity bursts do not reload the conversation list, while concurrent message invalidations and reconnects still do; dates share their formatter per locale; long text preserves Unicode, links and code without creating a node for each character | `front/app/chat/storeCatchUp.test.mjs`, `front/browser-tests/chat-recovery.spec.mjs`, `front/browser-tests/presentation.spec.mjs` |
| Agent selection | Order API responses by first and last name before pagination, preserving access rules; reuse the last non-null choice between Memory and Contacts and in the shared selector, without overriding an explicit choice or restoring an unavailable agent; clear the preference on session changes | `back/app/agent/tests/test_agents.py`, `test_selection.py`, `front/browser-tests/agent-selection.spec.mjs`, `select-lifecycle.spec.mjs` |
| Shared catalogues | Reuse agents, titles, groups and parameters across openings; reload after F5, expiry, saves or forced refresh; isolate drafts and ignore superseded responses | `front/browser-tests/agents.spec.mjs`, `front/app/agent/agentStore.test.mjs`, `front/app/agent/services/agentService.test.mjs`, `front/core/params/paramsStore.test.mjs` |
| Chat interruption and reconnection | A correction supersedes the active round; both inputs and one final response survive offline completion and reload across all three browser engines | `e2e/specs/chat.spec.mjs` (full stack, scripted controller at its public port) |
| Conversation commands | Preserve the entire request when stopping needs interpretation; immediately stop a unique target on a simple command; file requests and document context reach the model without keyword-triggered delivery; superseded preparation preserves inputs without effects | `back/app/harness/tests/test_conversation_prompt.py`, `back/app/conversation/tests/test_service.py` |
| Conversation preparation | Interrupt dispatch/objective preparation without consuming inputs or admitting an obsolete Task; stop the owned inference and retain useful continuation resources | `back/app/conversation/tests/test_service.py`, `test_scheduler.py`, `test_task_objective.py`, `back/app/harness/tests/test_conversation_interrupt.py`, `back/tests/test_structured_inference.py` |
| `goal` | Pause/resume, schedule, cycle judgment and lineage | `test_goal_runner.py`, `test_goal_settings.py`, `test_referrer_wait.py`, `goals.spec.mjs`, `schedule.spec.mjs` |
| Goal categories | Create, rename, assign, clear and filter; isolate categories by creator even between administrators and in events; audit deletion without losing Goals; preserve drafts after an error; sort by category then Agent in either direction before pagination | `back/app/goal/tests/test_categories.py`, `front/browser-tests/goals.spec.mjs` |
| `messenger` | Admission, deduplication and delivery within the correct connection and room | `test_journal.py`, `test_ingest.py`, `test_interactions.py`, `test_mcp_routing.py`, `test_mcp_files.py` |
| `conversation` | Context, admissions, results and delivery resolution without repeated effects | `test_service.py`, `test_task_admission.py`, `test_delivery_resolution_http.py`, `e2e/specs/reliability.spec.mjs` |
| `chat` | Sending, archive/restore, streaming recovery, user/room isolation and choices without an LLM (buttons, recovery, expiry) | `test_authorization.py`, `test_events.py`, `test_native_facade.py`, `chat.spec.mjs`, `chat-interactions.spec.mjs`, `e2e/specs/chat.spec.mjs` |
| Chat and document | Open and edit in the full editor; save before sending and pass the URL to the prompt only while the document is displayed; retain selection and cursor across composer focus, send a bounded visible excerpt and invalidate stale positions in HTML; preserve the draft on failure; reserve the integrated pane for desktop (≥ 1024 px), with controls in the document title bar; open a dialog on mobile; resize both desktop layouts with a mouse, touch and keyboard without losing edits; keep side-by-side documents at least 560 px wide, automatically stacking the panes when space is insufficient; keep the right sidebar visible on desktop and preserve content and conversation across reconnect | `front/browser-tests/chat-document-workspace.spec.mjs`, `back/app/conversation/tests/test_service.py`, `back/app/chat/tests/test_native_facade.py`, `back/app/memory/tests/test_document_library.py`, `back/app/memory/tests/test_document_grants.py` |
| `voice` | Call setup/cancellation, correct channel and media cleanup | `test_session.py`, `test_multichannel_routing.py`, `test_realtime_engine.py`, `voice.spec.mjs` |
| `memory` | Search, create and restore private memories and documents; share documents without losing content, revision or rights | `test_document_library.py`, `test_document_grants.py`, `test_editorial_html.py`, `test_semantic_search.py`, `memory.spec.mjs` |
| Document/Memory separation | Archive before expansion, verify the immutable backup, transfer from it and remove columns only after validation; retain the archive and its resources after forget; preserve content, URIs, history and permissions after rollback and replay; separate document content and synthesis, their revisions and staleness; search both in one result and hide both after revocation; keep standalone memories private without an authored title; open, save, delete and capture thumbnails of full document content through its separate contract, even with an empty synthesis | `back/app/memory/tests/test_document_split.py` (real PostgreSQL and Atlas), `test_document_retrieval.py`, `front/browser-tests/memory.spec.mjs`, `document-deletion.spec.mjs`, `document-resources.spec.mjs`, `document-thumbnails.spec.mjs`, `execution.spec.mjs`, `e2e/specs/editorial-html.spec.mjs`, `file-indexing.spec.mjs`, `session-races.spec.mjs` |
| Retired memory types | Clean machine fields without changing keywords, JSON content, tested values or Lab experiments for other mechanisms; preserve rollback and idempotency | `back/tests/test_memory_snapshot_normalization.py` |
| Dream actions on demand | Manual execution independent of the scheduler; ownership and permissions; preserved drafts and concurrent edits; regeneration of existing file, attachment and HTML document thumbnails; previous cache preserved on failure; toast results, retry and late responses on mobile/desktop | `back/app/memory/tests/test_manual_dream.py`, `test_file_catalogue.py`, `test_document_thumbnails.py`, `front/browser-tests/memory.spec.mjs`, `e2e/specs/memory-graph.spec.mjs` |
| Unified memory search | List unites undated relevance matches and independent calendar matches; out-of-period dated memories cannot enter through ordinary recall; pagination and sorting after filtering; opening and forgetting results, explicit lexical fallback | `test_browse_filters.py`, `test_semantic_search.py`, `front/browser-tests/memory.spec.mjs` |
| Conversational recall evidence | Names and aliases with composed/decomposed accents or compatible Unicode forms; projection refreshed on edit; complete name distinguished from words spread across several people; profiles and event fit a small budget through to prepared context; distinct roles of several people preserved; indirect target and relationship in lexical/hybrid recall without bypassing access, contact, validity or temporal scope; repeated facts downranked while preserving numbers, dates and contradictions | `test_document_retrieval.py`, `test_recall_admission.py` |
| Robust memory admission | Each occurrence retains its own revision and path: a valid result does not readmit an obsolete excerpt or path for the same UUID, regardless of page order; valid duplicate occurrences keep their input order and every path edge must remain accepted; paginated search retains the current revision's excerpt. SQLAlchemy anonymous-name collisions do not fail recall; owned memories and shared documents remain accessible while another agent's private memories stay excluded | `test_recall_admission.py`, `test_document_structure.py`, `test_file_catalogue.py` |
| Paired memory benchmark (opt-in) | Frozen versions on identical synthetic fixtures; current or reference admission consistent through the brief; reset state and alternating order; retrieved/injected recall, errors, latency and SQL; batches up to 500 results on 6,000 memories, deliberately invalidated revisions and paths | `back/tests/test_memory_benchmark_campaign.py`, `back/tests/test_memory_admission_benchmark.py`, protocol: `back/scripts/memory_benchmark/README.md` |
| Memory temporality | Partial dates in Galaris's global timezone and daylight saving changes; cleanup of legacy zones preserves dates, history and acquisitions; correction, permissions and contact scope; query-free context, pagination and budgets; target-date filtering, HTTP authorization; required initial filter, input and display independent of browser timezone, desktop/mobile error recovery | `back/app/memory/tests/test_temporal.py`, `back/app/memory/tests/test_browse_filters.py`, `front/browser-tests/memory.spec.mjs`, `e2e/specs/memory-temporal.spec.mjs` |
| Informational Memory agenda | Recurring occurrences and precise periods, stable identities, owner/contact scope and current validity; no event or trigger creation; shared agent chronology without duplicate injection, source failure recovery; configurable horizon and event count, saving and reopening; selectable source and original memory opening on desktop/mobile | `back/app/memory/tests/test_agenda.py`, `back/app/calendar/tests/test_context.py`, `front/browser-tests/calendar.spec.mjs`, `front/browser-tests/params-layout.spec.mjs`, `e2e/specs/calendar.spec.mjs` |
| Document thumbnails | Reuse the print snapshot and its images for the entire first page; produce lossless WebP within 320 × 320 while preserving proportions; persist `Document.thumbnail_id` and retain one current file without JSON sidecars or thumbnail history; clean legacy caches; invalidate the pointer after edits and reject late captures; recheck permissions without rereading content or history; defer offscreen previews, bound concurrent loads and cancel stale work while keeping documents accessible | `back/core/preview/tests/test_thumbnails.py`, `back/app/memory/tests/test_document_thumbnails.py`, `front/browser-tests/document-thumbnails.spec.mjs`, `front/core/util/previewQueue.test.mjs`, `browser-executor/pdf.test.mjs` |
| Office and spreadsheet thumbnails | Convert the first Office page and first printed spreadsheet page; skip OCR and analytical extraction; separate checkpoints from full analysis; preserve originals, access checks and the shared cache; retry failures and clean temporaries after cancellation; display and download on desktop and mobile, including after reopening; only download originals without fullscreen for formats without a viewer, across attachments, indexed files and chat | `back/app/memory/tests/test_document_thumbnails.py`, `front/browser-tests/document-thumbnails.spec.mjs`, `attachment-previews.spec.mjs`, `e2e/specs/office-thumbnails.spec.mjs` |
| `contact` | Agent scope and `CONTACT_EDIT` (forgetting: also `MEMORY_EDIT`); single display name, checkbox/merge grouping, atomic splitting without identity deletion and with preserved history; email contacts independent of users/agents, validation and concurrent duplicates; projection rollback on split failure; reject direct attachment through the API; internal Chat uses only the Galaris user identity with idempotent cleanup; draft, cancellation, retry and late responses on mobile/desktop | `test_service.py`, `test_router.py`, `app/memory/tests/test_messenger_contact.py`, `app/memory/tests/test_source_projection.py`, `front/browser-tests/contacts.spec.mjs` |
| `topic` | Classification, search beyond the first page and stale-response rejection | `test_service.py`, `test_router.py`, `test_sequential_detection.py`, `topics.spec.mjs` |
| `dream` | Knowledge extraction/linking without rewriting existing content; resumable processing | `test_memory_extraction.py`, `test_claim_timeout.py` |
| `skill` | Author/read procedures and preserve files/permissions; real MCP, isolation/budgets and runtime name collisions; new connections active with personal scope by default, preserving deactivations and explicit scopes; local usage/personal/team/all connection scope, team union and revocation, protected human delegation and atomic configuration; migration, replayable conversion and crash recovery; human inspection | `test_service.py`, `test_storage.py`, `test_learning.py`, `test_personal_packages.py`, `test_agent_reads.py`, `test_mcp.py`, `test_lifecycle.py`, `test_projection.py`, `app/services/tests/test_mandatory_services.py`, `skills.spec.mjs`, `service-parameters.spec.mjs` |
| `process` | Start, observe, cancel and recover external work; immutable terminal outcomes | `test_recovery.py`, `test_process_core.py`, `test_router_scope.py`, `test_worker_concurrency.py`, `execution.spec.mjs` |
| `tools` | Authorized discovery, access denial and secret redaction; revocation before effects on an already mounted native server, reactivation and agent isolation | `test_admin_access.py`, `test_agent_registry.py`, `test_secrets.py`, `test_resource_effects.py`, `test_live_authorization.py` |
| Service REST API | Discovery by `service_code`, mailbox selection with `account_email`, approval of the exact request and rejection after revocation. Raw and multipart uploads, repeated fields, per-file access, aggregate size limit and consent bound to file contents. Credential inheritance and overrides, the agent's own active connection, authentication modes, HTTP errors, redirects, size and timeout limits; desktop/mobile form saving, reopening and disabling, and an assembled journey with masked credentials | `app/services/tests/test_rest.py`, `front/browser-tests/system-services.spec.mjs`, `e2e/specs/tools-rest.spec.mjs` |
| Web search | Preserve query, encoding, order and configured language; distinguish empty, partial, degraded and failed searches; retain valid sources, redact raw exceptions and cancel transport without blocking the event loop | `back/app/services/tests/test_search.py` (replaced HTTP boundary, real client and tool) |
| Service indexing parameters | Configure `services.fileindexing` per Service and connection with inheritance, overrides, imposed values and provider limits; carry over legacy preferences without reapplying them; respect effective values in search and automatic traversal; save from the embedded Console and retry failed writes; translate internal labels in all three languages | `back/app/services/tests/test_file_indexing.py`, `back/app/memory/tests/test_file_catalogue.py`, `front/browser-tests/service-parameters.spec.mjs`, `e2e/specs/service-parameters.spec.mjs` (desktop/mobile) |
| Services administration | Test/create candidates without leaking secrets into model messages or checkpoints; initially inactive connection, inheritance, atomic batches, conflicts, dependencies and denied self-delegation; revocation and rotation in old FastMCP/Pydantic AI clients; bulk refresh returning results directly, rechecking rights and preserving business Processes | `back/app/services/tests/test_service_admin.py`, `test_admin_network.py`; `e2e/specs/tool-admin.spec.mjs` (assembled application, keyboard, backdrop dismissal/reopening, desktop/mobile) |
| Search availability | HTTP 200 without sources does not pass the probe; degradation retains sources and produces a distinct verdict | `back/app/services/tests/test_search.py`; `make check-search` for the opt-in external corpus, with human relevance review |
| Infrastructure image updates | Pull configured images, including SearXNG, in dev and prod before building and restarting; a failed pull leaves services running and fails the command | `make tests-update` (real Make recipes, Docker boundary replaced) |
| `connection` | Configure connections and functions without leaking secrets or another agent's scope | `test_connections.py`, `test_encryption.py`, `test_function_states.py` |
| MCP OAuth | Direct localhost return, CIMD/DCR and client-secret negotiation, pre-registered client fallback, PKCE, encryption, single-use expiring callbacks, isolation and HTTP denials; device authorization before the relay, interval/slow_down, terminal refusal and late token after disconnect; real HTTP/SSE clients; downloaded relay on a real HTTP port, Host/state checks, expiry and busy port; desktop/mobile browser flows, new tab, error recovery and cancellation on connection change | `app/connection/tests/test_mcp_oauth.py`, `app/connection/tests/test_oauth_loopback.py`, `front/browser-tests/mcp-oauth.spec.mjs` |
| `mcp` | Expose capabilities and propagate execution identity | `back/tests/test_realtime_security.py`, `back/app/services/tests/test_mcp.py`, `back/core/authorize/tests/test_guard_provider.py` |
| `file_share` | Canonical URI operations, ACLs, limits and temporary-file cleanup | `test_resource_service.py`, `test_transport.py`, `test_web_transport.py`, `test_galaris_provider.py` |
| Harness File Share comparison | Verify the real MCP facade on a synthetic provider, continuations, access isolation, accounting and paired decisions; distinguish infrastructure errors from measured success | `back/tests/test_file_share_navigation.py`; [separate real campaign](file-share-navigation.md) |
| Internal files and migration | Move only internal bytes with verified hashes and interruption recovery; preserve memory, documents, revisions, journal and old links; never open an external provider; erase an unused attachment without deleting referenced files; resume interrupted purges without UUID reuse | `back/core/storage/tests`, `back/app/memory/tests/test_managed_files.py`, `test_service.py`, `back/app/file_share/tests/test_managed_http.py`, `e2e/specs/office-thumbnails.spec.mjs` |
| Nextcloud files | Preserve reserved names, traverse beyond 500 entries, reject concurrent writes, preserve a source changed during a move, reject folder deletion and false OCS success | `back/bridge/nextcloud/tests/test_file_share.py`: real facade and client, synthetic HTTP server |
| Samba files | Enumerate accessible shares, browse, read, edit and transfer files. Preserve ETags, detect changes between pages, deny unauthorized writes and confine paths to the root. List 3,000 directories using bulk metadata and open the last folder in Files. | `back/bridge/samba/tests/test_file_share.py`, `test_share_rpc.py` and `front/browser-tests/file-browser.spec.mjs`. `make tests-samba` runs a real isolated Samba server. |
| `console` | Scoped execution and file transport without path traversal | `test_console.py`, `make tests-executor` |
| `browser` | Navigation and resource retrieval with session isolation, limits and explicit failures; bounded public codes, expiry without automatic action replay and explicit reopening | `test_service.py`, `test_mcp.py`, `make tests-browser` |
| `llm` | Provider/model resolution, functional parameter preservation, budgets and access policy, traces and costs; pause/resume, readback and rejection of late writes | `test_subscription_policy.py`, `test_structured_service.py`, `test_call_lineage.py`, `back/tests/test_provider_catalog.py`, `back/tests/test_provider_parameters.py`, `back/tests/test_inference_lifecycle.py`, `back/tests/test_protocol_inference.py`, `back/tests/test_structured_inference.py`, `back/tests/test_dispatcher_inference.py`, `execution.spec.mjs` |
| `audio` | Canonical media transcription and result delivery | `test_audio_mcp.py`, `test_audio_service.py`, `test_summary_service.py` |
| `image` | Image generation/reading, resource identity and call trace; render a PDF page as a faithful PNG, preserve source and permissions, then launch an image-constrained Process; reject invalid PDFs, missing pages, access denials and existing destinations, enforce source/render budgets and drain cancellation | `test_image_mcp.py`, `test_image_service_trace.py`, `test_pdf_conversion.py` |
| PDF export | Convert images and all frames, Office/OpenDocument files and text/HTML in a Task through the static renderer; validate existing PDFs, preserve the source and its permissions, and supply a Process that requires a PDF; reject unsupported formats and drain converter process groups on cancellation | `app/file_share/tests/test_pdf_export.py`, `tests/test_document_pipeline.py`, `app/document/tests/test_document_thumbnails.py`, `app/services/tests/test_mcp_loader.py` |
| Native multimodal inputs | Supply uploaded and internally referenced images, audio, video and PDFs to compatible models; otherwise supply specialist text analysis/transcription, including visual PDF pages; retain provenance, access checks, byte budgets and media on resume; validate video sources with real FFprobe | `app/harness/tests/test_native_media.py`, `test_media_resource_policy.py`, `app/llm/tests/test_input_video.py`, `tests/test_pydantic_ai_internal_model.py`, `app/messenger/tests/test_ingest.py` |
| `multimedia` | MCP tool launch and domain-owned tracking, long-running generations, authenticated callbacks and publication; video analysis prioritizes supplied/embedded subtitles then STT, preserving provenance, permissions, limits, errors and cancellation cleanup | `test_multimedia.py`, `test_callback_security.py`, `test_providers.py`, `test_video_read.py` |
| `lab` | Dataset/item isolation, parameters, rights and two passes; resume repetitions without duplicates, stop at budget and preserve independent reviews before judge disclosure; generate complete synthetic datasets for each contract without overwriting saved data or drafts; retain original inputs while showing plain previews, per-result percentages and a filter-independent mean that excludes absent scores and counts zero | `test_authorization.py`, `test_contracts_and_passes.py`, `test_run_publication.py`, `test_stability_and_review.py`, `test_synthetic_datasets.py`, `lab.spec.mjs`, `lab-access.spec.mjs`, `lab-insights.spec.mjs`, `lab-synthetic.spec.mjs` |
| Lab comparison | Read two evaluations in each of the ten Labs with mechanism-specific privileges; preserve zero/absent scores, incompatibility and missing results; page-independent global counts distinguish cases/repetitions, missing judgments and errors; ambiguity across complete runs; find off-page critical and criterion regressions despite higher overall scores; paired medians and counts; navigation without stale responses | `app/lab/tests/test_comparison.py`, `app/lab/tests/test_mcp.py`, `lab-comparison.spec.mjs` |
| Lab latency/cost/quality campaign | Import four synthetic FR/EN journeys without model calls or overwrites; execute their simulated tools; measure first text/tool output while draining the stream to completion; preserve candidate cost, duration and measurement through rejudging | `app/lab/tests/test_reference_corpus.py`, `app/llm/tests/test_structured_service.py`, `app/lab/tests/test_contracts_and_passes.py` |
| Call accounting and economics | Distinguish unknown and free tariffs; freeze rates and provenance; retain failed paid retries; deduplicate lineage and lost-lease calls; survive trace deletion; separate candidate and judge; withhold unsupported ratios; enforce scope and discard stale Task cost responses | `app/llm/tests/test_cost_accounting.py`, `app/task/tests/test_cost_report.py`, `app/lab/tests/test_cost_report.py`, `app/lab/tests/test_publication_guarantees.py`, `task-budget.spec.mjs`, `lab-comparison.spec.mjs` |
| First useful output | Ignore reasoning, internal decisions and empty text; retain initial measurements after retries; count concurrent calls once; keep missing evidence unknown and preserve agent scope | `app/llm/tests/test_timing.py`, `app/task/tests/test_activity_snapshot.py`, `app/conversation/tests/test_monitoring_service.py`, `execution.spec.mjs` |
| Older document continuity | Recover the URI after fifty exchanges without documents, with current title/revision and provenance; exclude other contacts and forbidden, absent or deleted documents | `app/conversation/tests/test_context.py` |
| `incident` | Group, diagnose and resolve failures with authorization and correction evidence | `test_incident_service.py`, `test_router.py`, `test_retention.py`, `lab-access.spec.mjs`, `e2e/specs/incident.spec.mjs` |
| `dashboard` / frontend `index` | Scoped metrics with bounded aggregations; reuse visited months, refresh and invalidate the cache when access changes; preload every avatar once and share its cache; cancel reads on closing, release Blob URLs and pause hidden periodic reads with immediate reconciliation on return | `test_dashboard_service.py`, `dashboardStore.test.mjs`, `dashboard.spec.mjs`, `shell.spec.mjs`, `preferences.spec.mjs` |
| MCP Lab | Control all ten contracts through the real catalogue; atomic effects and receipts, revisions, live authorizations and pagination; publish generation once, compare treatments, retain separate agent opinions and assign/revoke the dedicated skill | `app/lab/tests/test_mcp.py`, `app/skill/tests/test_storage.py`, `lab-insights.spec.mjs` |
| `onboarding` | Initialize without overwriting configuration; keep Welcome even when preconfigured until persisted personal confirmation; errors, retry, account changes, mobile and reopening | `test_services.py`, `front/browser-tests/onboarding.spec.mjs`, `e2e/specs/onboarding.spec.mjs` |
| `webhook` | Authenticate and identify incoming deliveries without duplicate admission | `test_router.py`, `test_delivery_identity.py` |

`test_scheduler.py` verifies admission of a new internal-harness Task with one or four active
Tasks for the same agent; the external harness keeps its separate limit.
`tests/test_document_pipeline.py` checks that a twenty-page PDF's context contains its last page
and reports missing visual coverage with the resumable analysis path. These checks do not prove
a real model's semantic understanding of every page.

### Topic selection and creation

`chat-recovery.spec.mjs` checks browser back/forward between conversations and the Chat home
on mobile and desktop, without duplicate visits when selecting the current room. Late responses
from an off-list room cannot replace the restored conversation. `chat-document-workspace.spec.mjs`
cancels the change if the open document cannot be saved, then allows retrying.
`e2e/specs/chat.spec.mjs` alternates clicks and native history during an ongoing response,
without mixing conversations or losing the finished response.

`front/browser-tests/chat-window.spec.mjs` measures mounted bubbles for 1,000 synthetic
messages and protects both ends, replies and read visibility. The full chat and discussion
viewer cross the virtualization threshold by loading pages of 50 messages on desktop
and mobile, then reopen at the bottom. Each older page is requested once; legitimate
first-page refreshes and a fresh read on reopening remain allowed. Navigation during
initial layout restoration must not be lost. Scenarios preserve the reading anchor through
variable heights, prepended history, streaming and resizing, including late content
growth in the partly visible message being read; they also cover focus,
selection, keyboard navigation, native search, Markdown caching and offscreen audio playback.
Native search and active interactions may retain additional bubbles.

`front/browser-tests/chat-performance.spec.mjs` measures synthetic history reads during
20 fragments, Markdown renders during a burst, card/thumbnail reads when revisiting a
message, and retained Blob bytes after viewing 40 attachments. It protects complete final
text, empty paused responses, durable message handoff, reload after eviction, expiration,
offscreen invalidation, late responses and isolation between viewers and sessions.
Visible, opened and playing media is protected from eviction; other previews share a
32-entry, 32 MiB budget per timeline. Shared card and thumbnail caches expire after
30 seconds and are invalidated on document changes, reconnects and session changes;
original downloads are excluded. `services/chatPreviews.test.mjs` verifies request
sharing, independent copies and metadata enrichment after a capture.

`file-indexing.spec.mjs` and `useTaskActivity.test.mjs` verify that a hidden minute triggers
no periodic reads, then returning immediately reconciles data without interrupting live
messages. The streaming E2E journey attaches local preparation, first output, durable
handoff and traffic-by-type measurements; they do not qualify remote provider latency.

`front/browser-tests/topic-detail.spec.mjs` checks desktop and mobile dossier target dialogs
for tasks, conversations, documents, Datasets and memories in their dedicated tab, including keyboard activation,
backdrop dismissal, retry after a denied read and late responses after closing.
Direct text/voice round access from topics is retired with those tabs and counters;
round inspection remains covered in `execution.spec.mjs` and `voice.spec.mjs`.

`app/dream/tests/test_resource_topics.py` covers direct Document and Dataset associations:
checkpoint replay, creation modes, preserved content, late decisions, permission filtering,
Topic merging and deletion.
`resource-topic-assignment.spec.mjs` exercises the shared badge in Document and Dataset
editors on desktop/mobile: initial assignment, reassignment, audit, permissions, error retry
and preserved drafts, including invalid JSON. PostgreSQL coverage also verifies metadata
locking, denied access and manual assignment taking precedence over an older Dream receipt,
without creating a content revision.
`e2e/specs/resource-topics.spec.mjs` verifies assignment from both editors in the assembled
application, persistence after reload and the resources listed under the topic.
It also checks LLM costs and call counts across two months, their tooltip and reads after
reload. `app/topic/tests/test_usage_attribution.py` protects the distinct topic and agent
priorities, archived/deleted references, disabled connections and available months. Its
budget measures PostgreSQL blocks accessed by metrics for a synthetic 1,201-call history;
it does not impose a fragile time limit. `tests/test_resource_creation_contracts.py`
detects Memory constructors requesting a retired Document kind in sources and fixtures,
while preserving Document aliases and explicit rejection tests. Relation journeys use the
current Document contract to reach their permission and content assertions.

`front/browser-tests/room-discussion.spec.mjs` covers initial positioning and reopening,
automatic history loading at the top while preserving the reading position, refresh at the bottom,
the arrow to the latest messages, bounded requests, failures and room changes during loading
on desktop and mobile.

The document projection (`app/conversation/tests/test_service.py`) removes deleted documents
before counting and pagination. `chat-document-workspace.spec.mjs` also covers deletion before
a pending HTTP list arrives; `document-deletion.spec.mjs` checks the historical “Document deleted”
label in French and English without granting access to content.

`TopicSelect` centralizes paginated search and selection by topic ID. Entry forms enable
`allow-create`: new conversations, conversation preferences, messages with `@topic`, badge
reassignment, assignment editors for tasks and text/voice conversations, and merge targets.
The `+` button requires `TOPIC_EDIT` and `AGENT_MANAGE_ALL`, matching the global-topic creation
API. Readonly and disabled fields cannot create topics. Task and text/voice history filters
keep `allow-create=false` while remaining selectable.

The Memory filter is separate: its values are IDs of `MemoryItem` projections of topics,
authorized for the selected agent. It retains its Memory catalogue and never offers creation;
substituting topic IDs would break the filter contract. Laboratory topics are evaluation
dataset records.

Guarantees: the created topic becomes the form selection without losing its draft;
cancellation, errors, revoked privileges and context changes cannot replace the selection
with a stale response. Merging excludes the source topic and uses the shared paginated
search. Evidence: `topics.spec.mjs`, `chat.spec.mjs`, `select-lifecycle.spec.mjs` and
`filter-loading.spec.mjs` in `front/browser-tests/`.

The Documents tool `document_show` is covered by `back/app/document/tests/test_document_show.py`
and `front/browser-tests/chat-document-workspace.spec.mjs`: internal Chat-only availability independent of the Memory connection,
honoring system-service function denials,
document access and revocation checks, opening and reopening the viewer without losing drafts,
and ignoring requests for a different conversation.

<a id="shared"></a>

## Shared infrastructure and UI

For Android system bar colours, the DOM/CSS assertions in
`front/browser-tests/presentation.spec.mjs` verify the web canvas theme and the `theme-color`
hint after preference changes, reopening, `pageshow` and returning to the foreground. A missing
hint is recreated. The manifest supplies a dark native fallback through `theme_color` and
`background_color`; this fallback stays dark in the light theme.
The build checks that both fields are explicitly present and nonempty in the generated manifest;
`front/scripts/report-build.test.mjs` covers their removal or emptying.
An emulated mobile viewport does not validate native rendering. Check the installed Android PWA
with three-button navigation, on launch and after returning to the foreground, in light and
dark system themes, including with an opposite Galaris theme; also check an existing installation
after its WebAPK updates.

| Domain | Guarantee | Evidence |
|---|---|---|
| `core.user` | Login, MFA, concurrent refresh, revocation and last administrator | `back/core/user/tests/test_user_flow.py`, `test_refresh_concurrency.py`, `test_admin_invariants.py`, `e2e/specs/session-races.spec.mjs` |
| Public registration | A single initial administrator even under concurrent signup; subsequent signup disabled by default and configurable without granting permissions; closed page, network errors and late responses | `back/core/user/tests/test_registration_policy.py`, `back/core/params/tests/test_runtime_preferences.py`, `front/browser-tests/registration.spec.mjs` |
| `core.authorize` | Actual router and resource access denial; JSON, query and form data cannot replace server rules or path identities, including when creating MCP credentials | `back/core/authorize/tests/test_route_security.py`, `test_resource_rules.py`, `test_assertions.py`, `test_guard_policy_parameters.py` |
| `core.params` | Retain custom values or explicitly adopt new defaults; keep every setting accessible after expanding sections, preserving drafts and permissions on desktop and mobile | `back/core/params/tests/test_services.py`, `test_dbadmin.py`, `front/browser-tests/preferences.spec.mjs`, `params-layout.spec.mjs` |
| `core.dbadmin` | Lossless convergence, replay, dependency order and independent contributions; enum preflight before cleanup, defaults/ownership/grants preservation, whole-batch rollback and retry after interruption or lock timeout | `back/core/dbadmin/tests/test_postgresql_transitions.py`, `test_enum_safety.py`, `test_actions.py`, `test_registry.py`, `make tests-upgrade` |
| Initial titles | Seed a fresh database once; preserve later changes to labels and genders, additions and deletions, even when every row is removed | `back/app/agent/tests/test_dbadmin.py` |
| Translated titles | Translate seeded keys in the frontend, preserve them when saving without renaming, and keep custom labels literal | `front/browser-tests/agents.spec.mjs` |
| DB / runtime | Isolated sessions, concurrency, timeout and cleanup | `back/core/tests/test_database_context.py`, `test_runtime_timeouts.py`, `back/tests/test_durable_concurrency.py` |
| i18n / navigation / API | Consistent catalogs, authorized navigation and responses bound to the correct account/request | `make typecheck`, `front/core/api.test.mjs`, `front/browser-tests/lab-access.spec.mjs`, `e2e/specs/session-races.spec.mjs` |
| Content / previews / files | Edit, read and print without corruption or unintended execution; adapt page width automatically to the container, including fullscreen and read-only views, while preserving content and the manual preference; release attachments | `back/core/util/tests/test_rich_text.py`, `back/core/preview/tests/test_conversion.py`, `front/browser-tests/rich-text.spec.mjs`, `document-print.spec.mjs`, `document-layout.spec.mjs`, `model3d.spec.mjs` |
| Document shortcuts | Chromium, Firefox and WebKit qualification: headings, alignment, superscript/subscript, undo/redo, lists, tables and nonbreaking characters; distinguish Ctrl+Alt, AltGr and simulated Option characters; preserve selection, links, navigation, focus and fullscreen; open help and print read-only content without changes; scroll help without covering its title; protect rich-text and Source fields; save and reopen content. Native Windows/macOS keyboard layouts remain outside the Linux runner | `front/browser-tests/document-shortcuts.spec.mjs`, `e2e/specs/editorial-html.spec.mjs` |
| PWA / release | Automatically reload tabs after a failed deployment while preserving the session and conversation; qualify exact release images, backups and restoration | `e2e/specs/pwa.spec.mjs`, `back/tests/test_release_qualification.py`, `make tests-release`, `make tests-restore` |
| Offline documentation tooling | Generate the FR/EN maps from the current checkout without access to secrets, application volumes or the network; refuse forbidden reads, source writes and connections from executed code; publish only the expected outputs and preserve the checkout on failure | `bin/test-documentation.sh`, `bin/test-documentation-confinement.sh`, `make tests-documentation` |

## Bridges: test each protocol adaptation once

`app/messenger/tests/test_bridge_configuration.py` checks all six messaging providers with
PostgreSQL: reception checks instantiate transports only for active connections to the
requested bridge. Agents connected elsewhere or without connections, inactive connections
and disabled platforms are not tested. The existing aggregate call remains covered.
`core/authorize/tests/test_domain_authorization.py` checks HTTP scope and the required editing
privilege. `messaging-network.spec.mjs` exercises provider selection, missing connections and
late results after tab changes; the Telegram E2E confirms that an agent connected to Chat
is not tested for Telegram without a Telegram connection.

`app/conversation/tests/test_contact_authorization.py` covers external reception without a
Galaris account into a paused round, identity details, native manager notification and the
shared Permissions decision: consent, denial, duplicates, isolation, revocation and manager
changes. Conversation privileges are exercised over HTTP by
`core/authorize/tests/test_domain_authorization.py`; obsolete `TASK_ACCESS/EDIT` monitoring
expectations are replaced by the Conversation privileges already in effect.

Contact and Conversation tests also cover model attribution after a merge: the retained
contact label and UUID replace remote names and identifiers, while missing or foreign contacts
remain anonymous. `app/agent/tests/test_history_attribution.py` exercises that attribution
through Pydantic AI, OpenAI and Hermes projections while preserving agent roles and attachments.

`front/browser-tests/messaging-network.spec.mjs` covers preconfigured Telegram and Matrix Service creation,
empty secret parameters, the required homeserver copied for Matrix, recovery from errors, reopening without duplicates, preservation
of an incompatible existing Service and button privileges. Creation stays hidden while loading,
after read errors or when any Service already uses the relevant bridge, regardless of its code;
the check is repeated before creation.
Password client tests also cover concurrent login sharing, isolation between accounts,
reuse of the named Galaris device after losing the local token, and credential-free provider error details.
Listener startup coverage checks unavailable health and client cleanup after authentication failure.
The Matrix scenario also checks that encryption errors are visible and disappear after a
successful retry. `bridge/matrix/tests/test_client.py` exercises the actual client and bridge
against a synthetic homeserver: encrypted-room diagnostics, room allowlists, exclusion of
departed and invited rooms, no message download and rechecking without updating the reception
cursor. The API preserves the bridge diagnostic and the E2E journey checks its display in the
assembled page. `conversation-control.spec.mjs`
also checks remote identifiers outside pending authorization, for received messages and round
snapshots. `e2e/specs/contact-authorization.spec.mjs` exercises actual creation from settings,
persistence and reopening on mobile, alongside external reception and manager denial in Permissions.

Bridge suites are under `back/bridge/<module>/tests/`. Shared messaging and process rules
belong in their canonical domains. Network doubles prove local requests, conversions,
denials and retries, not delivery to a real remote account.

| Module(s) | Adaptation contract | Evidence |
|---|---|---|
| `matrix` | Identity, messaging and voice | `test_client.py`, `test_messenger.py`, `test_voice.py` |
| `nextcloud` | Talk credentials, messages, calls and signaling | `test_credentials.py`, `test_messenger.py`, `test_call_listener.py`, `test_signaling.py` |
| `one_bot` | Numeric identifiers, socket and connection isolation, uncertain sends, reconnection, invalid frames and bounded queues; consent and replies over a real local WebSocket, paginated history | `test_hub.py`, `test_router_routing.py`, `test_messenger_routing.py`, `test_messenger_search.py`; shared journey `app/conversation/tests/test_contact_authorization.py` |
| `telegram` | Token-only reception and replies, explicit legacy restrictions, group mentions and delivery retry | `test_messenger.py`, `test_delivery_retry.py` |
| `whatsapp` | Signed webhooks, malformed verification input, reception without a legacy allowlist, manager approval/denial and deduplication, response window and bounded media errors | `test_bridge.py`, `test_router.py`, `test_client.py`, `test_messenger_send.py`; shared journey `app/conversation/tests/test_contact_authorization.py` |
| `mail` | MIME, identity, authorized connections, files and private Chat/journal approval; reception before reading, agent-private contacts, one-time/permanent consent, rejection, concurrent duplicates and crash recovery | `test_assertions.py`, `test_connection_resolution.py`, `test_mime.py`, `test_messenger.py`, `test_file_transport.py`, `test_chat_approvals.py`, `test_inbound.py`; browser `mail-inbound.spec.mjs`; E2E `mail-approval.spec.mjs`, `mail-inbound.spec.mjs` |
| `calendar` | Dates/recurrence, limits and authorized operations | `test_ical.py`, `test_calculation_limits.py`, `test_service.py`, `test_mcp.py` |
| `n8n` | Translate startup, callbacks and cancellation to Process | `test_n8n_bridge.py` |
| `harness` | Manager diagnostics and container lifecycle | `test_manager.py`, `test_diagnostics.py`, `make tests-harness-manager` |
| `hermes` | Execution, cancellation, history, secrets and session binding | `test_executor_cancellation.py`, `test_executor_history.py`, `test_session_binding.py`, `back/tests/test_driver_conformance.py` |
| `claude_agent`, `codex`, `deepseek_harness` | Provider and runtime adaptation contracts | Their `test_harness_provider.py`; `test_stream_trace.py` for Claude/Codex; `test_runtime_adapter.py` for DeepSeek |
| `openai` | Resources, authentication and realtime protocol | `test_resources.py`, `test_runtime_auth.py`, `test_realtime.py` |
| Other conditional providers | Shared catalogue registration, configuration, discovery and adaptation | `back/tests/test_provider_catalog.py`, `test_provider_bridges_register_profiles_and_service_facades`, and `app.llm` / `app.multimedia` suites |
| `youtube` support | Transcript retrieval and errors | `test_transcript_service.py` |

Other declared providers are `openrouter`, `mammouth`, `anthropic`, `deepseek`, `fireworks`,
`groq`, `mistral`, `models_dev`, `together`, `cerebras`, `google`, `xai`, `nvidia`, `huggingface`,
`cohere`, `perplexity`, `elevenlabs`, `sunoapi`, `byteplus`, `azure_speech`, and `ollama`.
The shared suite does not exhaustively qualify every operation. Add a provider-specific case
when its protocol differs, not a duplicate canonical workflow. Frontend bridge configuration
modules follow the same functional form contracts.

<a id="documents"></a>

## Documents and shared interactions

- Shortcut scenarios in `front/browser-tests/document-classification.spec.mjs` cover hover,
  focus, creation, delete confirmation, typing, dialogs, and protected or busy documents.
  `e2e/specs/document-library-shortcuts.spec.mjs` exercises subfolder and document creation,
  persisted renaming and confirmed deletion in the assembled application.

- `front/browser-tests/document-bulk.spec.mjs`: page-scoped selection, folder filters,
  pagination, keyword and sharing deltas preserving heterogeneous settings, ownership
  transfer and deletion with partial results.
- `e2e/specs/document-bulk.spec.mjs`: assembled desktop and mobile Documents journey,
  folder recursion, persisted keywords and sharing preservation, unclassified documents and deletion.

### Personal chat document opening preference

The profile stores each user's split-screen or dialog preference, defaulting to split
screen for new and existing accounts. The setting is visible only when internal chat is
enabled and accessible. The primary document attachment action follows this preference
on desktop; mobile and users without co-editing access open a dialog. The icons still
allow an explicit choice of another available opening mode. Failed saves retain the
previous preference.

Coverage: `back/core/user/tests/test_user.py`, `front/browser-tests/preferences.spec.mjs`
and `front/browser-tests/chat-document-workspace.spec.mjs`.

Dependency review: `app/chat` consumes only the public `useAuthStore` and `DocumentOpenMode`
exports from `core/user` to read and save this preference. This application dependency on
user infrastructure adds neither private imports nor cycles.

`front/browser-tests/dataset-dialog.spec.mjs` checks opening the Dataset editor from Chat,
confirmation before closing an invalid draft, reopening, library filter preservation and
conversion of pasted Dataset URIs/URLs into persisted cards opening the modal in reading
and editing without copying JSON. The library opens its editor in the page on desktop and
mobile; the scenario checks mouse and keyboard resizing, returning to the list and reopening
with the filter preserved. The assembled `e2e/specs/datasets.spec.mjs` journey preserves
saving, history, restoration, sharing and draft confirmation in the inline editor.

`dataset-navigation.spec.mjs` mounts the actual route and uses browser history on mobile and
desktop: visits, returning to the list, preserved filters, reselection without duplicate visits,
invalid JSON, cancelling or discarding drafts and retrying a failed save.
`e2e/specs/dataset-browser-history.spec.mjs` exercises this journey in the complete application
with real APIs, in Chromium, Firefox and WebKit.

### Personal document classification

Data Documents use the shared Document library. The unused standalone Dataset tree and
its presentation assertions are retired. `front/browser-tests/document-classification.spec.mjs`
protects folders, menus, subfolders, moves, errors, icons and deletion returning documents
to the unclassified list. `front/browser-tests/dataset-library.spec.mjs` specifically protects
personal classification of a readable Data Document without write access, common filters
and late responses. Backend Dataset tests retain legacy API guarantees: isolation, JSON,
permissions, paged sorting, HTTP denials and concurrent cycle prevention. Assembled journeys
retain editing, saving, history and sharing of Data Documents.
Document and Dataset classification tests also cover image icons without a dedicated file
size limit, recognised bytes and formats, TIFF conversion to PNG and invalid image rejection.
Component journeys exercise SVG/PNG/JPEG/WebP uploads, visible save errors in the picker,
retaining the previous icon and retrying. `e2e/specs/library-icons.spec.mjs` verifies upload
and persistence after reload in both assembled libraries on desktop and mobile, using a
large SVG and a PNG.

`front/browser-tests/document-navigation.spec.mjs` covers back/forward history on desktop
and mobile: library and document route openings, keyboard activation, branching after going
back, consecutive duplicate suppression, skipping deleted visits, and retaining the draft
and history position after a refused save, followed by saving and reopening after recovery.
The Documents, Chat and dialog journeys also use real browser history: native back/forward
alternating with document arrows, preserving URLs and conversations, cancelling traversal
after a failed save and keeping nested dialogs independent.
They also hold a response during rapid traversal and verify that a branch created in a
dialog preserves the parent's navigation and saves its draft.
`e2e/specs/document-browser-history.spec.mjs` exercises all three contexts in the complete
shell, plus back/forward after reloading, in Chromium, Firefox and WebKit.
Document links and cards navigate in the same tab in reading, editing and read-only mode,
for URIs and local URLs (`galaris-links.spec.mjs`); other resources keep their modal and
attachments keep their viewer. `document-flows.spec.mjs` and `e2e/specs/document-links.spec.mjs`
verify returning to the document containing the reference.
The E2E journey activates the arrows with the complete shell: the account menu must not
intercept them, a risk absent from the isolated component mount.
`document-dialog-navigation.spec.mjs` covers dialog-local history, links and cards without
route changes or nested windows, branching and reopening, preserving the initial agent scope
without passing it to linked private documents, keyboard use, failed saves and edits made
while loading, denied access and replies after closing. Existing consumers are exercised in
`chat-document-workspace.spec.mjs`, `topic-detail.spec.mjs` and `file-browser.spec.mjs`.

`test_topic_library.py` checks the topic/tag catalogue and branches against live permissions,
atomic tag replacement, preserved content and folders, conflicts and HTTP denials when either
editing privilege is missing. `front/browser-tests/document-topics.spec.mjs` covers switching,
tags shared by several topics, unassigned documents, errors and drag-and-drop on mobile and
desktop. `e2e/specs/document-topics.spec.mjs` exercises saving and reloading in the complete
shell, with the document open in the editor.

`front/browser-tests/document-flows.spec.mjs` holds ancillary and deletion responses to verify
usable content before catalogues, early row removal and restoration of the current row on refusal,
saved titles appearing in both tree and list before rereads, coalesced notifications during slow
reads, and catalogue reuse. `test_library_performance.py` compares SQL reads with/without
catalogues while preserving results, across 100 and 1,000 documents and up to 100,000 revisions;
its counter includes `WITH`.
It also covers expanding folders and subdocuments across 120 and then 960 synthetic documents, with a human
user and either a limited or unrestricted agent scope. Results and permissions remain checked;
a PostgreSQL buffer-access budget detects nested permission rescans even with cached data.
On 600 and 6,000 synthetic documents, it also bounds Topic/Agent catalog transfer to group
rows, named-range reads to the authorized page snapshot, and repeated reads for twenty
classifications. Results, case-distinct keywords, empty-tag counts and revocation remain
verified. Median measurements and allocation peaks are kept under `artifacts/document-optimization/`.
`test_bulk_moves.py` also measures keyword and owner changes over 40 documents with bodies
of 32 bytes and then 400 KB. It protects keyword memory cost independent of body size,
batched owner preflight and exact preservation of content, hash and revision. Aggregate
SQL and allocation measurements remain under `artifacts/document-optimization/bulk-*.json`.
`test_topic_library.py` uses two independent PostgreSQL transactions to verify that a
classification waiting on a row lock rejects a concurrent version change without overwriting
committed data. `librarySnapshot.test.mjs` protects unchanged row identity while applying
edits, ordering and removals during incremental refreshes.
Measurements are written to `artifacts/memory-tree-benchmark*.json`. The synthetic corpus is
analyzed before measurement so planner statistics do not depend on prior tests or autovacuum timing.
Classification scenarios
verify that the "all" and "classified" filters produce the same branches, permissions and
pagination; the "unclassified" filter continues to exclude those documents.

Calendar contracts in `test_temporal.py` exercise both Memory and the shared core: partial
dates, leap years and ambiguous or nonexistent local times. `tests/test_tts_service.py` also
checks Azure voice controls, SSML escaping and rejection of empty audio. Synthetic SMB
errors complement the real Samba peer: authentication, deadlines and server statuses retain
their meaning without disclosing private diagnostics.

- `back/app/document/tests/test_goal_folders.py`: tracking appears in the unclassified list,
  outside the tree and its root; manual placement survives Goal renames and old jobs have no
  effects. Automatic filing guarantees are retired.
- `back/app/memory/tests/test_document_classification.py`: private tags, read-only classification
  without document mutation, acyclic trees, recursive deletion with conditional confirmation
  returning documents to the orphan list while preserving other users' tags, filtering before
  pagination and effective removal of documents after access revocation; atomic replacement of
  the user's tags, persistent personal order for mixed siblings and the list, stale-anchor rejection,
  a durable private SVG palette and SVG validation.
  Folders always precede documents; alphabetical sorting in either direction persists privately,
  ignores case and accents, and preserves document content.
  Personal document icons survive classification changes without mutating content; revoked access
  prevents reading or changing them.
  Classification notifications reach only their owner and identify affected folders, without
  triggering the global snapshot invalidation reserved for access changes.
- `front/browser-tests/document-classification.spec.mjs`: drag/drop moves and unclassification,
  immediate folder/subfolder creation with inline rename and cancellation, Unicode emoji, colored folders, icon fonts and reusable uploads,
  compact filters, resettable unclassified toggle enabled by default, fully loaded lazy branches independent
  of list search, folder/document ordering preserved on reopening, immediate deletion of empty tags
  and confirmed deletion with cancellation, stale responses and recovery after request errors.
  The contextual toolbar supports hover, keyboard and touch, inserts a sibling immediately after
  its folder, and replaces double-click editing. Alphabetical sorting keeps folders first;
  recursive expansion/collapse stays within the chosen branch, with recoverable positioning/sort errors.
  Empty folders can be opened, collapsed and reopened without another request.
  Targeted refreshes preserve unrelated rows during slow responses, folder renames do not reload
  documents, and access invalidation still removes visible snapshots immediately.
  Reconnection reconciles existing rows without unmounting them, failed refreshes retain usable
  content, and token renewal preserves expanded folders and filters without browsing again.
  Confirmed document moves appear before refresh reads complete; another move remains
  possible, a stale reply cannot restore the first placement, and a refused move preserves
  the existing position and supports retry.
  Document icon choices propagate between tree and list, persist on reopening and ignore stale
  reads or previous-session writes; resetting the default and retrying failures remain usable.
  In the list and tree, a document icon opens the document without an icon picker; choosing an icon remains available in the editor, and folder icons remain editable.
- `front/core/util/treePages.test.mjs` checks contiguous range coverage and the limit of
  100 branches per level, up to one million entries.
  `front/browser-tests/tree-pages.spec.mjs` exercises selection preservation in selectors,
  direct selection of Skill files, Mail folder filtering without losing previous selections,
  and opening sub-documents by ranges.
  Range scenarios in `document-topics.spec.mjs` and `document-classification.spec.mjs`
  verify requested offsets, recovery and the absence of full-collection loading.
- `front/browser-tests/document-batch-moves.spec.mjs` checks that 210 selected documents
  are submitted in one request and continue after leaving the view in all three trees.
  `back/app/document/tests/test_bulk_moves.py` covers complete batches, ordering, access,
  atomic conflicts and cycles, and compares SQL work before/after.
  `e2e/specs/document-topics.spec.mjs` also checks batch ownership transfer and navigation
  against the real backend.
- `front/browser-tests/document-topics.spec.mjs`: mounted rows and loaded branches survive
  tag changes and tab switches without rereading unrelated branches; multiple selection,
  topic/owner moves, tag merging/deletion with conflict recovery, and topic menus.
  `back/app/document/tests/test_topic_library.py` checks targeted reads with current access
  and keyword batches that preserve all records after a refusal or version conflict.
- `e2e/specs/document-folder-create.spec.mjs`: creation from a nested folder, persisted
  personal classification, sub-document creation and expansion after reloading the assembled library.
  `test_document_classification.py` also covers personal isolation, read-only classification,
  cycles, stale anchors, branch moves and deleted or unreadable parents;
  `document-classification.spec.mjs` exercises recursive expansion, errors/retries,
  moves and session changes on desktop and mobile.
- `front/browser-tests/memory.spec.mjs` and `document-sharing.spec.mjs`: on-demand pagination,
  mobile opening, creation and saving with a human identity.
  Memory details are rechecked after invalidation: an authorized draft returns after the check,
  revocation closes the detail, and an old search cannot restore its data.
  `front/app/memory/revisionPagination.test.mjs` also covers invalidation during opening,
  reconnects, stale failures and responses from a previous agent.
- `back/app/document/tests/test_goal_folders.py`: historical jobs no longer recreate folders.
  `test_document_structure.py` verifies that an attachment description notifies only its memory.
- `e2e/specs/document-refresh.spec.mjs`: remote API edits and real websocket events refresh only
  the affected folder and visible page while preserving rows in the tree and list.
- `e2e/specs/resource-sharing.spec.mjs`: Document/Process sharing across two sessions,
  a recipient without administrator privileges, reading then editing without resharing,
  mobile reload, reopening and revocation. `app/share/tests/test_concurrency.py`
  checks conflicts across PostgreSQL connections and independent resource locks;
  `test_upgrade.py` upgrades a populated historical schema, interrupts the transfer and verifies recovery.
- `front/browser-tests/document-deletion.spec.mjs`: confirmed deletion immediately removes
  the document from the desktop/mobile library during slow reads; responses captured before
  deletion cannot restore it, and notifications coalesce into one list refresh after deletion.

### Dialog scrolling

`teams.spec.mjs` also covers adding multiple humans and agents to the current team from
the Agents page on desktop and mobile: cancellation without writes, recovery from partial
failure without replaying successful additions, preserved memberships in other teams, and
a button restricted to membership administrators. The shared editor keeps team metadata unchanged.

Long content scrolls without moving the title or hiding its close button, on desktop and
mobile. Footer actions remain reachable and forms preserve drafts, validation and saving
after scrolling. Coverage: `front/browser-tests/dialogs.spec.mjs`, `teams.spec.mjs`,
`lab-comparison.spec.mjs` and `lab-insights.spec.mjs`. The `skills.spec.mjs`,
`galaris-links.spec.mjs` and `chat-document-workspace.spec.mjs` journeys cover panels,
editors and nested dialogs.

In chat, deletion from the editor or in real time removes the document's row and closes
its desktop pane or dialog while preserving the message draft. A refused deletion keeps
the document available; repeated notifications and late list responses cannot restore a
deleted entry. Coverage: `chat-document-workspace.spec.mjs`.

### Mobile editing toolbar

Dialogs and their backdrop cover the split document's toolbar, including its sticky state
after scrolling. Closing and reopening preserve the document; formatting remains usable
inside the dialog. Coverage: `front/browser-tests/chat-document-workspace.spec.mjs`.

After scrolling, the toolbar follows the editor's width while resizing the pane, without
another scroll or lost content. It remains within the document after focus changes.
Coverage: `front/browser-tests/editor-toolbar.spec.mjs` and `chat-document-workspace.spec.mjs`.

Below 1024 px, the shared editor places icons at their natural width and wraps them according
to available space, without visual groups or scrolling. Actions follow their function: editing,
formatting, voice, links, files and sharing, according to the field's capabilities. All actions
are directly accessible without an overflow menu. Changing width preserves content and ongoing dictation.

Sharing prepares the current content as a PDF and opens native sharing on an explicit user
action. The Galaris URL accompanies the share when supported, without being added to the PDF.
If file sharing is unavailable, the dialog offers to save the PDF. Cancellation and document
changes prevent an outdated PDF from being offered.

Coverage: `mobile-editor-toolbar.spec.mjs`, `document-voice.spec.mjs`,
`rich-text.spec.mjs` and `document-print.spec.mjs` in `front/browser-tests/`.

For the `document` profile only, the centered row follows table, image, link, equation and
code selections on desktop and mobile. It disappears without reserved space when there
are no actions and preserves the selection during touch commands. Right-click, `Shift+F10`
and long press remain native, including in read-only views. Other `rich-text` fields retain
their menus. The icon row scrolls horizontally to keep its height stable when
the context changes. Coverage: `mobile-editor-toolbar.spec.mjs` and `editor-toolbar.spec.mjs`.

`document-flows.spec.mjs` checks repeated deletion during a delayed save response, the final
saved content and reopening. It also detects the failure on ProseMirror's synthetic key
events, which do not provide `getModifierState`. Earlier formatting journeys used native
key events and did not cover this deletion path. Composition and virtual input simulations
in `mobile-editor-toolbar.spec.mjs` extend this coverage without qualifying a real phone keyboard.

<a id="files"></a>

## Private file catalogue and maintenance

File indexing is managed in **Preferences → Files** (`/params/files`) with its own
privileges. The agent selector and commands remain in the File Sharing module.
Dream retains **Tracking** and **History** without loading the file catalogue.
`e2e/specs/file-indexing.spec.mjs` checks opening from Preferences, reopening and
errors/retries on desktop and mobile. `front/browser-tests/domain-access.spec.mjs`
protects delegated access without Files, Dream or Parameters privileges, and removes
mutation controls after privilege revocation.

`back/app/memory/tests/test_memory_urls.py` checks the sole URL association table,
text and binary byte SHA-256 on the node, the nullable primary URL column, stability,
moves and deletions. Its PostgreSQL transition covers rollback, replay and removal
of the legacy catalogue column.
Losing the last resource erases its Memory item, content and vector index; other URIs,
temporary outages and rollbacks preserve Memory. `app/dataset/tests/test_datasets.py`
covers erasure of migrated projections without losing Dataset history, including
transactional rollback.

`back/app/memory/tests/test_file_catalogue.py` verifies encounters, agent and binding
isolation, editable personal fields, tombstones and late responses, durable repair without
replaying external effects, resumable pages exceeding 500 entries, budgets/cancellation,
versioned enrichment, external changes and RBAC.
It verifies initially empty entries and idempotent cleanup of old technical JSON descriptions,
preserving notes, personal content and historical revisions.
It also verifies SHA-256 identity per agent, grouping across storage and Messenger,
personal notes and titles, revisioned shared summaries, changed copies, directory rebinding
after a move, and preview denial after revocation or byte changes. `memory.spec.mjs` exercises
thumbnails and fullscreen from the graph details, reopening after a late fullscreen event,
errors/retries and late responses after an agent change. `e2e/specs/file-indexing.spec.mjs` checks real-API thumbnails, previews,
original downloads and reopening on desktop and mobile with a synthetic provider.
Setup waits for its own fixture's document projections to finish before opening the UI:
their access invalidations remain active, and previews are never preloaded to conceal
a late closure.
It also exercises the real Dream scheduler: one directory per idle turn, receipts and gauges,
no LLM calls, atomic replayable checkpoints, revision-conflict recovery, duplicate-free weekly
rescanning, additions/removals, and local midnight across daylight-saving changes.
`back/app/memory/tests/test_file_catalogue_scale.py` qualifies synthetic catalogues of
1,000, 10,000 and 100,000 entries and compares writes with and without observation. These
are local measurements with a synthetic provider, not a remote latency guarantee.
`front/browser-tests/file-indexing.spec.mjs` covers progress, start/cancel, error/retry and
late response rejection after an agent switch on desktop/mobile.
`front/browser-tests/memory.spec.mjs` compares actual file and directory graph colors with
their legend after filtering and theme changes, on desktop and mobile.
`front/browser-tests/thumbnail-fit.spec.mjs` compares decoded image proportions with the
preview rectangles actually displayed in 3D on desktop and mobile: landscape, portrait,
square, panorama and document, on first display, after zooming out/in and after filtering.
It also verifies original thumbnail bytes and the native pixel limit. The former ECharts
transform assertions are retired with the 2D renderer; these 3D journeys preserve the
image proportions and cache reuse guarantees.
Fitting the overview retains loaded branches without another expansion; its exact
hidden-item count depends on the camera and is not a guarantee. Dedicated 3D scenarios
still cover initial deferred loading, hidden populations and their captions.
A synthetic directory of 84 images also checks simultaneous thumbnails and their reuse
with a reduced browser memory estimate, on desktops reporting 2 or 16 cores. Previous small
graphs did not detect the incorrect 64-thumbnail limit. Loaded thumbnails remain cached,
without being drawn, after panning the entire directory offscreen, then return without another
read. Preview rectangles do not overlap in the near view; further zoom reaches their native
pixel dimensions without exceeding them.
`memory.spec.mjs` also checks opening and zooming synthetic 500-, 3,000- and 10,001-node graphs without losing nodes
during pagination, then unfolding all members without another request. Titles remain filtered
to avoid overlaps at maximum zoom; older roots remain identifiable
by their URI or custom title in both themes. Volume coverage includes
5,000 nodes without foldable branches and 10,000 links, beyond the former caps.
The former assertion requiring every title at maximum zoom is retired: it protected the
overlap that made dense maps unreadable. Actual painted dimensions verify the two fixed
distant/near sizes and no further growth beyond the near threshold.
A case with 2,760 memories linked to twelve topics and one contact checks grouping,
preservation of both connections, local expansion, child access, reorganization after hiding
a kind and returning to the initial
camera on desktop/mobile. Previous exclusive-branch cases did not reproduce this shared neighborhood.
Minimum zoom keeps every point inside the window and centers their extent; symbols retain
their near size up to a zoom of one million times the initial framing.
`graphBranches.test.mjs` reproduces the missing grouping before correction and protects
off-page neighbors, suggestions, relation kinds/directions and distinct entity natures.
The unit test for community proximity also covers 4,800 items: it detects initial positions
unrelated to the links that bounded settling cannot correct. A mixed topology of subjects, contacts,
shared documents/items and isolated nodes checks real position movement, natural convergence,
community proximity, position preservation during zoom and unfolding,
camera preservation and overview/detail levels while preserving links between displayed nodes;
desktop/mobile captures are inspected. Exclusive branches are
exercised on desktop/mobile: count, zoom hysteresis, keyboard access through zoom buttons, child opening and preservation
of the camera during zooming and unchanged positions when closing node details.
Clicking directly opens the modal on desktop and mobile; coverage checks
kind, visibility, last activity, access count, content, folder/conversation neighbors,
backdrop or Escape dismissal and reopening. These journeys replace the old popover
and View-button assertions.
The removed global unfolding control is replaced by zoom journeys; manually folding
a branch while keeping a child selected is no longer part of the interface.
The actual renderer checks intermediate opacity of new symbols during zoom, complete
visibility at the end, and immediate appearance with reduced motion.
Coordinate stability is checked in the large-window mode with 3,000 items. Error/retry and a delayed response after an
agent change are covered. The delayed-response scenario waits for the simulated server to
finish and checks request cancellation; it no longer waits for a network response event
after the request has been cancelled. Desktop/mobile journeys restore positions and hidden kinds
after reopening, add visible and hidden newcomers without moving existing nodes, and
retry failed saves. `graphState.test.mjs` checks incremental batches, edits during a
request, revision conflicts, incompatible-state reconstruction and automatic recovery after
restoration failures. 3D journeys also verify that retrying preserves the current camera.
DB tests in `test_graph_state.py` check isolation between users/contexts, permissions,
revocation and preservation during partial saves, plus reconstruction of invalid state or
coordinates within the affected private view.
The old assertion requiring internal `force` mode after folding is replaced by preserved
coordinates: saved views use explicit placement.
`front/app/memory/graphBranches.test.mjs` covers exclusivity rules,
duplicates, cycles, isolated nodes, surviving positions and placement based on relationships;
the latter scenario fails with the grid that ignored links.
`front/app/memory/graphVisibility.test.mjs` covers hidden-item mass conservation and sharing,
successive parents and representatives, duplicates, cycles, suggestions, unloaded children
and the four-times-diameter limit. The `memory.spec.mjs` journeys check hiding and restoring
items in 3D on desktop/mobile; `memory-3d.spec.mjs` checks deferred-child and offscreen-item
counts, the actual rendered pixel widths of folders with 84 unloaded children and captions
remaining visible beyond the ordinary budget and despite overlaps. ECharts simulation, camera
and 2D fallback scenarios are retired with that renderer. Navigation, content, pagination,
filters and reopening remain covered by these 3D and real-HTTP scenarios; modal navigation
remains in `memory.spec.mjs`. `graph3dCamera.test.mjs` protects framing of enlarged representatives on small screens.
The existing DB pagination test covers
an additional neighbor beyond the page, confirmed or suggested, and inaccessible links.
`e2e/specs/memory-graph.spec.mjs` exercises folding, keyboard controls, zoom, opening content and
returning to the graph in the assembled application, using the real API and an isolated synthetic
database; positions, hidden kinds and camera settings also survive full navigation.
WebDAV tests verify that metadata reads scale with the number of directories
for 300 and 3,000 files, including individual fallback and fresh checks after revocation.
The provider scenario also verifies grouped file resolution for a Service combining File Share
and Messenger.
`e2e/specs/file-indexing.spec.mjs` exercises the assembled application and its real API.

Live IMAP browsing in **Knowledge → Files** is covered by
`bridge/mail/tests/test_browser.py`: folder hierarchy,
continuation, acceptance of 500-message pages, paged text, original MIME and attachments,
Mail privileges, agent scope, inactive connections, outages and stale UIDVALIDITY. Only the
IMAP session is replaced; MIME parsing, HTTP and persistence are real. Browsing creates
neither inbound receipts nor agent authorizations. `front/browser-tests/file-browser-mail.spec.mjs`
covers keyboard reading, retry without lost content, attachments, closing, reopening and late
responses on desktop/mobile with inert content. The root scenario in
`bridge/mail/tests/test_file_transport.py` reproduces the failure before the fix.
The general journey remains covered by
`front/browser-tests/file-browser.spec.mjs`: navigation, automatic file page loading with
folders displayed first, followed by files and thumbnails, retry
without losing entries, keyboard preview and agent changes during a late response.
It also covers mutation menus, confirmations, access denials and renaming the open directory.
`front/browser-tests/file-browser-skills.spec.mjs` covers virtual categories, uncategorized and
personal skills, owner names and modal opening on desktop and mobile.
`app/file_share/tests/test_skill_categories.py` protects pagination, category-scoped search,
live access rules and stable URIs after reclassification or category deletion.
The Goals journey checks direct modal opening, absence of cycles from Files, browser history
and old directory links on desktop and mobile. Displaying numbered cycles in Files is no
longer a contract; their URIs and access rules remain covered by provider and Goal tests.
`app/goal/tests/test_resource_facade.py`
also covers Goals without cycles, duplicate titles, renaming, numbers beyond `9999`, searching
by number and scope denials. `front/app/file_share/presentation.test.mjs` protects the order
provided by the projection while preserving ordinary alphabetical file sorting.
The same scenario uses real browser history on desktop and mobile to restore Agents
and directories without duplicating the current selection, after errors and late
responses, and from a copied URL. `internal-file-picker.spec.mjs` preserves selections
across directories and searches without changing the host page's navigation.
History scenarios mount the actual route to exercise navigation guards: a Dataset
draft survives a cancelled Back action and closes only after confirmed discard.
`app/file_share/tests/test_browser_mutations.py` protects HTTP scope checks, invalid names,
collisions without overwriting and explicit recursive confirmation. The Nextcloud, Samba
and SFTP scenarios check directory operations, preserved content and protected roots;
Samba and SFTP use real isolated servers.
`app/file_share/tests/test_managed_http.py` checks the assembled HTTP routes, scope
and resource denials, authorized content and continuation of independent files.
`app/memory/tests/test_managed_files.py` checks that `file://` listing and search
include authorized Document and Chat attachments, recheck revoked access, and
continue across denied-file pages without duplicates or leaks.
`app/console/tests/test_file_listing.py` checks multiple unordered SFTP pages without
duplicates or omissions, directory-bound cursors and exclusion of symlinks and paths
outside the home directory.
`e2e/specs/file-browser.spec.mjs` exercises the assembled desktop/mobile page with
real APIs: Agent selection, internal files and attachments from `file://`, reopening previews and the Document
dialog under the selected Agent's scope.

`app/document/tests/test_folder_resources.py` checks Document navigation one level at a time:
root folders, unfiled files, multiple placements with stable URIs, single-entry pagination,
moves and visibility derived from readable documents across several users' classifications,
without exposing other files. `front/browser-tests/file-browser.spec.mjs` checks named
breadcrumbs from a direct link, browser Back and keyboard opening on desktop and mobile.
Exhaustive discovery through `document://folders/`, branch search and hierarchical JSON reads
retain their existing guarantees.

<a id="scope"></a>

## Scope and durable controls

`app/conversation/tests/test_task_objective.py` and `test_service.py` also cover tracking
document resolution for a continuation: quote provenance, write-only grants, durable
admission, and child inheritance without scope expansion.

`app/agent/tests/test_execution_scope.py` and `app/task/tests/test_execution_scope.py`
check inheritance without widening, amendments through the port, unknown versions,
plan coverage and target provenance. The real wrapper persists refusal before effects,
including an amendment during authorization. Decisions survive tool rollback, preserve
checkpoint validity and appear in activity after rereading. `tests/test_inference_lifecycle.py`
covers preparation without calls, concurrent start, idempotent receipts, stale revisions,
global deadlines during preparation/execution/pause and partial output.
`app/task/tests/test_replacement.py` freezes descendants and preserves independent work;
`app/process/tests/test_lifecycle_workflows.py` covers requested stop, late confirmation and
uncertain terminals without rewriting or replay. PostgreSQL and facades are real;
providers and remote engines are synthetic.

The same scope tests measure both preflights of a mutation call with 1 and 30 producer
Tasks: read queries must remain bounded without one query per resource.
`app/task/tests/test_activity_snapshot.py` checks that a long demand does not inflate the
scope summary returned on every refresh; the durable contract stays complete. Local
measurements under `artifacts/` are distinct from real load qualification or provider latency.

Graph boundary coverage accepts 500-node expansion pages and rejects 501, replacing
the former 100-node ceiling. The structured-inference Lab scenario verifies Dispatcher
v5, default organization values, retries and costs; `test_dispatcher_planning.py` retains
resolution of frozen v4 inferences without adding organization fields to their schemas.

## Maintenance rule

A guarantee has a primary proof and, when useful, an E2E assembly proof. A new private function
does not automatically need a test. A new business branch, denied operation, possible data loss
or replayable effect needs evidence. Intentional changes explain before/after behavior;
retired tests identify guarantees retained elsewhere and incidental constraints dropped.
Track escaped regressions, flakiness, feedback time and relevant mutations rather than test count.

## Chat refresh and targeted corrections

`front/core/websocket.test.mjs` exercises a burst of 32 subscriptions, shared-consumer
removal, reconnection with current interests and dropping pending updates after logout.
Coalescing avoids multiplying polling packets during mounting; local handlers remain
immediately active.

`front/app/chat/storeCatchUp.test.mjs` and `front/browser-tests/chat-recovery.spec.mjs`
check signal coalescing, invalidations received during reads, recovery after errors
and conversation changes. Messages, running responses and the draft remain usable
throughout refreshes.

`app/memory/tests/test_document_thumbnails.py` exercises both PDF render paths with
the real library in a concurrent child process. A native crash fails the test without
stopping the pytest worker. `app/messenger/tests/test_link_preview.py` preserves
normalization and deduplication for documents and managed files. The scenario in
`app/connection/tests/test_encryption.py` protects encrypted, legacy, empty and
undecryptable values in connection dictionaries.

### Business object references in Documents

`front/browser-tests/business-references.spec.mjs` exercises Task, Goal, Topic, discussion,
text-round, voice-call and voice-turn URIs and URLs: titled paste, reversible compact
cards, preserved content, modal opening and reopening, copy, backdrop dismissal, search
recovery and obsolete responses. Activity keeps a Task detail open through query
normalization; removing its identifier, Escape, backdrop dismissal and access revocation
close it. The check waits for Quasar transitions to finish to detect delayed dismissal.
The reader also exercises its context menu and keyboard.
Task and exchange cards contain no execution body. The assembled journey lives in
`e2e/specs/business-references.spec.mjs`: copy from Activity, paste, save, reload and
Task/Topic detail modals. Identity validation and normalization are covered by
`back/core/util/tests/test_rich_text.py`. Task-menu restrictions retain terminal mutation
denials without freezing the number of non-destructive actions.

### Self-learning and personal packages

`app/goal/tests/test_weekly_retrospective.py` covers weekly defaults, existing Goal renaming,
editable cadence, evidence windows, admission, MCP tools, idempotent writing and cycle continuation.
`goals.spec.mjs` exercises editing the cadence and pausing both tabs independently.

`app/skill/tests/test_learning.py` follows evidence-backed learning through the personal catalogue,
canonical file, Harness capabilities and projection. It covers owner isolation, thresholds,
weakening, distinct Task confirmations, replay, concurrent human edits, preserved deactivation
and commit failure without orphaned files or evidence. `test_learning_upgrade.py` covers evidence
and suspension transfer, name collisions, storage failure recovery and real DbAdmin/Atlas
contraction. Former third-collection injection and DB-owned learned Markdown assertions are
retired: personal package API reads and `front/browser-tests/skills.spec.mjs` now cover the same
package's evidence and editing on mobile and desktop.

`chat-drafts.spec.mjs` protects Chat drafts through reload and navigation with text and
attachments, offline recovery, server restoration, delayed responses and typing during
send. Autosave 409/503 failures and stalled requests must neither emit user-facing errors
nor prevent sending local bytes. Nonempty local content wins and two login sessions of
the same account remain isolated. `app/chat/tests/test_attachment_http.py` exercises real
HTTP and PostgreSQL for validated session isolation, one-time legacy draft adoption,
preuploaded attachments mixed with local files, cross-session denials, idempotent retries
and stale clears. The requirement to finish every draft upload before Post is retired:
publication owns its files, whose bytes remain verified.

### Windows/Linux desktop client

`make tests-desktop` builds the isolated client, then checks HTTPS origins, external links,
server persistence, catalogs and update transitions. Electron journeys in
`desktop/tests/client.spec.ts` exercise connection and relaunch with cookies/drafts,
isolation of two origins, invalid addresses, network failure and retry, downloads,
isolated previews, clipboard, microphone permission with a simulated device and OAuth
return with same-tab state preserved. The real updater rejects corrupted bytes before
succeeding on retry; local diagnostics cover causes, secret redaction, rotation and write
failures.
The desktop MCP journey discovers a synthetic Codex configuration, verifies explicit
sharing, calls a real `stdio` MCP, and pauses the relay when the configuration changes.
`app/services/tests/test_desktop_relay.py` covers RBAC registration, credential isolation,
dispatch across PostgreSQL connections, and revocation.
Unsaved changes prevent quitting or switching servers while preserving the current
session; installation restarts pass through the same closing protection. Tabs retain drafts,
share server cookies, open internal links and honor shortcuts and dirty-page close vetoes.
`page-title.spec.mjs` verifies translated navigation titles, specific page headings,
restoration and revoked access; Electron verifies background tab titles.
Spellchecking coverage verifies fr/en-US configuration and native menus with synthetic
suggestions; dictionary additions use the real Electron session. `editor-toolbar.spec.mjs`
verifies native menus in Documents and Shift+right-click access in rich-text fields,
without changing their content. Remote windows receive
neither Node nor the desktop API. Publication remains covered by
`back/tests/test_release_publication.py`.
Synthetic tests do not qualify physical devices, Web Push or upgrading between signed
installers on a real workstation; see the [desktop guide](desktop.md).

### Frontend concurrency and consistency

`front/browser-tests/request-lifecycle.spec.mjs` verifies Voice filters during a read,
slow Conversation polling without overlap, dismissal of an ongoing purge and preservation
of a Topic form reopened while its previous save completes. The Skills journey verifies
that overlapping editor openings never mix identity and content. Store and composable tests
cover session/role changes, concurrent loading flags, file selection, catalogue invalidation,
Task timer disposal, Goal reconnection and the Agent MCP context. `topicReferences.test.mjs`
protects freshness, invalidation, coalescing and batches exceeding 500 references.

Lint tests centrally protect button conventions, accessible names, dialog dismissal,
static palette choices and observed promises in TypeScript and Vue. They do not constitute
visual validation or a complete accessibility assessment.
